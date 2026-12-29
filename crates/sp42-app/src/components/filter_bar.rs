use leptos::prelude::*;
use sp42_core::FlagState;
use sp42_ui::{
    Button, ButtonProps, ButtonSurface, Checkbox, CheckboxProps, Density, Field, FieldProps,
    FilterDisclosure, FilterDisclosureProps, Select, SelectOption, SelectProps, Separator, Spacer,
    TextInput, TextInputProps, Width,
};

use super::{on_text_input, ui_children};
use crate::platform::live::PatrolFilterParams;

const NAMESPACE_OPTIONS: &[(i32, &str)] = &[
    (0, "Main"),
    (1, "Talk"),
    (2, "User"),
    (3, "User talk"),
    (4, "Project"),
    (6, "File"),
    (10, "Template"),
    (14, "Category"),
    // Wikibase property namespace; default-selected only on wikis whose
    // resolved defaults include it (the wikidata family).
    (120, "Property"),
];

#[component]
pub fn FilterBar(
    filters: ReadSignal<PatrolFilterParams>,
    set_filters: WriteSignal<PatrolFilterParams>,
    next_continue: ReadSignal<Option<String>>,
    /// The active wiki's resolved default namespaces — what the server uses for an
    /// unfiltered query. Shown as "checked when no explicit selection" so the
    /// checkboxes match server behavior for configured wikis. Codex review #90.
    default_namespaces: ReadSignal<Vec<i32>>,
) -> impl IntoView {
    let controls = FilterControls {
        filters,
        set_filters,
    };
    FilterDisclosure(FilterDisclosureProps::new(
        Signal::derive(move || filters.with(filter_summary)),
        ui_children(move || {
            view! {
                {filter_select(
                    "Limit:",
                    SelectProps::new("patrol-limit", numeric_options(&["15", "25", "50"]))
                        .with_value(Signal::derive(move || filters.with(|f| f.query.limit.to_string())))
                        .with_density(Density::Compact)
                        .on_change(move |ev| {
                            let value = event_target_value(&ev).parse().unwrap_or(15);
                            controls.change(|f| f.query.limit = value);
                        }),
                )}
                {Separator()}
                {controls.checkbox("filter-unpatrolled", "Unpatrolled only",
                    |f| f.query.unpatrolled_only.is_enabled(),
                    |f, checked| f.query.unpatrolled_only = FlagState::from(checked))}
                {controls.checkbox("filter-hide-minor", "Hide minor",
                    |f| !f.query.include_minor.is_enabled(),
                    |f, checked| f.query.include_minor = FlagState::from(!checked))}
                {controls.checkbox("filter-bots", "Bots",
                    |f| f.query.include_bots.is_enabled(),
                    |f, checked| f.query.include_bots = FlagState::from(checked))}
                {Separator()}
                {controls.checkbox("filter-registered", "Registered",
                    |f| f.query.include_registered.is_enabled(),
                    |f, checked| f.query.include_registered = FlagState::from(checked))}
                {controls.checkbox("filter-anonymous", "Anonymous",
                    |f| f.query.include_anonymous.is_enabled(),
                    |f, checked| f.query.include_anonymous = FlagState::from(checked))}
                {controls.checkbox("filter-temporary", "Temporary",
                    |f| f.query.include_temporary.is_enabled(),
                    |f, checked| f.query.include_temporary = FlagState::from(checked))}
                {controls.checkbox("filter-hide-new-pages", "Hide new pages",
                    |f| !f.query.include_new_pages.is_enabled(),
                    |f, checked| f.query.include_new_pages = FlagState::from(!checked))}
                {controls.checkbox("filter-group-edits", "Group edits",
                    |f| f.group_edits,
                    |f, checked| f.group_edits = checked)}
                {Separator()}
                {controls.minimum_score()}
                {controls.tag()}
                {Separator()}
                {NAMESPACE_OPTIONS.iter().map(|&(ns, name)| {
                    controls.namespace(ns, name, default_namespaces)
                }).collect_view()}
                {Spacer()}
                {Button(
                    ButtonProps::new("Load older \u{25b8}")
                        .with_surface(ButtonSurface::Ghost)
                        .with_density(Density::Compact)
                        .with_disabled(Signal::derive(move || next_continue.with(Option::is_none)))
                        .on_click(move |_| {
                            if let Some(token) = next_continue.get_untracked() {
                                set_filters.update(|f| f.query.rccontinue = Some(token));
                            }
                        }),
                )}
            }
            .into_any()
        }),
    ))
}

fn filter_summary(filters: &PatrolFilterParams) -> String {
    let query = &filters.query;
    let mut parts = vec![format!("Filters: {} edits", query.limit)];
    if query.unpatrolled_only.is_enabled() {
        parts.push("unpatrolled".to_string());
    }
    if !query.include_minor.is_enabled() {
        parts.push("no minor".to_string());
    }
    if query.include_bots.is_enabled() {
        parts.push("+ bots".to_string());
    }
    if let Some(tag) = &query.tag_filter {
        parts.push(format!("tag:{tag}"));
    }
    parts.join(", ")
}

#[derive(Clone, Copy)]
struct FilterControls {
    filters: ReadSignal<PatrolFilterParams>,
    set_filters: WriteSignal<PatrolFilterParams>,
}

