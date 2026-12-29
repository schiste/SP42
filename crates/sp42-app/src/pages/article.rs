use leptos::prelude::*;
use sp42_core::ArticleInventory;
use sp42_ui::{
    Button, ButtonProps, ButtonType, CommandBar, CommandBarProps, CommandTitle, CommandTitleProps,
    DataPanel, DataPanelProps, Density, EmptyText, EmptyTextProps, Field, FieldProps,
    InventoryHeader, InventoryHeaderProps, InventoryShell, InventoryShellProps, MetaText,
    MetaTextProps, NotesPanel, NotesPanelProps, PageShell, PageShellProps, PanelGrid,
    PanelGridProps, ResultCard, ResultCardHeader, ResultCardHeaderProps, ResultCardProps,
    ResultList, ResultListProps, Size, StatGrid, StatGridProps, StatItem, StatItemProps,
    StatusRegion, StatusRegionProps, Text, TextElement, TextInput, TextInputProps, TextProps,
    TextWeight, Tone, Width,
};

use super::{LoadState, concurrency::ReadSlot};
use crate::components::{on_text_input, ui_children};
use crate::platform::article::fetch_article_inventory;
use crate::platform::config::selected_wiki_id;

#[component]
pub fn ArticleSurface() -> impl IntoView {
    let (wiki_id, set_wiki_id) = signal(selected_wiki_id());
    let (title, set_title) = signal(String::new());
    let inventory = RwSignal::new(LoadState::<InventoryPreview>::Idle);

    let reads = ReadSlot::new();
    let load_action = Action::new_local(move |(): &()| {
        let ticket = reads.begin();
        let wiki = wiki_id.get_untracked();
        let article_title = title.get_untracked();
        async move {
            let trimmed_title = article_title.trim().to_string();
            let result = if trimmed_title.is_empty() {
                Err("Enter an article title before loading inventory.".to_string())
            } else {
                let Some(result) = ticket
                    .run(fetch_article_inventory(&wiki, &trimmed_title))
                    .await
                else {
                    return;
                };
                result
            };
            LoadState::resolve(inventory, result.map(InventoryPreview::from));
        }
    });

    PageShell(PageShellProps::new(ui_children(move || {
        view! {
            {CommandBar(
                CommandBarProps::new(ui_children(move || view! {
                    {CommandTitle(CommandTitleProps::new(
                        "Article Workspace",
                        "Current page inventory",
                    ))}
                    {Field(FieldProps::new(
                        "Wiki",
                        ui_children(move || view! {
                            {TextInput(
                                TextInputProps::new("article-wiki")
                                    .with_value(Signal::derive(move || wiki_id.get()))
                                    .with_width(Width::Short)
                                    .with_density(Density::Compact)
                                    .on_input(on_text_input(move |value| set_wiki_id.set(value)))
                            )}
                        }.into_any()),
                    ))}
                    {Field(FieldProps::new(
                        "Title",
                        ui_children(move || view! {
                            {TextInput(
                                TextInputProps::new("article-title")
                                    .with_value(Signal::derive(move || title.get()))
                                    .with_placeholder("Article title")
                                    .with_width(Width::Full)
                                    .with_density(Density::Compact)
                                    .on_input(on_text_input(move |value| set_title.set(value)))
                            )}
                        }.into_any()),
                    ))}
                    {Button(
                        ButtonProps::new("Load")
                            .with_type(ButtonType::Submit)
                            .with_tone(Tone::Success)
                            .with_density(Density::Compact)
                            .with_disabled(Signal::derive(move || inventory.with(LoadState::is_loading)))
                    )}
                }.into_any()))
                .on_submit(move |ev| {
                    ev.prevent_default();
                    LoadState::dispatch(inventory, load_action);
                })
            )}

            {move || match inventory.get() {
                LoadState::Failed(error) => StatusRegion(
                    StatusRegionProps::new(ui_children(move || view! { {error} }.into_any()))
                        .with_tone(Tone::Danger),
                ).into_any(),
                LoadState::Ready(next_inventory) => view! { <ArticleInventoryView inventory=next_inventory /> }.into_any(),
                LoadState::Loading => sp42_ui::LoadingRegion(
                    sp42_ui::LoadingRegionProps::new("Loading article inventory...")
                ).into_any(),
                LoadState::Idle => StatusRegion(StatusRegionProps::new(ui_children(|| {
                    view! {
                        "Load an article to see sections, citations, templates, categories, media references, and cross-project links."
                    }
                    .into_any()
                })))
                .into_any(),
            }}
        }
        .into_any()
    })))
}

