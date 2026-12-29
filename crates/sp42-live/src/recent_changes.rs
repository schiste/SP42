//! `MediaWiki` recentchanges backlog polling support.

use std::collections::BTreeMap;

use serde::Deserialize;

use sp42_platform::{EditEvent, EditorIdentity, FlagState, RecentChangesError, WikiConfig};
use sp42_types::{HttpClient, HttpMethod, HttpRequest, HttpResponse};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentChangesQuery {
    pub limit: u16,
    pub rccontinue: Option<String>,
    pub include_bots: FlagState,
    pub unpatrolled_only: FlagState,
    pub include_minor: FlagState,
    pub include_anonymous: FlagState,
    pub include_new_pages: FlagState,
    pub tag_filter: Option<String>,
    pub namespace_override: Option<Vec<i32>>,
}

impl RecentChangesQuery {
    #[must_use]
    pub const fn initial(limit: u16, include_bots: bool) -> Self {
        Self {
            limit,
            rccontinue: None,
            include_bots: FlagState::from_bool(include_bots),
            unpatrolled_only: FlagState::Disabled,
            include_minor: FlagState::Enabled,
            include_anonymous: FlagState::Enabled,
            include_new_pages: FlagState::Enabled,
            tag_filter: None,
            namespace_override: None,
        }
    }

    #[must_use]
    pub fn with_continue(mut self, rccontinue: Option<String>) -> Self {
        self.rccontinue = rccontinue;
        self
    }

