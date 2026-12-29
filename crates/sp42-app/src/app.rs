use leptos::prelude::*;
use sp42_ui::{
    Button, ButtonProps, ButtonSurface, ButtonType, Density, ErrorState, ErrorStateProps, Field,
    FieldProps, Gap, GateCard, GateCardProps, GateShell, GateShellProps, Heading, HeadingLevel,
    HeadingProps, Link, LinkProps, Stack, StackProps, Text, TextElement, TextInput, TextInputProps,
    TextInputType, TextProps, Tone, Width, WorkspaceBody, WorkspaceBodyProps, WorkspaceBrand,
    WorkspaceBrandProps, WorkspaceInlineForm, WorkspaceInlineFormProps, WorkspaceNav,
    WorkspaceNavProps, WorkspaceSession, WorkspaceSessionProps, WorkspaceShell,
    WorkspaceShellProps, WorkspaceTab, WorkspaceTabProps, WorkspaceTabs, WorkspaceTabsProps,
};

use crate::components::ui_children;
use crate::pages::{
    LoadState,
    concurrency::{ReadSlot, ReadTicket},
};
use crate::platform::auth::{
    AuthSession, bootstrap_local_session, fetch_auth_session, logout, save_local_credentials,
    try_begin_login,
};
use crate::platform::config::{
    is_local_deployment, is_split_origin_deployment, selected_wiki_id, try_request_wiki_switch,
};
use crate::platform::{console, globals::EventListener};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceView {
    Patrol,
    Article,
    Citation,
}

#[derive(Clone)]
enum AuthState {
    Loading,
    Unavailable,
    Ready {
        session: AuthSession,
        wiki_id: String,
    },
}

