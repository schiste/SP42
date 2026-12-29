use leptos::prelude::*;
use sp42_core::QueuedEdit;
use sp42_ui::{
    Align, Button, ButtonProps, DeltaText, DeltaTextProps, Gap, Inline, InlineProps, InlineState,
    NavigationItem, NavigationItemProps, NavigationItemState, NavigationPane, NavigationPaneProps,
    ScoreText, ScoreTextProps, ScoreTextState, Size, Stack, StackProps, StatusBadgeProps, Text,
    TextOverflow, TextProps, Tone,
};
use std::{collections::HashMap, sync::Arc};

use super::style::score_tone_for_score;
use super::ui_children;

const PAGE: usize = 50;
type Edits = Memo<Vec<Arc<QueuedEdit>>>;
type Groups = ReadSignal<HashMap<u64, Vec<u64>>>;
type Rows = Memo<HashMap<u64, (Arc<QueuedEdit>, usize)>>;

// The revision is the stable key within this wiki. Look up current details
// separately so a server refresh can replace an existing row in place.
fn indexed_rows(queue: Edits, groups: Groups) -> Rows {
    Memo::new(move |_| {
        queue.with(|items| {
            groups.with(|groups| {
                items
                    .iter()
                    .map(|item| {
                        let id = item.event.rev_id;
                        let count = groups.get(&id).map_or(1, Vec::len);
                        (id, (Arc::clone(item), count))
                    })
                    .collect()
            })
        })
    })
}

fn row_for(rows: Rows, rev_id: u64) -> Memo<Option<(Arc<QueuedEdit>, usize)>> {
    Memo::new(move |_| rows.with(|items| items.get(&rev_id).cloned()))
}

fn visible_ids(
    queue: Edits,
    selected: ReadSignal<Option<u64>>,
    requested: RwSignal<usize>,
) -> Memo<Vec<u64>> {
    Memo::new(move |previous: Option<&Vec<u64>>| {
        let selected = selected.get();
        let limit = requested.get().max(previous.map_or(0, Vec::len));
        queue.with(|items| {
            let needed = items
                .iter()
                .position(|item| Some(item.event.rev_id) == selected)
                .map_or(0, |index| (index / PAGE + 1) * PAGE);
            items
                .iter()
                .take(needed.max(limit))
                .map(|item| item.event.rev_id)
                .collect()
        })
    })
}

#[component]
pub fn QueueColumn(
    queue: Edits,
    selected_rev_id: ReadSignal<Option<u64>>,
    set_selected_rev_id: WriteSignal<Option<u64>>,
    group_rev_ids: Groups,
) -> impl IntoView {
    let count = Memo::new(move |_| queue.with(Vec::len));
    let requested = RwSignal::new(PAGE);
    let ids = visible_ids(queue, selected_rev_id, requested);
    let rows = indexed_rows(queue, group_rev_ids);
    NavigationPane(NavigationPaneProps::new(
        "Edit queue",
        "Queue",
        ui_children(move || {
            Stack(StackProps::new(ui_children(move || view! {
                <For each=move || ids.get() key=|id| *id children=move |id| {
                    let row = row_for(rows,id);
                    let selected = Memo::new(move |_| selected_rev_id.get() == Some(id));
                    move || row.with(|state| {
                        state.as_ref().map(|(item, count)| queue_item(item, *count, selected, set_selected_rev_id))
                    })
                }/>
                {move || (ids.with(Vec::len) < count.get()).then(|| {
                    Button(ButtonProps::new("Show more edits").on_click(move |_| {
                        requested.set(ids.with_untracked(Vec::len) + PAGE);
                    }))
                })}
            }.into_any())).with_gap(Gap::None)).into_any()
        }),
    ).with_heading_signal(Signal::derive(move || format!("Queue ({})", count.get()))))
}