#[derive(Clone)]
struct InventoryPreview {
    wiki_id: String,
    title: String,
    summary: Vec<(&'static str, String)>,
    sections: Preview<String>,
    references: Preview<ReferencePreview>,
    templates: Preview<String>,
    categories: Preview<String>,
    media: Preview<(String, String)>,
    interwiki_links: Preview<String>,
    notes: Vec<String>,
}

#[derive(Clone)]
struct ReferencePreview {
    heading: String,
    status: &'static str,
    counts: String,
    preview: String,
}

#[derive(Clone)]
struct Preview<T> {
    count: usize,
    visible: Box<[T]>,
}

impl<T> Preview<T> {
    fn new<U>(all: Vec<U>, limit: usize, project: impl Fn(U) -> T) -> Self {
        Self {
            count: all.len(),
            visible: all.into_iter().take(limit).map(project).collect(),
        }
    }
}

impl From<ArticleInventory> for InventoryPreview {
    fn from(inventory: ArticleInventory) -> Self {
        let compact = |items| Preview::new(items, 16, std::convert::identity);
        Self {
            summary: inventory_summary(&inventory),
            wiki_id: inventory.wiki_id,
            title: inventory.title,
            // Older payloads can supply the section count without headings.
            sections: Preview {
                count: inventory.section_count,
                ..compact(inventory.section_headings)
            },
            references: Preview::new(inventory.references, 12, |item| ReferencePreview {
                heading: format!(
                    "#{} {}",
                    item.ordinal,
                    item.name.as_deref().unwrap_or("unnamed")
                ),
                status: if item.has_content { "content" } else { "reuse" },
                counts: format!(
                    "{} citation template(s), {} URL(s)",
                    item.citation_template_count,
                    item.bare_urls.len()
                ),
                preview: item.preview,
            }),
            templates: compact(inventory.templates),
            categories: compact(inventory.categories),
            media: Preview::new(inventory.media_references, 12, |item| {
                (item.display_title, item.usage_signature)
            }),
            interwiki_links: compact(inventory.interwiki_links),
            notes: inventory.notes,
        }
    }
}

#[component]
fn ArticleInventoryView(inventory: InventoryPreview) -> impl IntoView {
    InventoryShell(InventoryShellProps::new(ui_children(move || {
        view! {
            {InventoryHeader(
                InventoryHeaderProps::new(inventory.wiki_id, inventory.title)
                    .with_actions(ui_children(move || view! {
                        {StatGrid(StatGridProps::new(ui_children(move || view! {
                            {inventory.summary
                                .into_iter()
                                .map(|(label, value)| StatItem(StatItemProps::new(label, value)))
                                .collect_view()}
                        }.into_any())))}
                    }.into_any()))
            )}

            {PanelGrid(PanelGridProps::new(ui_children(move || view! {
                <InventoryPanel title="Sections".to_string() count=inventory.sections.count>
                    <CompactList values=inventory.sections.visible empty="No section headings detected.".to_string() />
                </InventoryPanel>
                <InventoryPanel title="References".to_string() count=inventory.references.count>
                    <ReferenceList references=inventory.references.visible />
                </InventoryPanel>
                <InventoryPanel title="Templates".to_string() count=inventory.templates.count>
                    <CompactList values=inventory.templates.visible empty="No templates detected.".to_string() />
                </InventoryPanel>
                <InventoryPanel title="Categories".to_string() count=inventory.categories.count>
                    <CompactList values=inventory.categories.visible empty="No categories detected.".to_string() />
                </InventoryPanel>
                <InventoryPanel title="Media".to_string() count=inventory.media.count>
                    <MediaList references=inventory.media.visible />
                </InventoryPanel>
                <InventoryPanel title="Cross-project links".to_string() count=inventory.interwiki_links.count>
                    <CompactList values=inventory.interwiki_links.visible empty="No interwiki or sister-project links detected.".to_string() />
                </InventoryPanel>
            }.into_any())))}

            {NotesPanel(NotesPanelProps::new("Readiness Notes", ui_children(move || view! {
                {inventory.notes
                    .into_iter()
                    .map(|note| {
                        Text(
                            TextProps::new(ui_children(move || view! { {note} }.into_any()))
                                .with_element(TextElement::Paragraph),
                        )
                    })
                    .collect_view()}
            }.into_any())))}
        }
        .into_any()
    })))
}

#[component]
fn InventoryPanel(title: String, count: usize, children: Children) -> impl IntoView {
    DataPanel(DataPanelProps::new(title, children).with_count(count.to_string()))
}

#[component]
fn CompactList(values: Box<[String]>, empty: String) -> impl IntoView {
    if values.is_empty() {
        return EmptyText(EmptyTextProps::new(empty)).into_any();
    }

    ResultList(ResultListProps::new(ui_children(move || {
        view! {
            {values
                .into_iter()
                .map(|value| {
                    ResultCard(ResultCardProps::new(ui_children(move || {
                        view! {
                            {Text(TextProps::new(ui_children(move || {
                                view! { {value} }.into_any()
                            })))}
                        }.into_any()
                    })))
                })
                .collect_view()}
        }
        .into_any()
    })))
    .into_any()
}

#[component]
fn ReferenceList(references: Box<[ReferencePreview]>) -> impl IntoView {
    if references.is_empty() {
        return EmptyText(EmptyTextProps::new("No <ref> tags detected.")).into_any();
    }

    ResultList(ResultListProps::new(ui_children(move || {
        view! {
            {references
                .into_iter()
                .map(|ReferencePreview { heading, status, counts, preview }| {
                    ResultCard(ResultCardProps::new(ui_children(move || {
                        view! {
                            {ResultCardHeader(
                                ResultCardHeaderProps::new(ui_children(move || {
                                    view! {
                                        {Text(
                                            TextProps::new(ui_children(move || {
                                                view! { {heading} }.into_any()
                                            }))
                                            .with_weight(TextWeight::Bold)
                                        )}
                                    }
                                    .into_any()
                                }))
                                .with_actions(ui_children(move || {
                                    view! {
                                        {MetaText(MetaTextProps::new(ui_children(move || {
                                            view! { {status} }.into_any()
                                        })))}
                                    }.into_any()
                                }))
                            )}
                            {MetaText(MetaTextProps::new(ui_children(move || {
                                view! {
                                    {counts}
                                }
                                .into_any()
                            })))}
                            {Text(
                                TextProps::new(ui_children(move || view! { {preview} }.into_any()))
                                    .with_tone(Tone::Muted)
                                    .with_size(Size::Small)
                                    .with_element(TextElement::Paragraph)
                            )}
                        }
                        .into_any()
                    })))
                })
                .collect_view()}
        }
        .into_any()
    })))
    .into_any()
}

#[component]
fn MediaList(references: Box<[(String, String)]>) -> impl IntoView {
    if references.is_empty() {
        return EmptyText(EmptyTextProps::new(
            "No file, gallery, or template media references detected.",
        ))
        .into_any();
    }

    ResultList(ResultListProps::new(ui_children(move || {
        view! {
            {references
                .into_iter()
                .map(|(display_title, usage_signature)| {
                    ResultCard(ResultCardProps::new(ui_children(move || {
                        view! {
                            {Text(
                                TextProps::new(ui_children(move || {
                                    view! { {display_title} }.into_any()
                                }))
                                .with_weight(TextWeight::Bold)
                            )}
                            {Text(
                                TextProps::new(ui_children(move || {
                                    view! { {usage_signature} }.into_any()
                                }))
                                .with_tone(Tone::Muted)
                                .with_size(Size::Small)
                            )}
                        }
                        .into_any()
                    })))
                })
                .collect_view()}
        }
        .into_any()
    })))
    .into_any()
}

fn inventory_summary(inventory: &ArticleInventory) -> Vec<(&'static str, String)> {
    vec![
        ("Bytes", inventory.byte_len.to_string()),
        ("Sections", inventory.section_count.to_string()),
        ("Refs", inventory.reference_count().to_string()),
        (
            "Cite templates",
            inventory.citation_templates.len().to_string(),
        ),
        (
            "Citation-needed",
            inventory.citation_needed_templates.len().to_string(),
        ),
        ("Media", inventory.media_count().to_string()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn inventory_keeps_totals_and_only_the_visible_rows_in_source_order() {
        let mut inventory = sp42_core::build_article_inventory(
            "enwiki",
            "Title",
            "<ref>https://example.org/a</ref>[[File:Example.jpg]]",
        );
        inventory.section_count = 35;
        inventory.templates = (0..32).map(|i| format!("Template {i}")).collect();
        inventory.references = vec![inventory.references[0].clone(); 24];
        inventory.media_references = vec![inventory.media_references[0].clone(); 25];
        let expected = inventory_summary(&inventory);
        let preview = InventoryPreview::from(inventory);
        assert_eq!(preview.summary, expected);
        assert_eq!(preview.sections.count, 35);
        assert!(preview.sections.visible.is_empty());
        assert_eq!(preview.templates.count, 32);
        assert_eq!(preview.templates.visible.len(), 16);
        assert_eq!(preview.templates.visible[15], "Template 15");
        assert_eq!(preview.references.count, 24);
        assert_eq!(preview.references.visible.len(), 12);
        assert_eq!(
            preview.references.visible[0].counts,
            "0 citation template(s), 1 URL(s)"
        );
        assert_eq!(preview.media.count, 25);
        assert_eq!(preview.media.visible.len(), 12);
    }
}
