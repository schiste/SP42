//! Citation concern kinds shared by wiki template configuration and action requests.

use serde::{Deserialize, Serialize};

/// A small closed set of citation "concern" kinds an operator can flag on a
/// `Partial`/`NotSupported` citation finding (PRD-0014). Each kind maps 1:1 to
/// one of SP42's two in-scope verdicts and to a maintenance template, configured
/// per wiki via `WikiTemplates::citation_concerns`. Deliberately closed rather
/// than free-form: SP42 only measures claim-source support, so kinds outside
/// this set (reliability, accuracy) would mislabel what SP42 actually found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CitationConcernKind {
    /// `Partial` verdict: the citation partially supports the claim. Span-wraps
    /// the claim text (e.g. `{{Failed verification span}}`) — structurally the
    /// same literal-fallback mechanism as `TagCitationNeeded`.
    PartialSupport,
    /// `NotSupported` verdict: the citation does not support the claim at all.
    /// Placed after the `<ref>` (e.g. `{{Failed verification}}`) — needs an
    /// insert-at-position primitive this PRD's first slice does not yet ship.
    FailedVerification,
}

impl CitationConcernKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PartialSupport => "partial-support",
            Self::FailedVerification => "failed-verification",
        }
    }
}
