//! Data shared by the operator overview and session digest.

use serde::{Deserialize, Serialize};

use crate::patrol_scenario_report::ReportSeverity;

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