impl FilterControls {
    // All changes except explicit pagination start a new result set.
    fn change(self, update: impl FnOnce(&mut PatrolFilterParams)) {
        self.set_filters.update(|current| {
            current.query.rccontinue = None;
            update(current);
        });
    }

    fn checkbox(
        self,
        id: &'static str,
        label: &'static str,
        checked: fn(&PatrolFilterParams) -> bool,
        update: fn(&mut PatrolFilterParams, bool),
    ) -> impl IntoView {
        filter_checkbox(
            id,
            label,
            Signal::derive(move || self.filters.with(checked)),
            move |ev| {
                let value = event_target_checked(&ev);
                self.change(|filters| update(filters, value));
            },
        )
    }

    fn minimum_score(self) -> impl IntoView {
        filter_select(
            "Min score:",
            SelectProps::new(
                "filter-min-score",
                numeric_options(&["0", "10", "20", "30", "50", "70"]),
            )
            .with_value(Signal::derive(move || {
                self.filters
                    .with(|f| f.query.min_score.unwrap_or(0).to_string())
            }))
            .with_density(Density::Compact)
            .on_change(move |ev| {
                let value = event_target_value(&ev).parse().unwrap_or(0);
                self.change(|f| f.query.min_score = (value != 0).then_some(value));
            }),
        )
    }

    fn tag(self) -> impl IntoView {
        Field(
            FieldProps::new(
                "Tag:",
                ui_children(move || {
                    TextInput(
                        TextInputProps::new("filter-tag")
                            .with_value(Signal::derive(move || {
                                self.filters
                                    .with(|f| f.query.tag_filter.clone().unwrap_or_default())
                            }))
                            .with_placeholder("e.g. mw-reverted")
                            .with_density(Density::Compact)
                            .with_width(Width::Short)
                            .on_change(on_text_input(move |value| {
                                let tag = value.trim();
                                self.change(|f| {
                                    f.query.tag_filter = (!tag.is_empty()).then(|| tag.to_owned());
                                });
                            })),
                    )
                    .into_any()
                }),
            )
            .with_id("filter-tag")
            .with_density(Density::Compact),
        )
    }

    fn namespace(
        self,
        ns: i32,
        name: &'static str,
        defaults: ReadSignal<Vec<i32>>,
    ) -> impl IntoView {
        filter_checkbox(
            format!("filter-namespace-{ns}"),
            name,
            Signal::derive(move || {
                self.filters.with(|filters| {
                    let namespaces = &filters.query.namespaces;
                    if namespaces.is_empty() {
                        defaults.with(|items| items.contains(&ns))
                    } else {
                        namespaces.contains(&ns)
                    }
                })
            }),
            move |ev| {
                let checked = event_target_checked(&ev);
                self.change(|filters| {
                    let list = &mut filters.query.namespaces;
                    if list.is_empty() {
                        *list = defaults.get_untracked();
                    }
                    if checked && !list.contains(&ns) {
                        list.push(ns);
                        list.sort_unstable();
                    } else if !checked {
                        list.retain(|&n| n != ns);
                    }
                });
            },
        )
    }
}

fn filter_select(label: &'static str, select: SelectProps) -> impl IntoView {
    let field_id = select.id().to_string();
    Field(
        FieldProps::new(
            label,
            ui_children(move || {
                view! {
                    {Select(select)}
                }
                .into_any()
            }),
        )
        .with_id(field_id)
        .with_density(Density::Compact),
    )
}

fn filter_checkbox(
    id: impl Into<String>,
    label: impl Into<String>,
    checked: Signal<bool>,
    on_change: impl Fn(leptos::ev::Event) + Send + Sync + 'static,
) -> impl IntoView {
    Checkbox(
        CheckboxProps::new(id, label)
            .with_checked(checked)
            .with_density(Density::Compact)
            .on_change(on_change),
    )
}

fn numeric_options(values: &[&str]) -> Vec<SelectOption> {
    values
        .iter()
        .map(|value| SelectOption::new(*value, *value))
        .collect()
}

#[cfg(target_arch = "wasm32")]
fn event_target_value(ev: &leptos::ev::Event) -> String {
    use wasm_bindgen::JsCast;
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok())
        .map(|el| el.value())
        .unwrap_or_default()
}

#[cfg(target_arch = "wasm32")]
fn event_target_checked(ev: &leptos::ev::Event) -> bool {
    use wasm_bindgen::JsCast;
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
        .is_some_and(|el| el.checked())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn changing_a_filter_resets_the_cursor_and_keeps_other_settings() {
        let owner = Owner::new();
        owner.with(|| {
            let mut initial = PatrolFilterParams::default();
            initial.query.limit = 25;
            initial.query.rccontinue = Some("next".into());
            let (filters, set_filters) = signal(initial);
            let controls = FilterControls {
                filters,
                set_filters,
            };
            controls.change(|f| f.query.tag_filter = Some("mw-reverted".into()));
            filters.with_untracked(|current| {
                assert!(current.query.rccontinue.is_none());
                assert_eq!(current.query.limit, 25);
                let label = filter_summary(current);
                assert!(label.starts_with("Filters: 25 edits"));
                assert!(label.ends_with("tag:mw-reverted"));
            });
        });
    }
}