    #[must_use]
    pub fn is_initial_poll(&self) -> bool {
        self.rccontinue.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentChangesBatch {
    pub events: Vec<EditEvent>,
    pub next_continue: Option<String>,
}

impl RecentChangesBatch {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    #[must_use]
    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    #[must_use]
    pub fn checkpoint(&self) -> Option<&str> {
        self.next_continue.as_deref()
    }
}

/// Build a `MediaWiki` `list=recentchanges` polling request.
///
/// # Errors
///
/// Returns [`RecentChangesError`] when the query is internally inconsistent.
pub fn build_recent_changes_request(
    config: &WikiConfig,
    query: &RecentChangesQuery,
) -> Result<HttpRequest, RecentChangesError> {
    if query.limit == 0 {
        return Err(RecentChangesError::InvalidRequest {
            message: "limit must be non-zero".to_string(),
        });
    }

    let continue_token = normalize_continue_token(query.rccontinue.as_deref())?;

    let mut url = config.api_url.clone();
    {
        let mut pairs = url.query_pairs_mut();
        pairs
            .append_pair("action", "query")
            .append_pair("format", "json")
            .append_pair("formatversion", "2")
            .append_pair("list", "recentchanges")
            .append_pair(
                "rcprop",
                "title|ids|sizes|flags|user|tags|comment|timestamp|patrolled",
            )
            .append_pair("rclimit", &query.limit.to_string())
            .append_pair(
                "rctype",
                if query.include_new_pages.is_enabled() {
                    "edit|new"
                } else {
                    "edit"
                },
            );
        {
            let mut show_flags: Vec<&str> = Vec::new();
            if !query.include_bots.is_enabled() {
                show_flags.push("!bot");
            }
            if query.unpatrolled_only.is_enabled() {
                show_flags.push("!patrolled");
            }
            if !query.include_minor.is_enabled() {
                show_flags.push("!minor");
            }
            if !query.include_anonymous.is_enabled() {
                show_flags.push("!anon");
            }
            if !show_flags.is_empty() {
                pairs.append_pair("rcshow", &show_flags.join("|"));
            }
        }
        if let Some(tag) = query.tag_filter.as_deref()
            && !tag.trim().is_empty()
        {
            pairs.append_pair("rctag", tag.trim());
        }
        {
            let ns_list = query
                .namespace_override
                .as_deref()
                .unwrap_or(&config.namespace_allowlist);
            if !ns_list.is_empty() {
                let namespaces = ns_list
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("|");
                pairs.append_pair("rcnamespace", &namespaces);
            }
        }
        if let Some(continue_token) = continue_token.as_deref() {
            pairs.append_pair("rccontinue", continue_token);
        }
    }

    Ok(HttpRequest {
        method: HttpMethod::Get,
        url,
        headers: BTreeMap::new(),
        body: Vec::new(),
    })
}

/// Execute a recentchanges backlog request through the injected HTTP client.
///
/// # Errors
///
/// Returns [`RecentChangesError`] when request construction fails, the injected
/// client errors, or the HTTP response cannot be parsed into a backlog batch.
pub async fn execute_recent_changes<C>(
    client: &C,
    config: &WikiConfig,
    query: &RecentChangesQuery,
) -> Result<RecentChangesBatch, RecentChangesError>
where
    C: HttpClient + ?Sized,
{
    let request = build_recent_changes_request(config, query)?;
    let response =
        client
            .execute(request)
            .await
            .map_err(|error| RecentChangesError::InvalidResponse {
                message: error.to_string(),
            })?;

    parse_recent_changes_response(config, &response, query)
}

/// Parse a `MediaWiki` recentchanges response into normalized edit events.
///
/// # Errors
///
/// Returns [`RecentChangesError`] when the HTTP status is not successful, the
/// JSON structure is invalid, or the timestamps cannot be parsed.
pub fn parse_recent_changes_response(
    config: &WikiConfig,
    response: &HttpResponse,
    query: &RecentChangesQuery,
) -> Result<RecentChangesBatch, RecentChangesError> {
    if !(200..300).contains(&response.status) {
        return Err(RecentChangesError::InvalidResponse {
            message: format!("unexpected HTTP status {}", response.status),
        });
    }

    let parsed: RecentChangesEnvelope =
        serde_json::from_slice(&response.body).map_err(RecentChangesError::from)?;

    // Honor an explicit namespace override (e.g. the user checking Talk/User-talk
    // in the filter) over the config/derived allowlist; fall back to the allowlist
    // only when there is no override, so the allowlist is a default — not a hard
    // cap that drops namespaces the user explicitly selected. Mirrors the request
    // builder's `rcnamespace` choice. Codex review #90.
    let effective_namespaces = query
        .namespace_override
        .as_deref()
        .unwrap_or(&config.namespace_allowlist);

    let mut events = Vec::new();
    for change in parsed.query.recentchanges {
        if !matches!(change.change_type.as_str(), "edit" | "new") {
            continue;
        }
        if !query.include_bots.is_enabled() && change.bot.is_enabled() {
            continue;
        }
        if !query.include_minor.is_enabled() && change.minor.is_enabled() {
            continue;
        }
        if !effective_namespaces.is_empty() && !effective_namespaces.contains(&change.namespace) {
            continue;
        }

        events.push(EditEvent {
            content_model: sp42_platform::default_namespace_content_model(
                &config.api_url,
                change.namespace,
            )
            .map(str::to_owned),
            wiki_id: config.wiki_id.clone(),
            title: change.title,
            namespace: change.namespace,
            rev_id: change.revid,
            old_rev_id: change.old_revid,
            performer: classify_editor(&change.user),
            timestamp_ms: parse_rfc3339_utc_to_ms(&change.timestamp)?,
            is_bot: change.bot,
            is_minor: change.minor,
            is_new_page: FlagState::from(change.change_type == "new" || change.is_new.is_enabled()),
            tags: change.tags,
            comment: change.comment.filter(|value| !value.is_empty()),
            byte_delta: compute_byte_delta(change.newlen, change.oldlen),
            is_patrolled: change.patrolled,
        });
    }

    Ok(RecentChangesBatch {
        events,
        next_continue: normalize_response_continue(
            parsed.r#continue.and_then(|value| value.rccontinue),
        ),
    })
}

fn classify_editor(user: &str) -> EditorIdentity {
    if user.starts_with('~') {
        return EditorIdentity::Temporary {
            label: user.to_string(),
        };
    }

    if user.parse::<std::net::IpAddr>().is_ok() {
        return EditorIdentity::Anonymous {
            label: user.to_string(),
        };
    }

    EditorIdentity::Registered {
        username: user.to_string(),
    }
}

fn parse_rfc3339_utc_to_ms(value: &str) -> Result<i64, RecentChangesError> {
    crate::timestamp::parse_utc_ms(value).ok_or_else(|| RecentChangesError::InvalidResponse {
        message: format!("unsupported timestamp format: {value}"),
    })
}

fn compute_byte_delta(newlen: i32, oldlen: Option<i32>) -> i32 {
    newlen.saturating_sub(oldlen.unwrap_or(0))
}

pub(crate) fn normalize_continue_token(
    token: Option<&str>,
) -> Result<Option<String>, RecentChangesError> {
    match token {
        Some(token) if token.trim().is_empty() => Err(RecentChangesError::InvalidRequest {
            message: "rccontinue must not be empty".to_string(),
        }),
        Some(token) => Ok(Some(token.to_string())),
        None => Ok(None),
    }
}

fn normalize_response_continue(token: Option<String>) -> Option<String> {
    token.filter(|value| !value.trim().is_empty())
}

#[derive(Debug, Deserialize)]
struct RecentChangesEnvelope {
    #[serde(rename = "continue")]
    r#continue: Option<RecentChangesContinue>,
    query: RecentChangesQueryPayload,
}

#[derive(Debug, Deserialize)]
struct RecentChangesContinue {
    rccontinue: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RecentChangesQueryPayload {
    recentchanges: Vec<RecentChangeItem>,
}

#[derive(Debug, Deserialize)]
struct RecentChangeItem {
    #[serde(rename = "type")]
    change_type: String,
    #[serde(rename = "ns")]
    namespace: i32,
    title: String,
    user: String,
    timestamp: String,
    #[serde(default)]
    bot: FlagState,
    #[serde(default)]
    minor: FlagState,
    #[serde(default, rename = "new")]
    is_new: FlagState,
    revid: u64,
    old_revid: Option<u64>,
    oldlen: Option<i32>,
    newlen: i32,
    comment: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    patrolled: FlagState,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use futures::executor::block_on;
    use proptest::prelude::*;

    use super::{
        RecentChangesBatch, RecentChangesQuery, build_recent_changes_request,
        execute_recent_changes, parse_recent_changes_response, parse_rfc3339_utc_to_ms,
    };
    use crate::test_fixtures::fixture_wiki_config;
    use sp42_types::{HttpResponse, StubHttpClient};

    #[test]
    fn wikidatawiki_recentchanges_seed_entity_content_models_and_exclude_bots() {
        // PRD-0011 MVP: the Wikidata queue reads recentchanges with bots
        // excluded (the default) and each main-namespace event carries the
        // wikibase-item content model the scoring/diff gates key on.
        let mut config = fixture_wiki_config();
        config.wiki_id = "wikidatawiki".to_string();
        config.api_url = "https://www.wikidata.org/w/api.php"
            .parse()
            .expect("valid url");
        config.namespace_allowlist = vec![0, 1];

        let query = RecentChangesQuery::initial(10, false);
        let request = build_recent_changes_request(&config, &query).expect("request should build");
        assert!(
            request.url.as_str().contains("rcshow=%21bot"),
            "bots are excluded by default"
        );

        let body = br#"{"query":{"recentchanges":[
            {"type":"edit","ns":0,"title":"Q42","revid":11,"old_revid":10,"user":"Alice",
             "timestamp":"2026-07-01T00:00:00Z","newlen":120,"oldlen":100},
            {"type":"edit","ns":1,"title":"Talk:Q42","revid":13,"old_revid":12,"user":"Bob",
             "timestamp":"2026-07-01T00:01:00Z","newlen":80,"oldlen":70}
        ]}}"#;
        let batch = parse_recent_changes_response(
            &config,
            &HttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: body.to_vec(),
            },
            &query,
        )
        .expect("batch should parse");

