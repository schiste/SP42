//! Citation verification (PRD-0001): the pure, deterministic heart plus the
//! injected-edge orchestration for fetching a source and asking a model panel
//! whether it supports a claim.
//!
//! Layering (Constitution Art. 2.3 — side effects only at the edges):
//! - Pure `sp42-citation` logic: the verdict types, the anti-fabrication locator,
//!   measured-agreement voting, the body-usability GIGO gate, the verifier
//!   prompt, the model-response parser, URL helpers, source-text
//!   recovery/extraction, the Citoid metadata sidecar, bounded concurrency, the
//!   grounding/assemble gate and per-model edge, and the content-addressed
//!   snapshot/verdict store.
//! - I/O is confined to the `async` functions, which are generic over the
//!   injected `HttpClient` / `Storage` / `Clock` traits.
//!
//! Verdict semantics → ADR-0007; request/response contract → ADR-0008; model
//! panel + measured agreement → ADR-0006; source-snapshot storage → ADR-0009.

pub mod body_classifier;
pub mod citoid;
pub mod concurrency;
pub mod enrich;
pub mod extract;
pub mod locate_quote;
pub mod openlibrary;
pub mod openlibrary_apply;
pub mod page;
pub mod parsing;
pub mod prompts;
pub mod search_inside;
pub mod segment;
pub mod source_fetch;
pub mod storage;
pub mod urls;
pub mod verdict;
pub mod verify;
pub mod voting;

// The lookup and extraction steps share these contracts with their callers.
mod contracts {
    use serde::{Deserialize, Serialize};

    /// Identity of the page to verify.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct PageVerificationRequest {
        pub wiki_id: String,
        pub title: String,
        /// The revision to verify. `0` (or an absent field) means **the latest
        /// revision**: the server resolves it to a concrete id before verifying and
        /// records that id in the report, so the result stays reproducible. `MediaWiki`
        /// revision ids are always `>= 1`, so `0` is an unambiguous sentinel.
        #[serde(default)]
        pub rev_id: u64,
    }

    /// A field-level enrichment candidate: what could be added, from where.
    /// Display-ready strings — the report's read-only proposal listing
    /// (PRD-0009's "read-only proposal listing" surface) renders these directly.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct EnrichmentCandidate {
        /// The raw-record field the candidate fills (e.g. `isbn_13`).
        pub field: String,
        /// The proposed value, verbatim.
        pub proposed: String,
        /// The named source the value traces to, human-readable
        /// (e.g. `derived from ISBN-10 0140328726 (record)`).
        pub source: String,
    }
}
