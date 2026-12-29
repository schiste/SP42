use leptos::prelude::*;
use sp42_patrol::{PatrolScenarioFinding, PatrolScenarioReadiness, ReportSeverity};

pub use sp42_ui::Tone;

#[component]
pub fn StatusBadge(label: String, tone: Tone) -> impl IntoView {
    sp42_ui::StatusBadge(sp42_ui::StatusBadgeProps::new(label).with_tone(tone))
}

pub(super) fn queue_badge(depth: usize) -> (String, Tone) {
    (
        format!("{depth} queue"),
        if depth == 0 {
            Tone::Warning
        } else {
            Tone::Success
        },
    )
}

pub(super) fn readiness_badge(readiness: PatrolScenarioReadiness) -> (String, Tone) {
    let (label, tone) = match readiness {
        PatrolScenarioReadiness::Blocked => ("Blocked", Tone::Warning),
        PatrolScenarioReadiness::Limited => ("Limited", Tone::Info),
        PatrolScenarioReadiness::Ready => ("Ready", Tone::Success),
    };
    (label.to_owned(), tone)
}

#[must_use]
pub(super) fn finding_summary_tone(findings: &[PatrolScenarioFinding]) -> Tone {
    if findings
        .iter()
        .any(|finding| finding.severity == ReportSeverity::Blocker)
    {
        Tone::Warning
    } else if findings
        .iter()
        .any(|finding| finding.severity == ReportSeverity::Warning)
    {
        Tone::Accent
    } else {
        Tone::Success
    }
}
