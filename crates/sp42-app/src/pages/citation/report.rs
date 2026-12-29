//! Revision bindings belong to this loaded report, outside the wire DTO.

use sp42_citation::FindingGroup;
use sp42_core::{
    CitationFinding, PageVerificationReport, ReverifyFindingResponse, apply_reverified_finding,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct LoadedReport {
    pub(super) report: PageVerificationReport,
    // A fresh load can contain the very same page, revision and reference IDs.
    pub(super) identity: Arc<()>,
    revisions: BTreeMap<(String, u32), u64>,
}

impl LoadedReport {
    pub(super) fn new(report: PageVerificationReport) -> Self {
        Self {
            report,
            identity: Arc::new(()),
            revisions: BTreeMap::new(),
        }
    }

    /// Bucket references to the original findings. The page report is the only
    /// owner of the full evidence and stays in wire order for re-verification.
    pub(super) fn groups(&self) -> impl Iterator<Item = (FindingGroup, Vec<&CitationFinding>)> {
        let mut groups = FindingGroup::ALL.map(|group| (group, Vec::new()));
        for finding in &self.report.findings {
            let group = FindingGroup::of(finding);
            groups[usize::from(group.order())].1.push(finding);
        }
        groups.into_iter().filter_map(|(group, mut items)| {
            items.sort_by_key(|finding| finding.use_site_ordinal);
            (!items.is_empty()).then_some((group, items))
        })
    }

    pub(super) fn action_revision(&self, finding: &CitationFinding) -> u64 {
        self.revisions
            .get(&(finding.ref_id.clone(), finding.use_site_ordinal))
            .copied()
            .unwrap_or(self.report.rev_id)
    }

    pub(super) fn apply(
        &mut self,
        identity: &Arc<()>,
        ref_id: String,
        ordinal: u32,
        result: ReverifyFindingResponse,
    ) -> bool {
        if !Arc::ptr_eq(identity, &self.identity)
            || !apply_reverified_finding(&mut self.report, &ref_id, ordinal, result.finding)
        {
            return false;
        }
        // Only this finding was rechecked. Sibling actions must still use
        // their own baserevid, even if a verdict changed the group order.
        self.revisions.insert((ref_id, ordinal), result.rev_id);
        true
    }
}
