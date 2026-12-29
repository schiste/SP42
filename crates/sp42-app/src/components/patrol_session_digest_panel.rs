use leptos::prelude::*;
use sp42_patrol::{PatrolScenarioReadiness, PatrolScenarioReport, ReportSeverity};
use sp42_ui::{
    BadgeHeader, BadgeHeaderProps, Card, CardHeader, CardHeaderProps, CardProps, Grid, GridColumns,
    GridProps, Panel, PanelProps, TextList, TextListItem, TextListItemProps, TextListProps,
};

use super::status_badge::{finding_summary_tone, queue_badge, readiness_badge};
use super::{InspectorFeed, StatusBadge, Tone, inspector_entries_from_lines, ui_children};

#[component]
pub fn PatrolSessionDigestPanel(report: PatrolScenarioReport) -> impl IntoView {
    let badges = session_digest_badges(&report);
    let digest_lines = session_digest_lines(&report);
    let (recommendation, recommendation_tone) = recommended_next_step(&report);
    let findings = report.findings;
    let finding_count = findings.len();
    let finding_tone = finding_summary_tone(&findings);

    Panel(PanelProps::new(ui_children(move || {
        view! {
            {BadgeHeader(BadgeHeaderProps::new(
                "A patrol-first summary that turns the live queue into a quick review decision before the action rail and diff.",
                ui_children(move || view! {
                    <StatusBadge label="Session Digest".to_string() tone=Tone::Accent />
                    {badges
                        .into_iter()
                        .map(|(label, tone)| view! { <StatusBadge label=label tone=tone /> })
                        .collect_view()}
                }.into_any()),
            ))}

            {Grid(
                GridProps::new(ui_children(move || view! {
                    {Card(CardProps::new(ui_children(move || view! {
                        {CardHeader(CardHeaderProps::new("Session Flow").with_actions(ui_children(move || view! {
                            <StatusBadge label=recommendation.to_owned() tone=recommendation_tone />
                        }.into_any())))}
                        <InspectorFeed entries=inspector_entries_from_lines(&digest_lines) />
                    }.into_any())))}

                    {Card(CardProps::new(ui_children(move || view! {
                        {CardHeader(CardHeaderProps::new("Decision Signals").with_actions(ui_children(move || view! {
                        <StatusBadge
                            label=format!("{finding_count} finding(s)")
                            tone=finding_tone
                        />
                        }.into_any())))}
                        {TextList(TextListProps::new(ui_children(move || view! {
                        {findings
                            .into_iter()
                            .map(|finding| {
                                let line = finding_summary_line(&finding);
                                TextListItem(TextListItemProps::new(ui_children(move || {
                                    view! { {line} }.into_any()
                                })))
                            })
                            .collect_view()}
                        }.into_any())))}
                    }.into_any())))}
                }.into_any()))
                .with_columns(GridColumns::AutoFit)
            )}
        }
        .into_any()
    })))
}

#[must_use]
pub fn session_digest_badges(report: &PatrolScenarioReport) -> Vec<(String, Tone)> {
    let selected_badge = report.selected.as_ref().map_or_else(
        || ("no selection".to_string(), Tone::Warning),
        |selected| {
            (
                format!("rev {}", selected.rev_id),
                if selected.score >= 80 {
                    Tone::Warning
                } else {
                    Tone::Success
                },
            )
        },
    );

    vec![
        queue_badge(report.queue_depth),
        readiness_badge(report.readiness),
        selected_badge,
        (
            format!("{} finding(s)", report.findings.len()),
            finding_summary_tone(&report.findings),
        ),
    ]
}

#[must_use]
pub fn session_digest_lines(report: &PatrolScenarioReport) -> Vec<String> {
    let mut lines = vec![format!(
        "queue depth={} readiness={} wiki={}",
        report.queue_depth, report.readiness, report.wiki_id
    )];

    if let Some(selected) = &report.selected {
        lines.push(format!(
            "selected rev={} title=\"{}\" score={} signals={}",
            selected.rev_id, selected.title, selected.score, selected.signals
        ));
    } else {
        lines.push("selected unavailable".to_string());
    }

    lines.extend([
        format!("context {}", section_summary(report, "Context")),
        format!("diff {}", section_summary(report, "Diff")),
        format!("action rail {}", section_summary(report, "Workbench")),
        format!("coordination {}", section_summary(report, "Coordination")),
        format!("next_step={}", recommended_next_step(report).0),
    ]);

    lines
}

