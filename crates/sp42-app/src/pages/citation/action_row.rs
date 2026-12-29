//! Inline actions for one citation. The report replaces the row on re-verification.
use leptos::prelude::*;
use sp42_core::{CitationConcernKind, CitationFinding, ReverifyFindingRequest};
use sp42_ui::{
    Button, ButtonProps, ButtonSurface, Density, DiffEditPanel, DiffEditPanelProps, Field,
    FieldProps, Gap, Inline, InlineProps, MetaText, MetaTextProps, Select, SelectProps, Stack,
    StackProps, Tone,
};

use super::actions::{self, ClaimAction, Command, OpenPanel, Operation, Row};
use super::{
    FixCitationPanel, ReverifyTarget, concern_kind_options, fix_citation_route,
    resolve_concern_kind, select_value, suggested_concern_kind, textarea_value,
};
use crate::components::ui_children;
use crate::pages::{accepted_notice, concurrency::ReadSlot, refusal_detail};
use crate::platform::auth::execute_dev_auth_action;
use crate::platform::citation::reverify_finding;

#[derive(Clone, Copy)]
struct FindingActions {
    row: Row,
    request: StoredValue<ReverifyFindingRequest>,
    claim: StoredValue<String>,
    ordinal: u32,
    // Writes target the displayed revision. Re-verification reads the latest.
    rev_id: u64,
}

/// All three panels start closed and require operator confirmation.
pub(super) fn finding_action_row(
    finding: &CitationFinding,
    wiki_id: &str,
    title: &str,
    rev_id: u64,
    reverify_apply: Callback<ReverifyTarget>,
) -> AnyView {
    let row = Row::new();
    let actions = FindingActions {
        row,
        request: StoredValue::new(actions::reverify_request(wiki_id, title, finding)),
        claim: StoredValue::new(finding.claim.clone()),
        ordinal: finding.use_site_ordinal,
        rev_id,
    };
    let route = fix_citation_route(finding);
    let suggested = suggested_concern_kind(finding);
    let reads = ReadSlot::new();
    // Pending and rejected actions keep the panel mounted, preserving user input.
    let open = Memo::new(move |_| row.panel());

    Stack(
        StackProps::new(ui_children(move || {
            view! {
                {Inline(InlineProps::new(ui_children(move || view! {
                    {toggle(row, "Edit article text", OpenPanel::EditText)}
                    {toggle(row, "Fix citation", OpenPanel::FixCitation)}
                    {toggle(row, "Flag citation", OpenPanel::FlagCitation)}
                    {Button(ButtonProps::new("Re-verify")
                        .with_surface(ButtonSurface::Ghost)
                        .with_density(Density::Compact)
                        .with_disabled(Signal::derive(move || row.working()))
                        .on_click(move |_| actions.reverify(reads, reverify_apply)))}
                }.into_any())).with_gap(Gap::Small))}
                {move || (!row.status().is_empty()).then(|| {
                    MetaText(MetaTextProps::new(ui_children(move || {
                        view! { {row.status()} }.into_any()
                    })))
                })}
                {move || match open.get() {
                    OpenPanel::EditText => actions.edit_panel(),
                    OpenPanel::FixCitation => {
                        // Subscribe before component setup so a sibling save replaces this preview.
                        let generation = row.proposals.generation();
                        let (source_url, wiki_id, title) = actions.request.with_value(|target| {
                            (target.source_url.clone(), target.wiki_id.clone(), target.title.clone())
                        });
                        view! {
                            <FixCitationPanel
                                generation=generation route=route source_url=source_url
                                wiki_id=wiki_id title=title rev_id=rev_id row=row
                            />
                        }.into_any()
                    }
                    OpenPanel::FlagCitation => actions.flag_panel(suggested),
                    OpenPanel::None => ().into_any(),
                }}
            }.into_any()
        }))
        .with_gap(Gap::Small),
    )
    .into_any()
}

fn toggle(row: Row, label: &'static str, panel: OpenPanel) -> impl IntoView {
    Button(
        ButtonProps::new(label)
            .with_surface(ButtonSurface::Subtle)
            .with_density(Density::Compact)
            .with_disabled(Signal::derive(move || row.working()))
            .on_click(move |_| {
                row.send(Command::Toggle(panel));
            }),
    )
}

fn cancel(row: Row) -> impl IntoView {
    Button(
        ButtonProps::new("Cancel")
            .with_surface(ButtonSurface::Ghost)
            .with_density(Density::Compact)
            .with_disabled(Signal::derive(move || row.working()))
            .on_click(move |_| {
                row.send(Command::Close);
            }),
    )
}

