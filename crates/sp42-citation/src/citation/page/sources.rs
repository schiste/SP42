//! Page-local URL reads. Fetch each primary once, then give its consumers
//! priority over new fetches so no unbounded queue of bodies can accumulate.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use futures::future::Either;
use futures::stream::{FuturesUnordered, StreamExt};
use sp42_types::{Clock, HttpClient, ModelClient, ModelRef};

use super::{CitationUseSite, CitationVerdict, SourceUnavailableReason, prefetch_retained_bytes};
use crate::citation::concurrency::{BodyBudget, PageLookups};
use crate::citation::fallback;
use crate::citation::verify::{
    CitationFinding, FetchedSource, Projection, VerificationOutcome, Verifier, VerifyOptions,
    fetch_source,
};
use crate::errors::CitationVerificationError;

type Outcome = Result<VerificationOutcome, CitationVerificationError>;
type SiteResult<T> = (String, usize, Result<T, CitationVerificationError>);

pub(super) struct Sources<'a, C: ?Sized, M: ?Sized> {
    verifier: Verifier<'a, C, M>,
    options: &'a VerifyOptions,
    archives: PageLookups<Option<Arc<FetchedSource>>>,
    budget: BodyBudget,
}

impl<'a, C: HttpClient + ?Sized, M: ModelClient + ?Sized> Sources<'a, C, M> {
    pub(super) fn new(
        fetch_client: &'a C,
        model_client: &'a M,
        clock: &'a dyn Clock,
        panel: &'a [ModelRef],
        options: &'a VerifyOptions,
        projection: Projection,
    ) -> Self {
        Self {
            verifier: Verifier::new(fetch_client, model_client, clock, panel, projection),
            options,
            archives: PageLookups::default(),
            budget: BodyBudget::default(),
        }
    }

    pub(super) fn budget(&self) -> BodyBudget {
        self.budget.clone()
    }

    async fn read(
        &self,
        url: &str,
        shared: bool,
        operation: &'static str,
    ) -> Option<Arc<FetchedSource>> {
        let load = async {
            fetch_source(self.verifier.fetch_client, url)
                .await
                .inspect_err(|error| fallback::report(operation, error))
                .ok()
                .map(Arc::new)
        };
        if !shared {
            return load.await;
        }
        self.archives
            .read(url.to_owned(), load, |source| {
                self.budget
                    .reserve(source.as_deref().map_or(0, prefetch_retained_bytes))
            })
            .await
    }

    async fn primary(&self, url: &str, shared: bool) -> Arc<FetchedSource> {
        // The page route maps transport failures to an unreachable body. The
        // standalone re-verify route still propagates the original fetch error.
        self.read(url, shared, "source prefetch")
            .await
            .unwrap_or_else(|| {
                Arc::new(FetchedSource {
                    text: String::new(),
                    status: 0,
                    content_type: String::new(),
                    raw_html: None,
                    book_snippet: false,
                })
            })
    }

    async fn try_archives(&self, site: &CitationUseSite, primary: Outcome) -> Outcome {
        // Unusable 2xx sources are tool limitations, not dead links (ADR-0011).
        if !primary.as_ref().is_ok_and(|result| {
            result.finding.verdict == CitationVerdict::SourceUnavailable
                && result.finding.source_unavailable_reason
                    == Some(SourceUnavailableReason::Unreachable)
        }) || site.archive_urls.is_empty()
        {
            return primary;
        }
        let mut options = self.options.clone();
        options.include_metadata = false;
        for archive in &site.archive_urls {
            // serial-io: Stop at the first viable archive in the citation's priority order.
            let Some(body) = self.read(archive.as_str(), true, "archive fetch").await else {
                continue;
            };
            let mut request = site.request.clone();
            request.source_url = archive.clone();
            if let Ok(mut result) = self
                .verifier
                .verify(
                    &request,
                    Some(&site.context),
                    site.use_site_ordinal,
                    &options,
                    Some(&body),
                )
                .await
                .inspect_err(|error| fallback::report("archive verification", error))
                && result.finding.verdict != CitationVerdict::SourceUnavailable
            {
                result.finding.archive_of = Some(site.request.source_url.clone());
                return Ok(result);
            }
        }
        primary
    }

    pub(super) async fn verify(
        &self,
        site: CitationUseSite,
        body: Option<&FetchedSource>,
    ) -> SiteResult<VerificationOutcome> {
        let outcome = self
            .verifier
            .verify(
                &site.request,
                Some(&site.context),
                site.use_site_ordinal,
                self.options,
                body,
            )
            .await;
        let outcome = self.try_archives(&site, outcome).await.map(|mut result| {
            result.finding.ref_id.clone_from(&site.ref_id);
            result.finding.is_bare_url_ref = site.is_bare_url_ref;
            result.finding.claim = site.request.claim;
            result.finding.preceding_context = site.context.preceding_sentences;
            result
        });
        (site.ref_id, site.block_ordinal, outcome)
    }