impl AuthState {
    fn should_replace(&self, next: &AuthSession, wiki: &str) -> bool {
        match self {
            Self::Loading | Self::Unavailable => true,
            // Refresh login metadata on every unauthenticated probe. For a live
            // workspace keep UI state only while identity and permissions agree.
            Self::Ready {
                session: current,
                wiki_id,
            } => {
                use std::collections::BTreeSet;
                !next.authenticated
                    || !current.authenticated
                    || wiki_id != wiki
                    || current.csrf_token != next.csrf_token
                    || current.username != next.username
                    || current.scopes.iter().collect::<BTreeSet<_>>()
                        != next.scopes.iter().collect()
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Recheck {
    Background,
    Unauthorized,
    SessionChanged,
}

#[derive(Clone, Copy)]
struct SessionGate {
    state: RwSignal<AuthState>,
    probes: ReadSlot,
    diagnostics: ReadSlot,
    confirmation_required: StoredValue<bool>,
}

impl SessionGate {
    fn new() -> Self {
        Self {
            state: RwSignal::new(AuthState::Loading),
            probes: ReadSlot::new(),
            diagnostics: ReadSlot::new(),
            confirmation_required: StoredValue::new(false),
        }
    }

    fn clear_diagnostics(self) {
        self.diagnostics.cancel();
        crate::platform::bootstrap::clear_session_status();
    }

    fn invalidate(self) {
        crate::platform::auth::invalidate_session();
        self.clear_diagnostics();
    }

    fn begin(self, reason: Recheck) -> ReadTicket {
        if !matches!(reason, Recheck::Background) {
            self.invalidate();
            // The requirement belongs to the gate. A visibility event can
            // replace the in-flight request but cannot waive confirmation.
            self.confirmation_required.set_value(true);
        }
        if matches!(reason, Recheck::SessionChanged) {
            self.state.set(AuthState::Loading);
        }
        self.probes.begin()
    }

    fn refresh(self, reason: Recheck) {
        let probe = self.begin(reason);
        wasm_bindgen_futures::spawn_local(async move {
            if let Some(result) = probe.run(fetch_auth_session()).await {
                self.finish(result, selected_wiki_id());
            }
        });
    }

    fn finish(self, result: Result<AuthSession, String>, wiki_id: String) {
        match result {
            Ok(session) => {
                self.confirmation_required.set_value(false);
                // Keep drafts and avoid a remount/reprobe loop when an API
                // rejects a call but the session itself is still valid.
                if self
                    .state
                    .with_untracked(|current| current.should_replace(&session, &wiki_id))
                {
                    if !session.authenticated
                        || self
                            .state
                            .with_untracked(|state| matches!(state, AuthState::Ready { .. }))
                    {
                        self.clear_diagnostics();
                    }
                    self.state.set(AuthState::Ready { session, wiki_id });
                }
            }
            Err(error) => {
                if self.confirmation_required.get_value()
                    || self
                        .state
                        .with_untracked(|state| matches!(state, AuthState::Loading))
                    || crate::platform::http::diagnostic_status(&error) == Some(401)
                {
                    self.invalidate();
                    self.state.set(AuthState::Unavailable);
                } else {
                    console::warn(
                        "[SP42] Could not refresh the session. Keeping the last known state.",
                    );
                }
            }
        }
    }
}

/// Root gate: SP42 requires a Wikimedia login (ADR-0014). Fetch the session on
/// mount; render the workspace when authenticated, otherwise the login screen.
#[component]
#[must_use]
#[expect(
    clippy::must_use_candidate,
    reason = "Leptos forwards must_use to the public App but strips it from the hidden __component_app body."
)]
pub fn App() -> impl IntoView {
    let gate = SessionGate::new();
    crate::start_diagnostics(gate.diagnostics);
    on_cleanup(move || gate.invalidate());
    let refresh = Callback::new(move |()| gate.refresh(Recheck::Background));
    let session_changed = Callback::new(move |()| gate.refresh(Recheck::SessionChanged));

    Effect::new(move |ran: Option<bool>| {
        if ran.is_none() {
            refresh.run(());
            // Re-check the session when the tab regains visibility. Sessions
            // expire after a server-side idle timeout; without this the workspace
            // keeps rendering on a dead session and the next API call 401s,
            // stranding the user in a stale UI until a manual reload. Codex
            // review #90.
            let visibility = register_visibility_recheck(refresh);
            // A persisted document retains its mounted owner, but its account
            // may have changed in another tab while the document was frozen.
            let restored = register_restore_recheck(session_changed);
            let unauthorized = crate::platform::http::set_unauthorized_handler(move || {
                gate.refresh(Recheck::Unauthorized);
            });
            let handlers = send_wrapper::SendWrapper::new((visibility, restored, unauthorized));
            on_cleanup(move || drop(handlers));
        }
        true
    });

    view! {
        {move || match gate.state.get() {
            AuthState::Loading => GateShell(GateShellProps::new(ui_children(|| {
                view! {
                    {Text(
                        TextProps::new(ui_children(|| {
                            view! { "Checking your Wikimedia session..." }.into_any()
                        }))
                        .with_tone(Tone::Muted)
                        .with_element(TextElement::Paragraph)
                    )}
                }
                .into_any()
            })))
            .into_any(),
            AuthState::Unavailable => GateShell(GateShellProps::new(ui_children(move || {
                ErrorState(
                    ErrorStateProps::new(
                        "Session unavailable",
                        "SP42 could not check your Wikimedia session.",
                    )
                    .with_actions(ui_children(move || {
                        Button(ButtonProps::new("Try again").on_click(move |_| {
                            session_changed.run(());
                        }))
                        .into_any()
                    })),
                )
                .into_any()
            })))
            .into_any(),
            AuthState::Ready { session, .. } if session.authenticated => {
                view! { <Workspace session=session refresh=session_changed /> }.into_any()
            }
            AuthState::Ready { session, .. } => {
                view! { <LoginGate session=session refresh=session_changed /> }.into_any()
            }
        }}
    }
}

fn register_restore_recheck(refresh: Callback<()>) -> Option<EventListener> {
    let window = crate::platform::globals::browser_window()?;
    EventListener::new(&window, "pageshow", move |event| {
        if crate::persisted(&event) {
            refresh.run(());
        }
    })
    .inspect_err(|_| {
        console::warn("[SP42] Could not enable session refresh on page restore.");
    })
    .ok()
}

/// Re-run `refresh` whenever the tab becomes visible again, so an idle-expired
/// session returns the user to the login gate instead of a stale workspace.
fn register_visibility_recheck(refresh: Callback<()>) -> Option<EventListener> {
    let document = crate::platform::globals::browser_document()?;
    EventListener::new(&document, "visibilitychange", move |_| {
        if crate::platform::globals::browser_document().is_some_and(|doc| !doc.hidden()) {
            refresh.run(());
        }
    })
    .inspect_err(|_| {
        console::warn("[SP42] Could not enable session refresh when returning to this tab.");
    })
    .ok()
}

fn failure_notice(message: ReadSignal<Option<&'static str>>) -> impl IntoView {
    move || {
        message.get().map(|text| {
            sp42_ui::StatusRegion(
                sp42_ui::StatusRegionProps::new(ui_children(move || view! { {text} }.into_any()))
                    .with_tone(Tone::Danger),
            )
        })
    }
}

/// The unauthenticated login screen (required before the workspace renders).
#[component]
fn LoginGate(session: AuthSession, refresh: Callback<()>) -> impl IntoView {
    // Local dev with nothing configured yet: show the first-run setup window so
    // a developer can paste credentials straight into .env.wikimedia.local
    // (ADR-0014) instead of editing files by hand.
    if is_local_deployment() && !session.oauth_client_ready && !session.local_token_available {
        return GateShell(GateShellProps::new(ui_children(|| {
            view! { <LocalSetupPanel /> }.into_any()
        })))
        .into_any();
    }

    let login_path = session.login_path.clone();
    let (login_error, set_login_error) = signal(None::<&'static str>);
    let start_login = move |_| {
        set_login_error.set(try_begin_login(&login_path, &current_login_next()).err());
    };

    let primary = if session.oauth_client_ready {
        Button(
            ButtonProps::new("Log in with your Wikimedia account")
                .with_tone(Tone::Success)
                .on_click(start_login),
        )
        .into_any()
    } else {
        Text(
            TextProps::new(ui_children(|| {
                view! {
                    "Ask the server administrator to configure the Wikimedia OAuth consumer key and secret, then restart the server."
                }
                .into_any()
            }))
            .with_tone(Tone::Danger)
            .with_size(sp42_ui::Size::Small)
            .with_element(TextElement::Paragraph),
        )
        .into_any()
    };

    // Local-dev convenience: install a session from .env.wikimedia.local. Only
    // offered in local mode with a token available — the bootstrap route is
    // hard-gated to local mode server-side, so showing it in vps/desktop would
    // be a dead button that posts to a rejected endpoint. Codex review #90.
    let dev_bootstrap = Action::new_local(move |(): &()| async move {
        set_login_error.set(None);
        match bootstrap_local_session().await {
            Ok(session) if session.authenticated => refresh.run(()),
            Ok(_) => set_login_error.set(Some(
                "The developer token did not start a session. Check the local token and try again.",
            )),
            Err(_) => set_login_error.set(Some(
                "Could not start the local session. Check the server and try again.",
            )),
        }
    });
    let bootstrap_pending = dev_bootstrap.pending();
    let secondary = if is_local_deployment() && session.local_token_available {
        Button(
            ButtonProps::new("Use local developer token")
                .with_surface(ButtonSurface::Ghost)
                .with_disabled(Signal::derive(move || bootstrap_pending.get()))
                .on_click(move |_| {
                    if !bootstrap_pending.get_untracked() {
                        dev_bootstrap.dispatch_local(());
                    }
                }),
        )
        .into_any()
    } else {
        ().into_any()
    };

    GateShell(GateShellProps::new(ui_children(move || {
        view! {
            {GateCard(GateCardProps::new(ui_children(move || view! {
                {WorkspaceBrand(WorkspaceBrandProps::new("SP42"))}
                {Heading(
                    HeadingProps::new(ui_children(|| view! { "Sign in to continue" }.into_any()))
                        .with_level(HeadingLevel::One)
                        .with_size(sp42_ui::Size::Large)
                )}
                {Text(
                    TextProps::new(ui_children(|| {
                        view! {
                            "SP42 patrols and edits Wikimedia projects using your own account. Log in with Wikimedia to use the workspace."
                        }
                        .into_any()
                    }))
                    .with_element(TextElement::Paragraph)
                )}
                {primary}
                {secondary}
                {failure_notice(login_error)}
            }.into_any())))}
        }
        .into_any()
    })))
    .into_any()
}

// A user may edit the field while a save is in flight.
fn clear_saved_credential(current: &mut String, submitted: &str) {
    if current == submitted {
        *current = String::new();
    }
}

/// First-run local setup: capture Wikimedia credentials and write them into
/// `.env.wikimedia.local` via the local-only endpoint (ADR-0014).
#[component]
fn LocalSetupPanel() -> impl IntoView {
    let (token, set_token) = signal(String::new());
    let (key, set_key) = signal(String::new());
    let (secret, set_secret) = signal(String::new());
    let result = RwSignal::new(LoadState::<String>::Idle);

    let save = Action::new_local(move |(): &()| async move {
        let submitted_token = token.get_untracked();
        let submitted_secret = secret.get_untracked();
        let outcome =
            save_local_credentials(&submitted_token, &key.get_untracked(), &submitted_secret).await;
        if outcome.is_ok() {
            set_token.update(|value| clear_saved_credential(value, &submitted_token));
            set_secret.update(|value| clear_saved_credential(value, &submitted_secret));
        }
        LoadState::resolve(result, outcome);
    });

    GateCard(GateCardProps::new(ui_children(move || {
        view! {
            {WorkspaceBrand(WorkspaceBrandProps::new("SP42"))}
            {Heading(
                HeadingProps::new(ui_children(|| view! { "Set up local access" }.into_any()))
                    .with_level(HeadingLevel::One)
                    .with_size(sp42_ui::Size::Large)
            )}
            {Text(
                TextProps::new(ui_children(|| {
                    view! {
                        "No Wikimedia credentials found. Paste a personal OAuth2 access token to start right away, or your OAuth consumer key + secret for the full login flow. "
                        {Link(
                            LinkProps::new(
                                "Where do I get these?",
                                "https://meta.wikimedia.org/wiki/Special:OAuthConsumerRegistration/propose/oauth2",
                            )
                            .external()
                        )}
                    }
                    .into_any()
                }))
                .with_element(TextElement::Paragraph)
            )}
            <form
                on:submit=move |ev| {
                    ev.prevent_default();
                    LoadState::dispatch(result, save);
                }
            >
                {Stack(StackProps::new(ui_children(move || view! {
                    {Field(FieldProps::new(
                        "Access token (quickest)",
                        ui_children(move || view! {
                            {TextInput(
                                TextInputProps::new("local-access-token")
                                    .with_type(TextInputType::Password)
                                    .with_autocomplete("off")
                                    .with_value(Signal::derive(move || token.get()))
                                    .with_width(Width::Full)
                                    .on_input(move |ev| set_token.set(event_target_value(&ev)))
                            )}
                        }.into_any()),
                    ))}
                    {Field(FieldProps::new(
                        "OAuth consumer key (optional)",
                        ui_children(move || view! {
                            {TextInput(
                                TextInputProps::new("local-oauth-key")
                                    .with_autocomplete("off")
                                    .with_value(Signal::derive(move || key.get()))
                                    .with_width(Width::Full)
                                    .on_input(move |ev| set_key.set(event_target_value(&ev)))
                            )}
                        }.into_any()),
                    ))}
                    {Field(FieldProps::new(
                        "OAuth consumer secret (optional)",
                        ui_children(move || view! {
                            {TextInput(
                                TextInputProps::new("local-oauth-secret")
                                    .with_type(TextInputType::Password)
                                    .with_autocomplete("off")
                                    .with_value(Signal::derive(move || secret.get()))
                                    .with_width(Width::Full)
                                    .on_input(move |ev| set_secret.set(event_target_value(&ev)))
                            )}
                        }.into_any()),
                    ))}
                    {Button(
                        ButtonProps::new("Save to .env.wikimedia.local")
                            .with_disabled(Signal::derive(move || result.with(LoadState::is_loading)))
                            .with_type(ButtonType::Submit)
                            .with_tone(Tone::Success)
                    )}
                }.into_any())).with_gap(Gap::Small))}
            </form>
            {move || match result.get() {
                LoadState::Ready(file) => Text(
                    TextProps::new(ui_children(move || {
                        view! {
                            "Saved to " {file}
                            ". Restart the dev server (Ctrl-C, then ./scripts/dev-local.sh) to apply."
                        }
                        .into_any()
                    }))
                    .with_tone(Tone::Muted)
                    .with_size(sp42_ui::Size::Small)
                    .with_element(TextElement::Paragraph),
                )
                .into_any(),
                LoadState::Failed(error) => Text(
                    TextProps::new(ui_children(move || view! { {error} }.into_any()))
                        .with_tone(Tone::Danger)
                        .with_size(sp42_ui::Size::Small)
                        .with_element(TextElement::Paragraph),
                )
                .into_any(),
                LoadState::Idle | LoadState::Loading => ().into_any(),
            }}
        }
        .into_any()
    })))
}

/// The authenticated workspace (the former `App` body) plus a session header.
#[component]
fn Workspace(session: AuthSession, refresh: Callback<()>) -> impl IntoView {
    use sp42_ui::theme::{ThemeToggle, restore_theme};
    let (active_view, set_active_view) = signal(initial_workspace_view());
    let theme = restore_theme();

    let show_patrol = move |_| {
        set_workspace_hash(WorkspaceView::Patrol);
        set_active_view.set(WorkspaceView::Patrol);
    };
    let show_article = move |_| {
        set_workspace_hash(WorkspaceView::Article);
        set_active_view.set(WorkspaceView::Article);
    };
    let show_citation = move |_| {
        set_workspace_hash(WorkspaceView::Citation);
        set_active_view.set(WorkspaceView::Citation);
    };
    let username = session
        .username
        .clone()
        .unwrap_or_else(|| "Wikimedia user".to_string());
    let (logout_error, set_logout_error) = signal(None::<&'static str>);
    let do_logout = Action::new_local(move |(): &()| async move {
        set_logout_error.set(None);
        match logout().await {
            Ok(()) => refresh.run(()),
            Err(_) => set_logout_error.set(Some(
                "Could not confirm logout. Check your connection and try again.",
            )),
        }
    });

    let logout_pending = do_logout.pending();
    // Wiki picker: point the workspace at any Wikimedia project the server can
    // resolve (ADR-0014). Submitting sets the ?wiki= override and reloads. The
    // datalist is the full embedded site list, fetched once, so the input is a
    // type-to-filter dropdown over every Wikimedia project.
    let (wiki_input, set_wiki_input) = signal(selected_wiki_id());
    let (wiki_options, set_wiki_options) = signal(Vec::<String>::new());
    let (wiki_error, set_wiki_error) = signal(None::<&'static str>);
    Effect::new(move |ran: Option<bool>| {
        if ran.is_none() {
            leptos::task::spawn_local_scoped_with_cancellation(async move {
                match fetch_known_wikis().await {
                    Ok(wikis) => set_wiki_options.set(wikis),
                    Err(_) => set_wiki_error.set(Some(
                        "Wiki suggestions unavailable. Enter a wiki ID manually.",
                    )),
                }
            });
        }
        true
    });

    WorkspaceShell(WorkspaceShellProps::new(ui_children(move || {
        view! {
            {WorkspaceNav(WorkspaceNavProps::new(
                "SP42 workspace",
                ui_children(move || view! {
                    {WorkspaceBrand(WorkspaceBrandProps::new("SP42"))}
                    {WorkspaceTabs(
                        WorkspaceTabsProps::new(
                            "Workspace views",
                            ui_children(move || view! {
                                {WorkspaceTab(
                                    WorkspaceTabProps::new("Patrol")
                                        .with_selected(Signal::derive(move || {
                                            active_view.get() == WorkspaceView::Patrol
                                        }))
                                        .on_click(show_patrol)
                                )}
                                {WorkspaceTab(
                                    WorkspaceTabProps::new("Article")
                                        .with_selected(Signal::derive(move || {
                                            active_view.get() == WorkspaceView::Article
                                        }))
                                        .on_click(show_article)
                                )}
                                {WorkspaceTab(
                                    WorkspaceTabProps::new("Citations")
                                        .with_selected(Signal::derive(move || {
                                            active_view.get() == WorkspaceView::Citation
                                        }))
                                        .on_click(show_citation)
                                )}
                            }.into_any()),
                        )
                    )}
                    {WorkspaceInlineForm(
                        WorkspaceInlineFormProps::new(ui_children(move || view! {
                            {Field(FieldProps::new(
                                "Wiki",
                                ui_children(move || view! {
                                    {TextInput(
                                        TextInputProps::new("wiki-picker")
                                            .with_value(Signal::derive(move || wiki_input.get()))
                                            .with_list("sp42-wiki-suggestions")
                                            .with_aria_label("Wikimedia project (dbname, e.g. enwiki, commonswiki)")
                                            .with_width(Width::Medium)
                                            .with_density(Density::Compact)
                                            .on_input(move |ev| {
                                                set_wiki_input.set(event_target_value(&ev));
                                            })
                                    )}
                                }.into_any()),
                            ))}
                            <datalist id="sp42-wiki-suggestions">
                                {move || {
                                    wiki_options
                                        .get()
                                        .into_iter()
                                        .map(|id| view! { <option value=id></option> })
                                        .collect_view()
                                }}
                            </datalist>
                            {Button(
                                ButtonProps::new("Switch")
                                    .with_type(ButtonType::Submit)
                                    .with_surface(ButtonSurface::Ghost)
                                    .with_density(Density::Compact)
                            )}
                        }.into_any()))
                        .on_submit(move |ev| {
                            ev.prevent_default();
                            set_wiki_error.set(try_request_wiki_switch(&wiki_input.get_untracked()).err());
                        })
                    )}
                    {failure_notice(wiki_error)}
                    {WorkspaceSession(WorkspaceSessionProps::new(ui_children(move || view! {
                        <span>{username.clone()}</span>
                        {Button(
                            ButtonProps::new("Log out")
                                .with_surface(ButtonSurface::Ghost)
                                .with_density(Density::Compact)
                                .with_disabled(Signal::derive(move || logout_pending.get()))
                                .on_click(move |_| {
                                    if !logout_pending.get_untracked() {
                                        do_logout.dispatch_local(());
                                    }
                                })
                        )}
                        {failure_notice(logout_error)}
                    }.into_any())))}
                    {ThemeToggle(theme)}
                }.into_any()),
            ))}
            {WorkspaceBody(WorkspaceBodyProps::new(ui_children(move || view! {
                {move || match active_view.get() {
                    WorkspaceView::Patrol => view! {
                        <crate::pages::patrol::PatrolSurface />
                    }
                    .into_any(),
                    WorkspaceView::Article => view! {
                        <crate::pages::article::ArticleSurface />
                    }
                    .into_any(),
                    WorkspaceView::Citation => view! {
                        <crate::pages::citation::CitationSurface />
                    }
                    .into_any(),
                }}
            }.into_any())))}
        }
        .into_any()
    })))
}

/// Fetch the full list of resolvable Wikimedia `wiki_id`s for the picker
/// dropdown (`GET /wikis`, the embedded `SiteMatrix` snapshot).
async fn fetch_known_wikis() -> Result<Vec<String>, String> {
    let url = crate::platform::config::api_url(sp42_core::routes::WIKIS_PATH);
    let bytes = crate::platform::http::get_bytes(&url, "fetch wiki list").await?;
    parse_known_wikis(&bytes).map_err(|_| "Invalid wiki list".to_string())
}

fn parse_known_wikis(bytes: &[u8]) -> Result<Vec<String>, serde_json::Error> {
    #[derive(serde::Deserialize)]
    struct WikiList {
        wiki_ids: Vec<String>,
    }
    serde_json::from_slice::<WikiList>(bytes).map(|response| response.wiki_ids)
}

fn current_login_next() -> String {
    // Preserve the full location (path + ?wiki=… + #view=…) so OAuth login
    // returns to the requested project/view, not the default. Codex review #90.
    crate::platform::globals::browser_window()
        .and_then(|window| {
            let location = window.location();
            let path = location.pathname().ok()?;
            let search = location.search().unwrap_or_default();
            let hash = location.hash().unwrap_or_default();
            let relative = format!("{path}{search}{hash}");
            // In split frontend/API deployments the callback redirect runs on the
            // API origin, so a relative target would strand the user on the
            // backend. Return an absolute frontend-origin URL (the server
            // validates it against its allowed origins). Same-origin deployments
            // keep the relative path. Codex review #90.
            if is_split_origin_deployment() {
                let origin = location.origin().ok()?;
                Some(format!("{origin}{relative}"))
            } else {
                Some(relative)
            }
        })
        .unwrap_or_else(|| "/".to_string())
}

fn initial_workspace_view() -> WorkspaceView {
    let Some(window) = web_sys::window() else {
        return WorkspaceView::Patrol;
    };
    let Ok(hash) = window.location().hash() else {
        return WorkspaceView::Patrol;
    };
    if hash.contains("view=article") {
        WorkspaceView::Article
    } else if hash.contains("view=citation") {
        WorkspaceView::Citation
    } else {
        WorkspaceView::Patrol
    }
}

fn set_workspace_hash(view: WorkspaceView) {
    if let Some(window) = web_sys::window() {
        let hash = match view {
            WorkspaceView::Patrol => "view=patrol",
            WorkspaceView::Article => "view=article",
            WorkspaceView::Citation => "view=citation",
        };
        if window.location().set_hash(hash).is_err() {
            console::warn("[SP42] View changed, but the address bar could not be updated.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AuthSession, AuthState, Recheck, SessionGate, clear_saved_credential};
    use crate::platform::http::{csrf_token_header_value, remember_csrf_token};
    use leptos::prelude::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn stable_session_probes_keep_the_workspace_but_identity_or_scope_changes_reset_it() {
        let mut next = super::AuthSession {
            authenticated: true,
            username: Some("Alice".to_string()),
            scopes: vec!["read".into(), "edit".into()],
            ..Default::default()
        };
        let current = super::AuthState::Ready {
            session: next.clone(),
            wiki_id: "enwiki".into(),
        };
        next.scopes.reverse();
        assert!(!current.should_replace(&next, "enwiki"));
        assert!(current.should_replace(&next, "frwiki"));
        next.csrf_token = Some("rotated".into());
        assert!(current.should_replace(&next, "enwiki"));
        next.csrf_token = None;
        next.username = Some("Bob".to_string());
        assert!(current.should_replace(&next, "enwiki"));
        next.username = Some("Alice".to_string());
        next.scopes.pop();
        assert!(current.should_replace(&next, "enwiki"));
        next.authenticated = false;
        assert!(current.should_replace(&next, "enwiki"));
        let anonymous = super::AuthState::Ready {
            session: next.clone(),
            wiki_id: "enwiki".into(),
        };
        assert!(anonymous.should_replace(&next, "enwiki"));
    }

    fn authenticated_gate() -> SessionGate {
        let gate = SessionGate::new();
        gate.finish(
            Ok(AuthSession {
                authenticated: true,
                username: Some("Alice".into()),
                csrf_token: Some("old".into()),
                ..Default::default()
            }),
            "enwiki".into(),
        );
        remember_csrf_token(Some("old"));
        gate
    }

    #[wasm_bindgen_test]
    fn visibility_failures_preserve_a_session_only_without_an_outstanding_denial() {
        let owner = Owner::new();
        let gate = owner.with(authenticated_gate);
        let diagnostics = gate.diagnostics.begin();
        gate.begin(Recheck::Background);
        gate.finish(Err("offline".into()), "enwiki".into());
        assert!(matches!(
            gate.state.get_untracked(),
            AuthState::Ready { .. }
        ));
        assert!(diagnostics.is_current());
        assert_eq!(csrf_token_header_value().as_deref(), Some("old"));

        let required = gate.begin(Recheck::Unauthorized);
        assert!(csrf_token_header_value().is_none());
        assert!(!diagnostics.is_current());
        gate.begin(Recheck::Background);
        assert!(!required.is_current());
        gate.finish(Err("offline".into()), "enwiki".into());
        assert!(matches!(gate.state.get_untracked(), AuthState::Unavailable));
    }

    #[wasm_bindgen_test]
    fn direct_session_denial_closes_a_live_workspace_without_another_probe() {
        let owner = Owner::new();
        let gate = owner.with(authenticated_gate);
        let probe = gate.begin(Recheck::Background);
        gate.finish(Err("fetch auth session: HTTP 401".into()), "enwiki".into());
        assert!(probe.is_current());
        assert!(csrf_token_header_value().is_none());
        assert!(matches!(gate.state.get_untracked(), AuthState::Unavailable));
    }

    #[wasm_bindgen_test]
    async fn logout_or_restore_cancels_pending_probes_and_closes_the_old_workspace() {
        let owner = Owner::new();
        let gate = owner.with(authenticated_gate);
        let old = gate.begin(Recheck::Background);
        let (sender, receiver) = futures::channel::oneshot::channel::<AuthSession>();
        let pending = old.run(receiver);
        futures::pin_mut!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        let next = gate.begin(Recheck::SessionChanged);
        assert!(next.is_current());
        assert!(matches!(gate.state.get_untracked(), AuthState::Loading));
        assert!(csrf_token_header_value().is_none());
        sender
            .send(AuthSession {
                authenticated: true,
                ..Default::default()
            })
            .unwrap();
        assert!(pending.await.is_none());
        gate.finish(Err("offline".into()), "enwiki".into());
        assert!(matches!(gate.state.get_untracked(), AuthState::Unavailable));
    }

    #[wasm_bindgen_test]
    fn wiki_picker_rejects_partially_invalid_lists() {
        assert_eq!(
            super::parse_known_wikis(br#"{"wiki_ids":["frwiki","enwiki"]}"#).unwrap(),
            ["frwiki", "enwiki"]
        );
        assert!(super::parse_known_wikis(br#"{"wiki_ids":["frwiki",42]}"#).is_err());
        assert!(super::parse_known_wikis(b"{}").is_err());
    }

    #[wasm_bindgen_test]
    fn clear_only_the_credential_that_was_saved() {
        let mut current = "submitted".to_string();
        clear_saved_credential(&mut current, "previous");
        assert_eq!(current, "submitted");
        clear_saved_credential(&mut current, "submitted");
        assert!(current.is_empty());
    }
}