fn recommended_next_step(report: &PatrolScenarioReport) -> (&'static str, Tone) {
    if report.queue_depth == 0 || report.readiness == PatrolScenarioReadiness::Blocked {
        ("inspect the live signal before acting", Tone::Warning)
    } else if report
        .findings
        .iter()
        .any(|finding| finding.severity != ReportSeverity::Info)
    {
        ("inspect diff before action", Tone::Accent)
    } else {
        ("prepare patrol action", Tone::Success)
    }
}

#[must_use]
pub fn finding_summary_line(finding: &sp42_patrol::PatrolScenarioFinding) -> String {
    format!("{} {}: {}", finding.severity, finding.code, finding.message)
}

fn section_summary(report: &PatrolScenarioReport, name: &str) -> String {
    report
        .sections
        .iter()
        .find(|section| section.name == name)
        .map_or_else(
            || "missing".to_string(),
            |section| {
                if section.summary_lines.is_empty() {
                    format!("available={}", section.available)
                } else {
                    format!(
                        "available={} {}",
                        section.available,
                        section.summary_lines.join(" | ")
                    )
                }
            },
        )
}

#[cfg(test)]
mod tests {
    use super::Tone;
    use super::{
        finding_summary_line, finding_summary_tone, recommended_next_step, session_digest_badges,
        session_digest_lines,
    };
    use sp42_patrol::{
        PatrolScenarioFinding, PatrolScenarioReadiness, PatrolScenarioReport,
        PatrolScenarioSection, ReportSeverity,
    };
    use wasm_bindgen_test::wasm_bindgen_test;

    fn sample_report(readiness: PatrolScenarioReadiness) -> PatrolScenarioReport {
        PatrolScenarioReport {
            wiki_id: "frwiki".to_string(),
            queue_depth: 2,
            readiness,
            selected: Some(sp42_patrol::PatrolScenarioSelectedEdit {
                wiki_id: "frwiki".to_string(),
                rev_id: 123_456,
                title: "Example".to_string(),
                score: 42,
                signals: 3,
            }),
            sections: vec![PatrolScenarioSection {
                name: "Context".to_string(),
                available: true,
                summary_lines: vec!["user_risk=true".to_string()],
            }],
            findings: vec![PatrolScenarioFinding {
                severity: ReportSeverity::Info,
                code: "diff_changes".to_string(),
                message: "diff segments=2".to_string(),
            }],
            debug_snapshot: sp42_reporting::build_debug_snapshot(
                &sp42_reporting::DebugSnapshotInputs {
                    queue: &[],
                    selected: None,
                    scoring_context: None,
                    diff: None,
                    review_workbench: None,
                    stream_status: None,
                    backlog_status: None,
                    coordination: None,
                },
            ),
        }
    }

    #[wasm_bindgen_test]
    fn digest_badges_include_readiness_and_selection() {
        let badges = session_digest_badges(&sample_report(PatrolScenarioReadiness::Ready));

        assert!(badges.iter().any(|(label, _)| label == "2 queue"));
        assert!(badges.iter().any(|(label, _)| label == "Ready"));
        assert!(badges.iter().any(|(label, _)| label == "rev 123456"));
    }

    #[wasm_bindgen_test]
    fn digest_lines_include_next_step() {
        let lines = session_digest_lines(&sample_report(PatrolScenarioReadiness::Ready));

        assert!(lines.iter().any(|line| line.starts_with("queue depth=2")));
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("selected rev=123456"))
        );
        assert!(lines.iter().any(|line| line.starts_with("next_step=")));
    }

    #[wasm_bindgen_test]
    fn next_step_reflects_readiness_and_findings() {
        let mut report = sample_report(PatrolScenarioReadiness::Ready);
        report.findings[0].severity = ReportSeverity::Warning;
        assert_eq!(
            recommended_next_step(&report),
            ("inspect diff before action", Tone::Accent)
        );
        assert_eq!(
            recommended_next_step(&sample_report(PatrolScenarioReadiness::Blocked)),
            ("inspect the live signal before acting", Tone::Warning)
        );
        assert_eq!(
            recommended_next_step(&sample_report(PatrolScenarioReadiness::Ready)),
            ("prepare patrol action", Tone::Success)
        );
    }

    #[wasm_bindgen_test]
    fn finding_helpers_render_labels() {
        let finding = PatrolScenarioFinding {
            severity: ReportSeverity::Warning,
            code: "high_score".to_string(),
            message: "selected edit is high risk".to_string(),
        };

        assert_eq!(
            finding_summary_tone(std::slice::from_ref(&finding)),
            Tone::Accent
        );
        assert!(finding_summary_line(&finding).contains("high_score"));
    }
}
