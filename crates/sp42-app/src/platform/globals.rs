#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsValue;

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_window() -> Option<web_sys::Window> {
    web_sys::window()
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_document() -> Option<web_sys::Document> {
    browser_window()?.document()
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_navigator() -> Option<web_sys::Navigator> {
    browser_window().map(|window| window.navigator())
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_service_worker_container() -> Option<web_sys::ServiceWorkerContainer> {
    browser_navigator().map(|navigator| navigator.service_worker())
}

/// Read the query string of the current browser location.
///
/// # Errors
///
/// Returns an error if the window is unavailable or the browser denies access.
#[cfg(target_arch = "wasm32")]
pub fn browser_location_search() -> Result<Option<String>, String> {
    let Some(window) = browser_window() else {
        return Err("browser window is unavailable".to_string());
    };
    window.location().search().map(Some).map_err(|error| {
        error
            .as_string()
            .unwrap_or_else(|| "unable to read browser location search".to_string())
    })
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_is_secure_context() -> bool {
    browser_window().is_some_and(|window| window.is_secure_context())
}

/// Expose a diagnostic section on the browser window.
///
/// # Errors
///
/// Returns an error if the window is unavailable or the property cannot be set.
#[cfg(target_arch = "wasm32")]
pub fn publish_window_status_lines(key: &str, lines: &[String]) -> Result<(), String> {
    let Some(window) = browser_window() else {
        return Err("browser window is unavailable".to_string());
    };

    let payload = js_sys::Array::new();
    for line in lines {
        payload.push(&JsValue::from_str(line));
    }

    let published = js_sys::Reflect::set(window.as_ref(), &JsValue::from_str(key), &payload.into())
        .map_err(|_| "failed to publish browser status".to_string())?;
    if !published {
        return Err("browser rejected status publication".to_string());
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn browser_manifest_href() -> Option<String> {
    browser_document()
        .and_then(|document| {
            document
                .query_selector("link[rel='manifest']")
                .ok()
                .flatten()
        })
        .and_then(|element| element.get_attribute("href"))
}

/// Keep the event target and callback together until the listener is removed.
pub(crate) struct EventListener {
    target: web_sys::EventTarget,
    kind: &'static str,
    callback: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
}

impl EventListener {
    pub(crate) fn new(
        target: &web_sys::EventTarget,
        kind: &'static str,
        callback: impl FnMut(web_sys::Event) + 'static,
    ) -> Result<Self, JsValue> {
        use wasm_bindgen::{JsCast, closure::Closure};

        let callback = Closure::wrap(Box::new(callback) as Box<dyn FnMut(web_sys::Event)>);
        target.add_event_listener_with_callback(kind, callback.as_ref().unchecked_ref())?;
        Ok(Self {
            target: target.clone(),
            kind,
            callback,
        })
    }
}

impl Drop for EventListener {
    fn drop(&mut self) {
        use wasm_bindgen::JsCast;

        if self
            .target
            .remove_event_listener_with_callback(self.kind, self.callback.as_ref().unchecked_ref())
            .is_err()
        {
            super::console::warn("[SP42] Could not remove browser event listener.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EventListener;
    use std::{cell::Cell, rc::Rc};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn exact_listener_is_removed_and_failed_registration_releases_captures() {
        let target = web_sys::EventTarget::new().unwrap();
        let event = web_sys::Event::new("visibilitychange").unwrap();
        let calls = Rc::new(Cell::new(0));
        let listen = || {
            let count = calls.clone();
            EventListener::new(&target, "visibilitychange", move |_| {
                count.set(count.get() + 1);
            })
        };
        let first = listen().unwrap();
        let second = listen().unwrap();
        drop(first);
        target.dispatch_event(&event).unwrap();
        assert_eq!(calls.get(), 1);
        drop(second);
        target.dispatch_event(&event).unwrap();
        assert_eq!(calls.get(), 1);

        js_sys::Reflect::set(
            &target,
            &"addEventListener".into(),
            &wasm_bindgen::JsValue::NULL,
        )
        .unwrap();
        assert!(listen().is_err());
        assert_eq!(Rc::strong_count(&calls), 1);
    }
}