    pub(super) async fn verify_all(
        &self,
        sites: Vec<CitationUseSite>,
        limit: usize,
    ) -> Vec<SiteResult<CitationFinding>> {
        let mut groups = Vec::new();
        let mut by_url = HashMap::new();
        let mut archives = HashSet::new();
        for (index, site) in sites.into_iter().enumerate() {
            let url = site.request.source_url.to_string();
            archives.extend(site.archive_urls.iter().map(ToString::to_string));
            let group = *by_url.entry(url.clone()).or_insert_with(|| {
                groups.push((url, Vec::new()));
                groups.len() - 1
            });
            groups[group].1.push((index, site));
        }
        drop(by_url);

        // One pool for both operations. A stalled primary occupies one slot
        // regardless of the number of claims waiting for it. No body is queued
        // after its last claim, except when also cited as a fallback archive.
        let mut pending = groups.into_iter();
        let mut ready = VecDeque::<(_, _, Arc<FetchedSource>)>::new();
        let mut running = FuturesUnordered::new();
        let mut results = Vec::new();
        loop {
            while running.len() < limit.max(1) {
                if let Some((index, site, body)) = ready.pop_front() {
                    running.push(Either::Left(async move {
                        let (id, block, result) = self.verify(site, Some(&body)).await;
                        Either::Left((index, (id, block, result.map(|outcome| outcome.finding))))
                    }));
                } else if let Some((url, sites)) = pending.next() {
                    let shared = archives.contains(&url);
                    running.push(Either::Right(async move {
                        Either::Right((sites, self.primary(&url, shared).await))
                    }));
                } else {
                    break;
                }
            }
            match running.next().await {
                Some(Either::Left(verified)) => results.push(verified),
                Some(Either::Right((sites, body))) => {
                    ready.extend(
                        sites
                            .into_iter()
                            .map(|(index, site)| (index, site, Arc::clone(&body))),
                    );
                }
                None => break,
            }
        }
        results.sort_unstable_by_key(|(index, _)| *index);
        results.into_iter().map(|(_, result)| result).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::task::{Context, Waker};

    use futures::channel::oneshot;
    use sp42_types::{
        FixedClock, HttpClient, HttpClientError, HttpRequest, HttpResponse, ModelRef,
        StubModelClient,
    };

    use super::{CitationUseSite, Projection, Sources, VerifyOptions};
    use crate::citation::concurrency::MAX_PREFETCH_CACHE_BYTES;
    use crate::{CitationVerificationRequest, ClaimContext};

    struct GatedClient {
        pending: Mutex<HashMap<String, oneshot::Receiver<()>>>,
        starts: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl HttpClient for GatedClient {
        async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpClientError> {
            let path = request.url.path();
            self.starts.lock().unwrap().push(path.to_owned());
            let pending = self.pending.lock().unwrap().remove(path);
            if let Some(gate) = pending {
                gate.await.unwrap();
            }
            Ok(HttpResponse {
                status: 200,
                headers: std::collections::BTreeMap::new(),
                body: b"short".to_vec(),
            })
        }
    }

    fn site(path: &str, ordinal: u32) -> CitationUseSite {
        CitationUseSite {
            request: CitationVerificationRequest {
                wiki_id: "enwiki".into(),
                title: "Test".into(),
                rev_id: 1,
                claim: "Claim.".into(),
                source_url: format!("https://example.test/{path}").parse().unwrap(),
            },
            ref_id: format!("r{ordinal}"),
            use_site_ordinal: ordinal,
            block_ordinal: 0,
            archive_urls: Vec::new(),
            context: ClaimContext::default(),
            is_bare_url_ref: false,
        }
    }

    #[test]
    fn full_cache_and_stalled_duplicate_do_not_block_distinct_sources() {
        let (first, wait_first) = oneshot::channel();
        let (second, wait_second) = oneshot::channel();
        let http = GatedClient {
            pending: Mutex::new(HashMap::from([
                ("/a".into(), wait_first),
                ("/b".into(), wait_second),
            ])),
            starts: Mutex::default(),
        };
        let model = StubModelClient::new([]);
        let clock = FixedClock::new(0);
        let panel = [ModelRef::new("test", "m", "m")];
        let options = VerifyOptions::default();
        let sources = Sources::new(&http, &model, &clock, &panel, &options, Projection::Finding);
        assert!(sources.budget.reserve(MAX_PREFETCH_CACHE_BYTES));
        assert!(!sources.budget.reserve(1));
        let sites = vec![
            site("a", 0),
            site("a", 1),
            site("b", 2),
            site("c", 3),
            site("b", 4),
        ];
        let mut work = std::pin::pin!(sources.verify_all(sites, 2));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(work.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*http.starts.lock().unwrap(), ["/a", "/b"]);
        second.send(()).unwrap();
        assert!(work.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*http.starts.lock().unwrap(), ["/a", "/b", "/c"]);
        first.send(()).unwrap();
        let results = futures::executor::block_on(work);
        assert_eq!(http.starts.lock().unwrap().len(), 3);
        let refs: Vec<_> = results.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(refs, ["r0", "r1", "r2", "r3", "r4"]);
        assert!(results.iter().all(|(_, _, result)| result.is_ok()));
    }
}