        assert_eq!(batch.events.len(), 2);
        assert_eq!(
            batch.events[0].content_model.as_deref(),
            Some("wikibase-item"),
            "main-namespace Wikidata events carry the item content model"
        );
        assert_eq!(
            batch.events[1].content_model, None,
            "talk-page events keep the wikitext default"
        );
    }

    #[test]
    fn builds_recentchanges_request() {
        let config = fixture_wiki_config();
        let request = build_recent_changes_request(
            &config,
            &RecentChangesQuery {
                limit: 25,
                rccontinue: Some("20260324120000|123".to_string()),
                include_bots: false.into(),
                unpatrolled_only: false.into(),
                include_minor: true.into(),
                include_anonymous: true.into(),
                include_new_pages: true.into(),
                tag_filter: None,
                namespace_override: None,
            },
        )
        .expect("request should build");

        assert!(request.url.as_str().contains("list=recentchanges"));
        assert!(request.url.as_str().contains("rclimit=25"));
        assert!(
            request
                .url
                .as_str()
                .contains("rccontinue=20260324120000%7C123")
        );
        assert!(request.url.as_str().contains("rcshow=%21bot"));
    }

    #[test]
    fn builds_recentchanges_request_with_bots_enabled_without_filter() {
        let config = fixture_wiki_config();
        let request = build_recent_changes_request(
            &config,
            &RecentChangesQuery {
                limit: 25,
                rccontinue: None,
                include_bots: true.into(),
                unpatrolled_only: false.into(),
                include_minor: true.into(),
                include_anonymous: true.into(),
                include_new_pages: true.into(),
                tag_filter: None,
                namespace_override: None,
            },
        )
        .expect("request should build");

        assert!(!request.url.as_str().contains("rcshow=%21bot"));
    }

    #[test]
    fn rejects_empty_rccontinue_tokens() {
        let config = fixture_wiki_config();

        let error = build_recent_changes_request(
            &config,
            &RecentChangesQuery {
                limit: 25,
                rccontinue: Some("   ".to_string()),
                include_bots: false.into(),
                unpatrolled_only: false.into(),
                include_minor: true.into(),
                include_anonymous: true.into(),
                include_new_pages: true.into(),
                tag_filter: None,
                namespace_override: None,
            },
        )
        .expect_err("empty checkpoint should fail");

        assert!(error.to_string().contains("rccontinue must not be empty"));
    }

    #[test]
    fn recentchanges_helpers_track_initial_and_checkpoint_state() {
        let query = RecentChangesQuery::initial(15, false);
        let batch = RecentChangesBatch {
            events: Vec::new(),
            next_continue: Some("token-1".to_string()),
        };

        assert!(query.is_initial_poll());
        assert_eq!(batch.event_count(), 0);
        assert!(batch.is_empty());
        assert_eq!(batch.checkpoint(), Some("token-1"));
    }

    #[test]
    fn parses_recentchanges_response() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{
                "continue":{"rccontinue":"next-token"},
                "query":{"recentchanges":[
                    {
                        "type":"edit",
                        "ns":0,
                        "title":"Example",
                        "user":"192.0.2.1",
                        "timestamp":"2026-03-24T15:42:00Z",
                        "bot":false,
                        "minor":true,
                        "revid":123456,
                        "old_revid":123455,
                        "oldlen":100,
                        "newlen":120,
                        "comment":"cleanup",
                        "tags":["mobile edit"]
                    }
                ]}}"#
                .to_vec(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let batch = parse_recent_changes_response(&config, &response, &query)
            .expect("response should parse");

        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0].rev_id, 123_456);
        assert_eq!(batch.next_continue.as_deref(), Some("next-token"));
    }

    #[test]
    fn explicit_namespace_override_is_honored_over_the_allowlist() {
        // fixture_wiki_config (frwiki) allowlist is [0,2,4,6,10,14]; a User-talk
        // (ns 3) change is dropped by default but kept when the user explicitly
        // selects it via namespace_override — the allowlist is a default, not a
        // hard cap. Codex review #90.
        let config = fixture_wiki_config();
        let body = br#"{"query":{"recentchanges":[
            {"type":"edit","ns":3,"title":"User talk:Example","user":"192.0.2.1",
             "timestamp":"2026-03-24T15:42:00Z","bot":false,"minor":false,
             "revid":222,"old_revid":221,"oldlen":10,"newlen":20}
        ]}}"#;
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: body.to_vec(),
        };

        // default: no override → ns 3 dropped by the allowlist
        let default_query = RecentChangesQuery::initial(25, false);
        let dropped = parse_recent_changes_response(&config, &response, &default_query)
            .expect("response should parse");
        assert_eq!(dropped.events.len(), 0);

        // explicit override including ns 3 → kept
        let mut override_query = RecentChangesQuery::initial(25, false);
        override_query.namespace_override = Some(vec![1, 3]);
        let kept = parse_recent_changes_response(&config, &response, &override_query)
            .expect("response should parse");
        assert_eq!(kept.events.len(), 1);
        assert_eq!(kept.events[0].namespace, 3);
    }

    #[test]
    fn normalizes_empty_response_continue_tokens_to_none() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{
                "continue":{"rccontinue":"   "},
                "query":{"recentchanges":[]}
            }"#
            .to_vec(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let batch = parse_recent_changes_response(&config, &response, &query)
            .expect("response should parse");

        assert!(batch.checkpoint().is_none());
    }

    #[test]
    fn parses_recentchanges_response_and_filters_unwanted_events() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{
                "query":{"recentchanges":[
                    {
                        "type":"log",
                        "ns":0,
                        "title":"Ignored log event",
                        "user":"Example",
                        "timestamp":"2026-03-24T15:42:00Z",
                        "bot":false,
                        "minor":false,
                        "revid":123450,
                        "old_revid":123449,
                        "oldlen":10,
                        "newlen":11,
                        "comment":"",
                        "tags":[]
                    },
                    {
                        "type":"new",
                        "ns":0,
                        "title":"Example",
                        "user":"192.0.2.1",
                        "timestamp":"2026-03-24T15:42:00Z",
                        "bot":true,
                        "minor":false,
                        "revid":123456,
                        "old_revid":123455,
                        "oldlen":100,
                        "newlen":120,
                        "comment":"",
                        "tags":["mw-blank"]
                    }
                ]}}"#
                .to_vec(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let batch = parse_recent_changes_response(&config, &response, &query)
            .expect("response should parse");

        assert!(batch.events.is_empty());
        assert!(batch.is_empty());
    }

    #[test]
    fn parses_rfc3339_timestamp() {
        let timestamp =
            parse_rfc3339_utc_to_ms("2026-03-24T15:42:00Z").expect("timestamp should parse");

        assert_eq!(timestamp, 1_774_366_920_000);
    }

    #[test]
    fn parses_fractional_rfc3339_timestamp() {
        let timestamp =
            parse_rfc3339_utc_to_ms("2026-03-24T15:42:00.125Z").expect("timestamp should parse");

        assert_eq!(timestamp, 1_774_366_920_125);
    }

    #[test]
    fn rejects_impossible_rfc3339_calendar_dates() {
        let error = parse_rfc3339_utc_to_ms("2026-02-30T15:42:00Z")
            .expect_err("impossible date should fail");

        assert!(error.to_string().contains("unsupported timestamp format"));
    }

    #[test]
    fn rejects_non_success_http_status() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 500,
            headers: BTreeMap::new(),
            body: br#"{"error":"boom"}"#.to_vec(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let error = parse_recent_changes_response(&config, &response, &query)
            .expect_err("response should fail");

        assert!(error.to_string().contains("unexpected HTTP status 500"));
    }

    #[test]
    fn executes_recentchanges_request_through_http_trait() {
        let config = fixture_wiki_config();
        let client = StubHttpClient::new([Ok(HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{"query":{"recentchanges":[]}}"#.to_vec(),
        })]);

        let batch = block_on(execute_recent_changes(
            &client,
            &config,
            &RecentChangesQuery {
                limit: 10,
                rccontinue: None,
                include_bots: false.into(),
                unpatrolled_only: false.into(),
                include_minor: true.into(),
                include_anonymous: true.into(),
                include_new_pages: true.into(),
                tag_filter: None,
                namespace_override: None,
            },
        ))
        .expect("execution should succeed");

        assert!(batch.events.is_empty());
        assert!(batch.checkpoint().is_none());
    }

    #[test]
    fn rejects_invalid_timestamp_in_response() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{
                "query":{"recentchanges":[
                    {
                        "type":"edit",
                        "ns":0,
                        "title":"Example",
                        "user":"192.0.2.1",
                        "timestamp":"invalid",
                        "bot":false,
                        "minor":false,
                        "revid":123456,
                        "old_revid":123455,
                        "oldlen":100,
                        "newlen":120,
                        "comment":"cleanup",
                        "tags":[]
                    }
                ]}}"#
                .to_vec(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let error = parse_recent_changes_response(&config, &response, &query)
            .expect_err("timestamp should fail");

        assert!(error.to_string().contains("unsupported timestamp format"));
    }

    #[test]
    fn parses_temporary_users_and_keeps_bots_when_requested() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{
                "query":{"recentchanges":[
                    {
                        "type":"edit",
                        "ns":0,
                        "title":"Example",
                        "user":"~2026-17",
                        "timestamp":"2026-03-24T15:42:00.500Z",
                        "bot":true,
                        "minor":false,
                        "revid":123456,
                        "old_revid":123455,
                        "oldlen":100,
                        "newlen":120,
                        "comment":"",
                        "tags":[]
                    }
                ]}}"#
                .to_vec(),
        };

        let query = RecentChangesQuery::initial(25, true);
        let batch = parse_recent_changes_response(&config, &response, &query)
            .expect("response should parse");

        assert_eq!(batch.events.len(), 1);
        assert!(batch.events[0].is_bot.is_enabled());
        assert!(matches!(
            batch.events[0].performer,
            sp42_platform::EditorIdentity::Temporary { .. }
        ));
        assert_eq!(batch.events[0].timestamp_ms, 1_774_366_920_500);
    }

    #[test]
    fn saturates_extreme_byte_delta_in_response() {
        let config = fixture_wiki_config();
        let response = HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: format!(
                r#"{{
                    "query":{{"recentchanges":[
                        {{
                            "type":"edit",
                            "ns":0,
                            "title":"Example",
                            "user":"ExampleUser",
                            "timestamp":"2026-03-24T15:42:00Z",
                            "bot":false,
                            "minor":false,
                            "revid":123456,
                            "old_revid":123455,
                            "oldlen":{},
                            "newlen":{},
                            "comment":"cleanup",
                            "tags":[]
                        }}
                    ]}}
                }}"#,
                i32::MIN,
                i32::MAX
            )
            .into_bytes(),
        };

        let query = RecentChangesQuery::initial(25, false);
        let batch = parse_recent_changes_response(&config, &response, &query)
            .expect("response should parse");

        assert_eq!(batch.events[0].byte_delta, i32::MAX);
    }

    proptest! {
        #[test]
        fn property_fractional_recentchanges_timestamps_truncate_to_millis(millis in 0u16..1000) {
            let timestamp = format!("2026-03-24T15:42:00.{millis:03}987Z");
            let parsed = parse_rfc3339_utc_to_ms(&timestamp).expect("timestamp should parse");

            prop_assert_eq!(parsed, 1_774_366_920_000 + i64::from(millis));
        }
    }
}
