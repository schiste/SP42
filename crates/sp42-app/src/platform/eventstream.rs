//! Browser-side `EventStreams` SSE client.
//!
//! Connects directly to stream.wikimedia.org from the browser and
//! delivers filtered recent-change events for a target wiki.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// Parsed recent-change event from Wikimedia `EventStreams`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "The public event exposes independent bot, minor, new-page and patrol flags."
)]
#[derive(Debug, Clone)]
pub struct StreamEvent {
    pub wiki: String,
    pub title: String,
    pub namespace: i32,
    pub rev_id: u64,
    pub old_rev_id: Option<u64>,
    pub user: String,
    pub bot: bool,
    pub minor: bool,
    pub new_page: bool,
    pub patrolled: bool,
    pub timestamp_ms: i64,
    pub comment: Option<String>,
    pub length_old: i64,
    pub length_new: i64,
}

impl StreamEvent {
    #[must_use]
    pub fn byte_delta(&self) -> i32 {
        // The parser checks this range. Preserve saturation for directly
        // constructed events, as in the server's StreamIngestor.
        let delta = self.length_new.saturating_sub(self.length_old);
        i32::try_from(delta).unwrap_or(if delta.is_negative() {
            i32::MIN
        } else {
            i32::MAX
        })
    }
}

#[derive(serde::Deserialize)]
struct ChangePayload {
    #[serde(rename = "type")]
    kind: ChangeKind,
    wiki: String,
    title: String,
    namespace: i32,
    revision: Revision,
    user: String,
    timestamp: i64,
    #[serde(default)]
    bot: bool,
    #[serde(default)]
    minor: bool,
    #[serde(default)]
    patrolled: bool,
    comment: Option<String>,
    length: Option<Lengths>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ChangeKind {
    Edit,
    New,
}

#[derive(serde::Deserialize)]
struct Revision {
    new: std::num::NonZeroU64,
    old: Option<u64>,
}

#[derive(serde::Deserialize, Default)]
struct Lengths {
    new: u64,
    old: Option<u64>,
}

/// Parse a JSON event from the `EventStreams` SSE `data:` line.
#[must_use]
pub fn parse_stream_event(json: &str) -> Option<StreamEvent> {
    let payload: ChangePayload = serde_json::from_str(json).ok()?;
    if payload.wiki.trim().is_empty() || payload.title.trim().is_empty() {
        return None;
    }
    // The length object can be absent, and a new page has no previous length.
    let length = payload.length.unwrap_or_default();
    let length_old = i64::try_from(length.old.unwrap_or(0)).ok()?;
    let length_new = i64::try_from(length.new).ok()?;
    i32::try_from(length_new.checked_sub(length_old)?).ok()?;

    Some(StreamEvent {
        wiki: payload.wiki,
        title: payload.title,
        namespace: payload.namespace,
        rev_id: payload.revision.new.get(),
        old_rev_id: payload.revision.old,
        user: payload.user,
        bot: payload.bot,
        minor: payload.minor,
        new_page: matches!(payload.kind, ChangeKind::New),
        patrolled: payload.patrolled,
        timestamp_ms: payload.timestamp.checked_mul(1_000)?,
        comment: payload.comment.filter(|value| !value.is_empty()),
        length_old,
        length_new,
    })
}

/// Own the browser connection and its callbacks until the handle is dropped.
#[cfg(target_arch = "wasm32")]
pub struct EventStreamHandle {
    source: web_sys::EventSource,
    _message_callback: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::MessageEvent)>,
    _error_callback: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for EventStreamHandle {
    fn drop(&mut self) {
        self.source.set_onmessage(None);
        self.source.set_onerror(None);
        self.source.close();
    }
}

/// Subscribe to Wikimedia `EventStreams` and pass edits on the target wiki to `on_event`.
///
/// # Errors
///
/// Returns an error if the browser cannot create the `EventSource` connection.
#[cfg(target_arch = "wasm32")]
pub fn start_eventstream(
    wiki_id: &str,
    on_event: impl Fn(StreamEvent) + 'static,
) -> Result<EventStreamHandle, String> {
    use wasm_bindgen::closure::Closure;
    use web_sys::EventSource;
    use web_sys::console;

    let url = "https://stream.wikimedia.org/v2/stream/recentchange";
    let source = EventSource::new(url).map_err(|error| super::js_error_message(&error))?;
    let wiki = wiki_id.to_string();

    let callback = Closure::wrap(Box::new(move |event: web_sys::MessageEvent| {
        let data = event.data().as_string().unwrap_or_default();
        if let Some(parsed) = parse_stream_event(&data)
            && parsed.wiki == wiki
        {
            on_event(parsed);
        }
    }) as Box<dyn FnMut(web_sys::MessageEvent)>);

    let error_callback = Closure::wrap(Box::new(move |_event: web_sys::Event| {
        console::warn_1(
            &"[SP42] Wikimedia EventStreams connection interrupted; browser EventSource will retry."
                .into(),
        );
    }) as Box<dyn FnMut(web_sys::Event)>);

    source.set_onmessage(Some(callback.as_ref().unchecked_ref()));
    source.set_onerror(Some(error_callback.as_ref().unchecked_ref()));

    Ok(EventStreamHandle {
        source,
        _message_callback: callback,
        _error_callback: error_callback,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_stream_event;
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn parses_edit_event() {
        let json = r#"{
            "type": "edit",
            "wiki": "frwiki",
            "title": "Test",
            "namespace": 0,
            "revision": {"new": 123, "old": 122},
            "user": "Alice",
            "bot": false,
            "minor": false,
            "patrolled": false,
            "timestamp": 1700000000,
            "comment": "test edit",
            "length": {"old": 100, "new": 110}
        }"#;

        let ev = parse_stream_event(json).expect("should parse");
        assert_eq!(ev.wiki, "frwiki");
        assert_eq!(ev.rev_id, 123);
        assert_eq!(ev.byte_delta(), 10);
    }

    #[wasm_bindgen_test]
    fn new_page_can_omit_previous_revision_and_length() {
        let event = parse_stream_event(
            r#"{
            "type":"new","wiki":"frwiki","title":"A","namespace":0,
            "revision":{"new":23},"length":{"new":19},"user":"B","timestamp":123
        }"#,
        )
        .unwrap();
        assert_eq!(event.old_rev_id, None);
        assert!(event.new_page);
        assert_eq!(event.byte_delta(), 19);
        assert_eq!(event.timestamp_ms, 123_000);
    }

    #[wasm_bindgen_test]
    fn malformed_or_overflowing_events_are_not_queued() {
        let valid = serde_json::json!({
            "type":"edit","wiki":"frwiki","title":"A","namespace":0,
            "revision":{"new":23,"old":22},"user":"B","timestamp":123
        });
        assert!(parse_stream_event(&valid.to_string()).is_some());
        for (field, invalid) in [
            ("namespace", serde_json::json!(2_147_483_648_i64)),
            ("timestamp", serde_json::json!(i64::MAX)),
            ("timestamp", serde_json::Value::Null),
            ("patrolled", serde_json::json!("false")),
            ("revision", serde_json::json!({"new": 23, "old": "bad"})),
            ("revision", serde_json::json!({"new": 0})),
            ("wiki", serde_json::json!(" ")),
            ("title", serde_json::json!("")),
            ("length", serde_json::json!({"new": 2_147_483_648_i64})),
            ("length", serde_json::json!({"new": 10, "old": -1})),
        ] {
            let mut payload = valid.clone();
            payload[field] = invalid;
            assert!(
                parse_stream_event(&payload.to_string()).is_none(),
                "{field}"
            );
        }
    }

    #[wasm_bindgen_test]
    fn ignores_log_events() {
        let json = r#"{"type": "log", "wiki": "frwiki"}"#;
        assert!(parse_stream_event(json).is_none());
    }
}