fn queue_item(
    item: &QueuedEdit,
    group_count: usize,
    selected: Memo<bool>,
    set_selected_rev_id: WriteSignal<Option<u64>>,
) -> impl IntoView + use<> {
    let score = item.score.total;
    let title = item.event.title.clone();
    let is_patrolled = item.event.is_patrolled.is_enabled();
    let user = item.event.performer.stable_label().to_owned();
    let delta = item.event.byte_delta;
    let rev_id = item.event.rev_id;
    NavigationItem(navigation_item_props(
        score,
        is_patrolled,
        selected.into(),
        move |_| set_selected_rev_id.set(Some(rev_id)),
        ui_children(move || {
            view! {
                {Inline(
                    InlineProps::new(ui_children(move || {
                        view! {
                            {ScoreText(
                                ScoreTextProps::new(score)
                                    .with_tone(score_tone_for_score(score))
                                    .with_state(ScoreTextState::TextOnly)
                                    .with_size(Size::Medium),
                            )}
                            {Text(
                                TextProps::new(ui_children(move || {
                                    view! { {title} }.into_any()
                                }))
                                .with_size(Size::Small)
                                .with_overflow(TextOverflow::ClampTwo),
                            )}
                        }
                        .into_any()
                    }))
                    .with_gap(Gap::Small)
                    .with_align(Align::Baseline)
                    .with_state(InlineState::NoWrap),
                )}
                {Inline(
                    InlineProps::new(ui_children(move || {
                        view! {
                            {Text(
                                TextProps::new(ui_children(move || {
                                    view! { {user} }.into_any()
                                }))
                                .with_tone(Tone::Muted)
                                .with_size(Size::XSmall),
                            )}
                            {DeltaText(
                                DeltaTextProps::new(delta)
                                    .with_size(Size::XSmall),
                            )}
                            {if is_patrolled {
                                sp42_ui::StatusBadge(
                                    StatusBadgeProps::new("P")
                                        .with_tone(Tone::Success)
                                        .with_size(Size::Small),
                                ).into_any()
                            } else {
                                ().into_any()
                            }}
                            {if group_count > 1 {
                                sp42_ui::StatusBadge(
                                    StatusBadgeProps::new(format!("{group_count} edits"))
                                        .with_tone(Tone::Accent)
                                        .with_size(Size::Small),
                                ).into_any()
                            } else {
                                ().into_any()
                            }}
                        }
                        .into_any()
                    }))
                    .with_gap(Gap::Small),
                )}
            }
            .into_any()
        }),
    ))
}

fn navigation_item_props(
    score: i32,
    is_patrolled: bool,
    selected: Signal<bool>,
    on_click: impl Fn(leptos::ev::MouseEvent) + Send + Sync + 'static,
    children: Children,
) -> NavigationItemProps {
    let props = NavigationItemProps::new(children)
        .with_selected(selected)
        .with_tone(score_tone_for_score(score))
        .on_click(on_click);
    if is_patrolled {
        props.with_state(NavigationItemState::Subdued)
    } else {
        props
    }
}

#[cfg(test)]
pub(crate) fn test_edit(rev_id: u64) -> Arc<QueuedEdit> {
    use sp42_core::{CompositeScore, EditEvent, FlagState};
    Arc::new(QueuedEdit {
        event: EditEvent {
            wiki_id: "enwiki".into(),
            title: format!("Article {rev_id}"),
            namespace: 0,
            rev_id,
            old_rev_id: Some(rev_id - 1),
            performer: "Patroller".into(),
            timestamp_ms: 0,
            is_bot: FlagState::Disabled,
            is_minor: FlagState::Disabled,
            is_new_page: FlagState::Disabled,
            tags: vec![],
            comment: None,
            byte_delta: 0,
            is_patrolled: FlagState::Disabled,
            content_model: None,
        },
        score: CompositeScore {
            total: 0,
            contributions: vec![],
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wasm_bindgen_test::wasm_bindgen_test;
    #[wasm_bindgen_test]
    fn live_prepend_preserves_all_retained_row_renders_and_updates_current_metadata() {
        let owner = Owner::new();
        owner.with(|| {
            let items = RwSignal::new((1..=200).map(test_edit).collect::<Vec<_>>());
            let queue = Memo::new(move |_| items.get());
            let (selected, select) = signal(Some(1));
            let (groups, group) = signal(HashMap::new());
            let requested = RwSignal::new(PAGE);
            let ids = visible_ids(queue, selected, requested);
            assert_eq!(ids.with_untracked(Vec::len), PAGE);
            requested.set(2 * PAGE);
            assert_eq!(ids.with_untracked(Vec::len), 2 * PAGE);
            select.set(Some(200));
            assert_eq!(ids.with_untracked(Vec::len), 200);
            let rows = indexed_rows(queue, groups);
            let renders = Arc::new(AtomicUsize::new(0));
            let retained = (1..200)
                .map(|id| {
                    let row = row_for(rows, id);
                    let renders = renders.clone();
                    Memo::new(move |_| {
                        row.with(|state| {
                            state.as_ref().map(|(edit, count)| {
                                renders.fetch_add(1, Ordering::Relaxed);
                                (edit.score.total, *count)
                            })
                        })
                    })
                })
                .collect::<Vec<_>>();
            let read = || {
                for item in &retained {
                    assert!(item.get_untracked().is_some());
                }
            };
            read();
            assert_eq!(renders.load(Ordering::Relaxed), 199);
            items.update(|items| {
                items.pop();
                items.insert(0, test_edit(201));
            });
            assert_eq!(ids.with_untracked(|ids| ids[0]), 201);
            read();
            assert_eq!(renders.load(Ordering::Relaxed), 199);
            items.update(|items| Arc::make_mut(&mut items[1]).score.total = 90);
            group.update(|groups| {
                groups.insert(1, vec![1, 99]);
            });
            read();
            assert_eq!(retained[0].get_untracked(), Some((90, 2)));
            assert_eq!(renders.load(Ordering::Relaxed), 200);
        });
    }
}