impl FindingActions {
    fn reverify(self, reads: ReadSlot, apply: Callback<ReverifyTarget>) {
        let request = self.request.get_value();
        if request.ref_id.is_empty() {
            self.row.send(Command::Notice(
                "Re-verify needs an existing citation reference on the page.".into(),
            ));
            return;
        }
        if !self.row.send(Command::Start(Operation::Reverify)) {
            return;
        }
        let ticket = reads.begin();
        wasm_bindgen_futures::spawn_local(async move {
            let Some(result) = ticket.run(reverify_finding(&request)).await else {
                return;
            };
            match result {
                Ok(response) => {
                    if self.row.send(Command::Finish(
                        Operation::Reverify,
                        Ok("Re-verified.".into()),
                    )) {
                        apply.try_run((request.ref_id, self.ordinal, response));
                    }
                }
                Err(error) => {
                    self.row.send(Command::Finish(
                        Operation::Reverify,
                        Err(format!("Re-verify error: {error}")),
                    ));
                }
            }
        });
    }

    fn edit_panel(self) -> AnyView {
        let id = format!("sp42-citation-edit-{}", self.ordinal);
        view! {
            {MetaText(MetaTextProps::new(ui_children(|| view! {
                "The operator authors the replacement text — SP42 does not suggest one."
            }.into_any())))}
            {DiffEditPanel(
                // PRD-0014 requires an empty field. Only the operator authors the claim.
                DiffEditPanelProps::new(id.clone(), String::new(), ui_children(move || view! {
                    {Button(ButtonProps::new("Save edit")
                        .with_tone(Tone::Success)
                        .with_density(Density::Compact)
                        .with_disabled(Signal::derive(move || self.row.working()))
                        .on_click(move |_| {
                            let replacement = textarea_value(&id);
                            if replacement.trim().is_empty() {
                                self.row.send(Command::Notice("Enter the replacement text before saving.".into()));
                                return;
                            }
                            self.submit(ClaimAction::Edit { replacement });
                        }))}
                    {cancel(self.row)}
                }.into_any())),
            )}
        }.into_any()
    }

    fn flag_panel(self, suggested: Option<CitationConcernKind>) -> AnyView {
        let choice = format!("sp42-citation-concern-{}", self.ordinal);
        let field = choice.clone();
        let reason = format!("sp42-citation-reason-{}", self.ordinal);
        let initial = suggested
            .map(CitationConcernKind::label)
            .unwrap_or_default();
        Stack(StackProps::new(ui_children(move || view! {
            {Field(FieldProps::new("Concern kind", ui_children(move || {
                view! { {Select(SelectProps::new(field, concern_kind_options()).with_value(initial))} }.into_any()
            })))}
            {DiffEditPanel(DiffEditPanelProps::new(
                reason.clone(), String::new(), ui_children(move || view! {
                    {Button(ButtonProps::new("Confirm flag")
                        .with_tone(Tone::Warning)
                        .with_density(Density::Compact)
                        .with_disabled(Signal::derive(move || self.row.working()))
                        .on_click(move |_| {
                            let Some(kind) = resolve_concern_kind(select_value(&choice).as_deref(), suggested) else {
                                self.row.send(Command::Notice("Choose a concern kind before confirming.".into()));
                                return;
                            };
                            if self.claim.with_value(|text| text.trim().is_empty()) {
                                self.row.send(Command::Notice("This finding has no claim text to flag.".into()));
                                return;
                            }
                            self.submit(ClaimAction::Flag { kind, reason: textarea_value(&reason) });
                        }))}
                    {cancel(self.row)}
                }.into_any()),
            ))}
            {MetaText(MetaTextProps::new(ui_children(|| view! {
                "Optional reason above (threaded into the template's reason= parameter)."
            }.into_any())))}
        }.into_any())).with_gap(Gap::Small)).into_any()
    }

    fn submit(self, action: ClaimAction) {
        let (operation, label, notice) = match action {
            ClaimAction::Edit { .. } => (
                Operation::Edit,
                "Edit",
                "Edit saved. Click Re-verify to check whether it resolved the mismatch.",
            ),
            ClaimAction::Flag { .. } => (Operation::Flag, "Flag", "Citation flagged."),
        };
        let request = self.request.with_value(|target| {
            actions::claim_request(
                &target.wiki_id,
                &target.title,
                self.rev_id,
                self.claim.get_value(),
                action,
            )
        });
        if !self.row.send(Command::Start(operation)) {
            return;
        }
        wasm_bindgen_futures::spawn_local(async move {
            let result = match execute_dev_auth_action(&request).await {
                Ok(response) if response.accepted => {
                    Ok(accepted_notice(notice.to_string(), &response.warnings))
                }
                Ok(response) => Err(format!(
                    "{label} rejected: {}",
                    refusal_detail(
                        response.message.as_deref(),
                        response.api_code.as_deref(),
                        &response.warnings
                    )
                )),
                Err(error) => Err(format!("{label} error: {error}")),
            };
            self.row.send(Command::Finish(operation, result));
        });
    }
}
