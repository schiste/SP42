pub mod inspector;

// The browser shell's tests are declared with `wasm_bindgen_test` and executed
// by wasm-bindgen-test-runner under `wasm-pack test` (ADR-0012, ADR-0034).
// Previously they used `#[test]` inside `#[cfg(target_arch = "wasm32")]` modules,
// which no runner could execute: host `cargo test` cannot compile them, and the
// wasm runner only collects `wasm_bindgen_test` functions. CI merely
// type-checked them, so 88 tests were reported as covered while never running.
//
// The Node runner exercises presentation logic and browser adapter lifetimes
// using EventTarget and local transport fixtures. It needs no DOM or browser
// download (ADR-0034).

#[cfg(target_arch = "wasm32")]
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod components;
#[cfg(target_arch = "wasm32")]
pub mod pages;
#[cfg(target_arch = "wasm32")]
pub mod platform;

#[cfg(target_arch = "wasm32")]
thread_local! {
    static UNMOUNT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(target_arch = "wasm32")]
pub fn run_app() {
    use leptos::prelude::*;

    mount_once(|| {
        install_panic_hook();
        leptos::mount::mount_to(root_or_body(), || {
            use crate::platform::globals::EventListener;
            if let Some(window) = crate::platform::globals::browser_window() {
                if let Ok(listener) =
                    EventListener::new(&window, "pagehide", |event| on_page_hide(&event))
                {
                    let listener = send_wrapper::SendWrapper::new(listener);
                    on_cleanup(move || drop(listener));
                } else {
                    platform::console::warn("[SP42] Could not register page cleanup.");
                }
            }
            on_cleanup(platform::pwa::clear_listeners);
            view! { <app::App /> }
        })
    });
}

// The binary main and the Wasm start export can both reach this page.
#[cfg(target_arch = "wasm32")]
fn mount_once<M: 'static>(mount: impl FnOnce() -> M) {
    UNMOUNT.with_borrow_mut(|current| {
        if current.is_none() {
            let handle = mount();
            *current = Some(Box::new(move || drop(handle)));
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn on_page_hide(event: &web_sys::Event) {
    // A back/forward-cache restore resumes the same document without restarting Wasm.
    if persisted(event) {
        return;
    }
    if let Some(unmount) = UNMOUNT.take() {
        unmount();
    }
}

#[cfg(target_arch = "wasm32")]
fn persisted(event: &web_sys::Event) -> bool {
    js_sys::Reflect::get(event, &"persisted".into()).is_ok_and(|value| value.is_truthy())
}

#[cfg(target_arch = "wasm32")]
fn start_diagnostics(reads: pages::concurrency::ReadSlot) {
    use crate::platform::bootstrap;

    // As with session reads, disposing the root cancels even a not-yet-polled
    // request. The task holds a ticket, not a strong reference to its owner.
    let ticket = reads.begin();
    wasm_bindgen_futures::spawn_local(async move {
        let Some(snapshot) = ticket
            .run(bootstrap::collect_browser_bootstrap_snapshot())
            .await
        else {
            return;
        };
        for (key, lines) in bootstrap::bootstrap_status_sections(&snapshot) {
            publish_status(key, &lines);
        }
    });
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
fn root_or_body() -> web_sys::HtmlElement {
    let document = crate::platform::globals::browser_document();
    let root = document
        .as_ref()
        .and_then(|doc| doc.get_element_by_id("sp42-app-root"))
        .and_then(|element| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(element).ok());

    if let Some(root) = root {
        return root;
    }

    let body = document
        .and_then(|doc| doc.body())
        .expect("browser document body should exist for SP42 mount");
    body.set_inner_html("");
    body
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use leptos::prelude::*;
    use std::{cell::Cell, rc::Rc};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn both_entry_paths_share_one_owner_until_final_page_hide() {
        let mounts = Cell::new(0);
        let cleanups = Rc::new(Cell::new(0));
        let launch = || {
            super::mount_once(|| {
                mounts.set(mounts.get() + 1);
                let owner = Owner::new();
                let count = send_wrapper::SendWrapper::new(cleanups.clone());
                owner.with(|| on_cleanup(move || count.set(count.get() + 1)));
                owner
            });
        };
        launch();
        launch();
        assert_eq!(mounts.get(), 1);
        let hide = |persisted: bool| {
            let event = web_sys::Event::new("pagehide").expect("pagehide event");
            js_sys::Reflect::set(&event, &"persisted".into(), &persisted.into())
                .expect("persisted flag");
            super::on_page_hide(&event);
        };
        hide(true);
        assert_eq!(cleanups.get(), 0);
        hide(false);
        hide(false);
        assert_eq!(cleanups.get(), 1);
        launch();
        assert_eq!(mounts.get(), 2);
        hide(false);
        assert_eq!(cleanups.get(), 2);
    }
}
