//! Data shared by the operator overview and session digest.

use serde::{Deserialize, Serialize};

use crate::patrol_scenario_report::{
    PatrolScenarioFinding, PatrolScenarioReadiness, ReportSeverity,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatrolSessionSeverityCount {
    pub severity: ReportSeverity,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatrolSessionSelectedSummary {
    pub rev_id: u64,
    pub title: String,
    pub score: i32,
    pub signals: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatrolSessionWorkbenchSummary {
    pub rev_id: u64,
    pub title: String,
    pub request_labels: Vec<String>,
    pub training_rows: usize,
}

impl PatrolSessionWorkbenchSummary {
    pub(crate) fn request_labels_line(&self) -> String {
        format!("workbench request_labels={}", self.request_labels.join(","))
    }
}

pub(crate) fn summary_lead_lines(
    wiki_line: String,
    readiness: PatrolScenarioReadiness,
    queue_depth: usize,
    counts: &[PatrolSessionSeverityCount],
    selected: Option<&PatrolSessionSelectedSummary>,
    workbench: Option<&PatrolSessionWorkbenchSummary>,
) -> Vec<String> {
    let mut lead_lines = vec![
        wiki_line,
        format!("readiness={readiness:?}"),
        format!("queue_depth={queue_depth}"),
        severity_counts_line(counts),
    ];

    lead_lines.push(selected_line(selected));

    if let Some(workbench) = workbench {
        lead_lines.push(format!(
            "workbench rev={} title=\"{}\" requests={} training_rows={}",
            workbench.rev_id,
            workbench.title,
            workbench.request_labels.len(),
            workbench.training_rows
        ));
    }

    lead_lines
}

pub(crate) fn selected_line(selected: Option<&PatrolSessionSelectedSummary>) -> String {
    match selected {
        Some(selected) => format!(
            "selected rev={} title=\"{}\" score={} signals={}",
            selected.rev_id, selected.title, selected.score, selected.signals
        ),
        None => "selected=none".to_owned(),
    }
}

fn severity_counts_line(counts: &[PatrolSessionSeverityCount]) -> String {
    let mut parts = Vec::new();

    for count in counts {
        parts.push(format!("{:?}={}", count.severity, count.count));
    }

    format!("severity_counts {}", parts.join(" "))
}

pub(crate) fn format_finding_text(finding: &PatrolScenarioFinding) -> String {
    format!(
        "{:?} {}: {}",
        finding.severity, finding.code, finding.message
    )
}
