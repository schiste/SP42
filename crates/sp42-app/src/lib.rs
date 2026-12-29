pub mod inspector;

// The browser shell's tests are declared with `wasm_bindgen_test` and executed
// by wasm-bindgen-test-runner under `wasm-pack test` (ADR-0012, ADR-0034).
// Previously they used `#[test]` inside `#[cfg(target_arch = "wasm32")]` modules,
// which no runner could execute: host `cargo test` cannot compile them, and the
// wasm runner only collects `wasm_bindgen_test` functions. CI merely
// type-checked them, so 88 tests were reported as covered while never running.
//
// No `run_in_browser` is declared: these tests exercise pure presentation logic
// (diff shaping, label formatting, highlight extraction, config joining) and do
// not touch the DOM, so the Node runner executes them deterministically and
// without a browser download — see ADR-0034 for why that matters for CI
// reliability. Node is wasm-bindgen-test's default when no rule is set.

#[cfg(target_arch = "wasm32")]
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod components;
#[cfg(target_arch = "wasm32")]
pub mod pages;
#[cfg(target_arch = "wasm32")]
pub mod platform;

#[cfg(target_arch = "wasm32")]
pub fn run_app() {
    use leptos::prelude::*;
    use wasm_bindgen_futures::spawn_local;

    use crate::platform::bootstrap;

    install_panic_hook();

    spawn_local(async move {
        let snapshot = bootstrap::collect_browser_bootstrap_snapshot().await;
        for (key, lines) in bootstrap::bootstrap_status_sections(&snapshot) {
            publish_status(key, &lines);
        }
    });

    mount_root_or_body(|| view! { <app::App /> });
}

#[cfg(target_arch = "wasm32")]
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info| {
        let location = panic_info.location().map_or_else(
            || "unknown location".to_string(),
            |site| format!("{}:{}", site.file(), site.line()),
        );
        web_sys::console::error_1(&format!("[SP42] browser panic at {location}").into());
    }));
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn wasm_start() {
    run_app();
}

#[cfg(target_arch = "wasm32")]
fn publish_status(key: &str, lines: &[String]) {
    if crate::platform::globals::publish_window_status_lines(key, lines).is_err() {
        crate::platform::console::warn("[SP42] Could not publish browser diagnostics.");
    }
}

#[cfg(target_arch = "wasm32")]
fn mount_root_or_body<F, N>(f: F)
where
    F: FnOnce() -> N + 'static,
    N: leptos::prelude::IntoView,
{
    let document = crate::platform::globals::browser_document();
    let root = document
        .as_ref()
        .and_then(|doc| doc.get_element_by_id("sp42-app-root"))
        .and_then(|element| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(element).ok());

    if let Some(root) = root {
        leptos::mount::mount_to(root, f).forget();
        return;
    }

    let body = document
        .and_then(|doc| doc.body())
        .expect("browser document body should exist for SP42 mount");
    body.set_inner_html("");
    leptos::mount::mount_to(body, f).forget();
}
