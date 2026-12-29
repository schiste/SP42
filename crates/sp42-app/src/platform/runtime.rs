use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine as _;
use futures::channel::oneshot;
use futures::future::{Either, select};
use send_wrapper::SendWrapper;
use sp42_types::{
    Clock, EventSource, EventSourceError, HttpClient, HttpClientError, HttpMethod, HttpRequest,
    HttpResponse, Rng, ServerSentEvent, Storage, StorageError, WebSocket, WebSocketError,
    WebSocketFrame,
};
use url::Url;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

use super::{globals, js_error_message};

#[derive(Debug, Default, Clone)]
pub struct BrowserHttpClient;

#[async_trait]
impl HttpClient for BrowserHttpClient {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpClientError> {
        let (mut sender, receiver) = oneshot::channel();

        // The trait future is Send, while fetch and its signal live on the JS thread.
        wasm_bindgen_futures::spawn_local(async move {
            let result = if matches!(request.method, HttpMethod::Get) {
                if sender.is_canceled() {
                    return;
                }
                let Ok(controller) = web_sys::AbortController::new() else {
                    let _ = sender.send(Err(HttpClientError::Transport {
                        message: "cannot create abort controller".to_string(),
                    }));
                    return;
                };
                let fetch = fetch_response(request, Some(controller.signal()));
                futures::pin_mut!(fetch);
                match select(sender.cancellation(), fetch).await {
                    Either::Left(_) => {
                        controller.abort();
                        return;
                    }
                    Either::Right((result, _)) => result,
                }
            } else {
                // A submitted write can still succeed after its caller leaves.
                fetch_response(request, None).await
            };
            let _ = sender.send(result);
        });

        receiver.await.map_err(|_| HttpClientError::Transport {
            message: "browser request task was cancelled".to_string(),
        })?
    }
}

async fn fetch_response(
    request: HttpRequest,
    signal: Option<web_sys::AbortSignal>,
) -> Result<HttpResponse, HttpClientError> {
    use gloo_net::http::Request;
    let url = request.url.as_ref();
    let mut builder = match request.method {
        HttpMethod::Get => Request::get(url),
        HttpMethod::Post => Request::post(url),
        HttpMethod::Put => Request::put(url),
        HttpMethod::Patch => Request::patch(url),
        HttpMethod::Delete => Request::delete(url),
    }
    .abort_signal(signal.as_ref());

    for (key, value) in &request.headers {
        builder = builder.header(key, value);
    }
    let transport = |error: gloo_net::Error| HttpClientError::Transport {
        message: error.to_string(),
    };
    let response = if request.body.is_empty() {
        builder.send().await
    } else {
        builder.body(request.body).map_err(transport)?.send().await
    }
    .map_err(transport)?;

    let status = response.status();
    let body = super::http::response_body(&response)
        .await
        .map_err(|error| HttpClientError::InvalidResponse {
            message: error.to_string(),
        })?;
    Ok(HttpResponse {
        status,
        headers: BTreeMap::new(),
        body,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BrowserClock;

impl Clock for BrowserClock {
    fn now_ms(&self) -> i64 {
        format!("{:.0}", js_sys::Date::now())
            .parse::<i64>()
            .unwrap_or(i64::MAX)
    }
}

#[derive(Debug, Clone, Default)]
pub struct BrowserRng {
    fallback_counter: u64,
}

impl Rng for BrowserRng {
    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0_u8; 8];

        let crypto_result = globals::browser_window()
            .and_then(|window| window.crypto().ok())
            .and_then(|crypto| crypto.get_random_values_with_u8_array(&mut bytes).ok());

        if crypto_result.is_some() {
            return u64::from_le_bytes(bytes);
        }

        self.fallback_counter = self.fallback_counter.saturating_add(1);
        let now = Clock::now_ms(&BrowserClock);
        let now_bits = u64::from_le_bytes(now.to_le_bytes());
        now_bits ^ self.fallback_counter
    }
}

// A colon cannot occur in the legacy base64 encoding. Unknown versions
// behave as a miss, so an older browser never interprets newer data.
const BYTES_PREFIX: &str = "sp42:v1:";

fn encode_stored_bytes(bytes: &[u8]) -> String {
    let mut value = BYTES_PREFIX.to_owned();
    base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut value);
    value
}

fn decode_stored_bytes(value: &str) -> Result<Option<Vec<u8>>, StorageError> {
    let payload = match value.strip_prefix(BYTES_PREFIX) {
        Some(encoded) => encoded,
        None if value.starts_with("sp42:") => return Ok(None),
        None => value,
    };
    base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map(Some)
        .map_err(|error| StorageError::Operation {
            message: format!("localStorage decode failed: {error}"),
        })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalStorageBrowserStorage;

#[async_trait]
impl Storage for LocalStorageBrowserStorage {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        // A read is total: when no `localStorage` is reachable (storage
        // disabled, or a non-browser host) the key simply has no value, which is
        // exactly `Ok(None)`. Erroring here would make every read fail in those
        // environments. `set` below still errors, because a write that cannot
        // persist must not look successful.
        let Some(storage) = browser_local_storage().unwrap_or(None) else {
            return Ok(None);
        };

        let Some(value) = storage
            .get_item(key)
            .map_err(|error| StorageError::Operation {
                message: js_error_message(&error),
            })?
        else {
            return Ok(None);
        };

        decode_stored_bytes(&value)
    }

    async fn set(&self, key: String, value: Vec<u8>) -> Result<(), StorageError> {
        let Some(storage) = browser_local_storage()? else {
            return Err(StorageError::Operation {
                message: "window.localStorage is unavailable".to_string(),
            });
        };

        let encoded = encode_stored_bytes(&value);
        storage
            .set_item(&key, &encoded)
            .map_err(|error| StorageError::Operation {
                message: js_error_message(&error),
            })
    }

    async fn remove(&self, key: &str) -> Result<(), StorageError> {
        let Some(storage) = browser_local_storage()? else {
            return Ok(());
        };

        storage
            .remove_item(key)
            .map_err(|error| StorageError::Operation {
                message: js_error_message(&error),
            })
    }
}

#[derive(Debug, Clone, Default)]
pub struct VolatileBrowserStorage {
    values: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

#[async_trait]
impl Storage for VolatileBrowserStorage {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let values = self
            .values
            .lock()
            .map_err(|_| StorageError::StatePoisoned {
                resource: "volatile_browser_storage.values",
            })?;

        Ok(values.get(key).cloned())
    }

    async fn set(&self, key: String, value: Vec<u8>) -> Result<(), StorageError> {
        let mut values = self
            .values
            .lock()
            .map_err(|_| StorageError::StatePoisoned {
                resource: "volatile_browser_storage.values",
            })?;

        values.insert(key, value);
        Ok(())
    }

    async fn remove(&self, key: &str) -> Result<(), StorageError> {
        let mut values = self
            .values
            .lock()
            .map_err(|_| StorageError::StatePoisoned {
                resource: "volatile_browser_storage.values",
            })?;

        values.remove(key);
        Ok(())
    }
}

// Keep JS resources on their browser thread. Clones share a single lease and
// the callbacks retain only their inbox, never the handle that owns them.
#[derive(Clone)]
pub struct BrowserEventSource {
    handle: Arc<SendWrapper<RefCell<BrowserEventSourceHandle>>>,
}

#[derive(Clone)]
pub struct BrowserWebSocket {
    handle: Arc<SendWrapper<BrowserWebSocketHandle>>,
}

impl std::fmt::Debug for BrowserEventSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserEventSource").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for BrowserWebSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserWebSocket").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEnvironmentStatus {
    pub http_client: &'static str,
    pub event_source: &'static str,
    pub websocket: &'static str,
    pub clock_now_ms: i64,
    pub rng_state_preview: String,
    pub persistent_storage: &'static str,
    pub volatile_storage: &'static str,
}

// A slow consumer sees the retained prefix, then one explicit error per gap.
// Reserve space beyond the ordinary backlog for that error and a terminal close.
const MAX_PENDING: usize = 1_024;

struct Inbox<T> {
    entries: RefCell<VecDeque<T>>,
    overflow: fn() -> T,
    reporting_gap: Cell<bool>,
}

impl<T> Inbox<T> {
    fn new(overflow: fn() -> T) -> Rc<Self> {
        Rc::new(Self {
            entries: RefCell::new(VecDeque::new()),
            overflow,
            reporting_gap: Cell::new(false),
        })
    }

    fn push(&self, value: T) {
        let mut entries = self.entries.borrow_mut();
        if entries.len() < MAX_PENDING {
            entries.push_back(value);
            self.reporting_gap.set(false);
        } else if !self.reporting_gap.replace(true) {
            entries.push_back((self.overflow)());
        }
    }

    fn pop(&self) -> Option<T> {
        self.entries.borrow_mut().pop_front()
    }
}

struct BrowserEventSourceHandle {
    base_url: String,
    source: web_sys::EventSource,
    queue: Rc<Inbox<Result<ServerSentEvent, EventSourceError>>>,
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _on_error: Closure<dyn FnMut(web_sys::Event)>,
}

struct BrowserWebSocketHandle {
    socket: web_sys::WebSocket,
    queue: Rc<Inbox<Result<WebSocketFrame, WebSocketError>>>,
    closed: Rc<Cell<bool>>,
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _on_error: Closure<dyn FnMut(web_sys::Event)>,
    _on_close: Closure<dyn FnMut(web_sys::CloseEvent)>,
}

impl BrowserEventSource {
    /// Open a browser event stream for the given URL.
    ///
    /// # Errors
    ///
    /// Returns an error if the stream URL is invalid or the browser cannot create the event source.
    pub fn connect(url: &Url) -> Result<Self, EventSourceError> {
        let queue = Inbox::new(|| {
            Err(EventSourceError::Disconnected {
                message: "browser event source queue overflow".to_string(),
            })
        });
        let handle = build_event_source_handle(url.as_ref(), None, queue)?;
        Ok(Self {
            handle: Arc::new(SendWrapper::new(RefCell::new(handle))),
        })
    }
}

impl Drop for BrowserEventSourceHandle {
    fn drop(&mut self) {
        self.source.set_onmessage(None);
        self.source.set_onerror(None);
        self.source.close();
    }
}

#[async_trait]
impl EventSource for BrowserEventSource {
    async fn next_event(&mut self) -> Result<Option<ServerSentEvent>, EventSourceError> {
        self.handle.borrow().queue.pop().transpose()
    }

    async fn reconnect(&mut self, last_event_id: Option<String>) -> Result<(), EventSourceError> {
        let replacement = {
            let current = self.handle.borrow();
            build_event_source_handle(
                &current.base_url,
                last_event_id.as_deref(),
                Rc::clone(&current.queue),
            )?
        };
        // A failed constructor leaves the original source active.
        drop(self.handle.replace(replacement));
        Ok(())
    }
}

impl BrowserWebSocket {
    /// Open a browser `WebSocket` for the given URL.
    ///
    /// # Errors
    ///
    /// Returns a transport error if the browser rejects the socket constructor.
    pub fn connect(url: &Url) -> Result<Self, WebSocketError> {
        Ok(Self {
            handle: Arc::new(SendWrapper::new(build_websocket_handle(url.as_ref())?)),
        })
    }
}

impl BrowserWebSocketHandle {
    fn close(&self) -> Result<(), JsValue> {
        self.socket.set_onmessage(None);
        self.socket.set_onerror(None);
        self.socket.set_onclose(None);
        if !self.closed.get() {
            self.socket.close()?;
            self.closed.set(true);
            // Once detached, no JS callback will deliver this terminal frame.
            self.queue
                .entries
                .borrow_mut()
                .push_back(Ok(WebSocketFrame::Close));
        }
        Ok(())
    }
}

impl Drop for BrowserWebSocketHandle {
    fn drop(&mut self) {
        if self.close().is_err() {
            super::console::warn("[SP42] Could not close browser WebSocket.");
        }
    }
}

#[async_trait]
impl WebSocket for BrowserWebSocket {
    async fn send(&mut self, frame: WebSocketFrame) -> Result<(), WebSocketError> {
        let handle = &self.handle;
        match frame {
            WebSocketFrame::Close => handle.close(),
            _ if handle.closed.get() => {
                return Err(WebSocketError::Transport {
                    message: "websocket is closed".to_string(),
                });
            }
            WebSocketFrame::Text(text) => handle.socket.send_with_str(&text),
            WebSocketFrame::Binary(bytes) => handle.socket.send_with_u8_array(&bytes),
        }
        .map_err(|error| WebSocketError::Transport {
            message: js_error_message(&error),
        })
    }

    async fn receive(&mut self) -> Result<Option<WebSocketFrame>, WebSocketError> {
        self.handle.queue.pop().transpose()
    }
}

#[must_use]
pub fn preview_runtime_environment() -> Vec<String> {
    let status = runtime_environment_status();

    vec![
        format!("http_client={}", status.http_client),
        format!("event_source={}", status.event_source),
        format!("websocket={}", status.websocket),
        format!("clock_now_ms={}", status.clock_now_ms),
        format!("rng_state_preview={}...", status.rng_state_preview),
        format!("persistent_storage={}", status.persistent_storage),
        format!("volatile_storage={}", status.volatile_storage),
    ]
}

#[must_use]
pub fn runtime_environment_status() -> RuntimeEnvironmentStatus {
    let clock = BrowserClock;
    let mut rng = BrowserRng::default();
    let entropy_preview = sp42_core::generate_oauth_state(&mut rng);
    let local_storage_available = browser_local_storage().ok().flatten().is_some();

    RuntimeEnvironmentStatus {
        http_client: "browser-fetch",
        event_source: "native-browser-sse",
        websocket: "native-browser-websocket",
        clock_now_ms: clock.now_ms(),
        rng_state_preview: entropy_preview.chars().take(10).collect::<String>(),
        persistent_storage: if local_storage_available {
            "window.localStorage"
        } else {
            "unavailable"
        },
        volatile_storage: "memory",
    }
}

fn browser_local_storage() -> Result<Option<web_sys::Storage>, StorageError> {
    globals::browser_window()
        .ok_or_else(|| StorageError::Operation {
            message: "window is unavailable".to_string(),
        })?
        .local_storage()
        .map_err(|error| StorageError::Operation {
            message: js_error_message(&error),
        })
}

fn build_event_source_handle(
    base_url: &str,
    last_event_id: Option<&str>,
    queue: Rc<Inbox<Result<ServerSentEvent, EventSourceError>>>,
) -> Result<BrowserEventSourceHandle, EventSourceError> {
    let url = apply_last_event_id_hint(base_url, last_event_id)?;
    let source =
        web_sys::EventSource::new(&url).map_err(|error| EventSourceError::Disconnected {
            message: js_error_message(&error),
        })?;

    let on_message_queue = Rc::clone(&queue);
    let on_message =
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let event_id = event.last_event_id();
            on_message_queue.push(Ok(ServerSentEvent {
                event_type: Some("message".to_string()),
                id: (!event_id.is_empty()).then_some(event_id),
                data: stringify_js_value(&event.data()),
                retry_ms: None,
            }));
        });
    source.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

    let on_error_queue = Rc::clone(&queue);
    let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_event: web_sys::Event| {
        on_error_queue.push(Err(EventSourceError::Disconnected {
            message: "browser event source reported an error".to_string(),
        }));
    });
    source.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    Ok(BrowserEventSourceHandle {
        base_url: base_url.to_string(),
        source,
        queue,
        _on_message: on_message,
        _on_error: on_error,
    })
}

fn build_websocket_handle(url: &str) -> Result<BrowserWebSocketHandle, WebSocketError> {
    let socket = web_sys::WebSocket::new(url).map_err(|error| WebSocketError::Transport {
        message: js_error_message(&error),
    })?;
    socket.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let queue = Inbox::new(|| {
        Err(WebSocketError::Transport {
            message: "browser websocket queue overflow".to_string(),
        })
    });
    let closed = Rc::new(Cell::new(false));

    let on_message_queue = Rc::clone(&queue);
    let on_message =
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            on_message_queue.push(parse_websocket_frame(event.data()));
        });
    socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

    let on_error_queue = Rc::clone(&queue);
    let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_event: web_sys::Event| {
        on_error_queue.push(Err(WebSocketError::Transport {
            message: "browser websocket reported an error".to_string(),
        }));
    });
    socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let on_close_queue = Rc::clone(&queue);
    let on_close_seen = Rc::clone(&closed);
    let on_close = Closure::<dyn FnMut(web_sys::CloseEvent)>::new(move |_event| {
        if !on_close_seen.replace(true) {
            on_close_queue
                .entries
                .borrow_mut()
                .push_back(Ok(WebSocketFrame::Close));
        }
    });
    socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));

    Ok(BrowserWebSocketHandle {
        socket,
        queue,
        closed,
        _on_message: on_message,
        _on_error: on_error,
        _on_close: on_close,
    })
}

fn apply_last_event_id_hint(
    url: &str,
    last_event_id: Option<&str>,
) -> Result<String, EventSourceError> {
    let Some(last_event_id) = last_event_id else {
        return Ok(url.to_string());
    };

    let mut parsed = Url::parse(url).map_err(|error| EventSourceError::Disconnected {
        message: format!("invalid event source url: {error}"),
    })?;
    parsed
        .query_pairs_mut()
        .append_pair("sp42_last_event_id", last_event_id);
    Ok(parsed.to_string())
}

fn parse_websocket_frame(payload: JsValue) -> Result<WebSocketFrame, WebSocketError> {
    if let Some(text) = payload.as_string() {
        return Ok(WebSocketFrame::Text(text));
    }

    if let Ok(buffer) = payload.dyn_into::<js_sys::ArrayBuffer>() {
        let array = js_sys::Uint8Array::new(&buffer);
        let mut bytes = vec![0_u8; usize::try_from(array.length()).unwrap_or(0)];
        array.copy_to(&mut bytes);
        return Ok(WebSocketFrame::Binary(bytes));
    }

    Err(WebSocketError::Transport {
        message: "unsupported websocket payload type".to_string(),
    })
}

fn stringify_js_value(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            js_sys::JSON::stringify(value)
                .ok()
                .and_then(|text| text.as_string())
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use sp42_types::{Clock, Rng, Storage};
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::{
        BrowserClock, BrowserRng, LocalStorageBrowserStorage, VolatileBrowserStorage,
        preview_runtime_environment, runtime_environment_status,
    };

    // Check adapter signatures without opening network connections.
    const _: fn(&url::Url) -> Result<super::BrowserEventSource, sp42_types::EventSourceError> =
        super::BrowserEventSource::connect;
    const _: fn(&url::Url) -> Result<super::BrowserWebSocket, sp42_types::WebSocketError> =
        super::BrowserWebSocket::connect;

    #[wasm_bindgen_test]
    fn clock_returns_non_negative_timestamp() {
        let clock = BrowserClock;
        assert!(clock.now_ms() >= 0);
    }

    #[wasm_bindgen_test]
    fn rng_returns_progressive_values() {
        let mut rng = BrowserRng::default();
        let first = rng.next_u64();
        let second = rng.next_u64();
        assert_ne!(first ^ second, 0);
    }

    #[wasm_bindgen_test]
    fn volatile_storage_round_trips() {
        let storage = VolatileBrowserStorage::default();
        block_on(storage.set("key".to_string(), b"value".to_vec())).expect("set should succeed");
        let value = block_on(storage.get("key")).expect("get should succeed");

        assert_eq!(value, Some(b"value".to_vec()));
    }

    #[wasm_bindgen_test]
    fn local_storage_accepts_legacy_bytes_and_skips_future_formats() {
        let encoded = super::encode_stored_bytes(&[0, 255, 42]);
        assert_eq!(encoded, "sp42:v1:AP8q");
        for value in [encoded.as_str(), "AP8q"] {
            assert_eq!(
                super::decode_stored_bytes(value).expect("stored bytes"),
                Some(vec![0, 255, 42])
            );
        }
        assert_eq!(
            super::decode_stored_bytes("sp42:v1:").expect("empty"),
            Some(vec![])
        );
        assert_eq!(
            super::decode_stored_bytes("sp42:v2:AP8q").expect("future"),
            None
        );
        assert!(super::decode_stored_bytes("sp42:v1:!").is_err());
        assert!(super::decode_stored_bytes("!").is_err());
    }

    #[wasm_bindgen_test]
    fn local_storage_get_is_ok_wherever_it_runs() {
        // `LocalStorageBrowserStorage::get` must be total: with no
        // `window.localStorage` (Node, or a browser with storage disabled) it
        // yields `Ok(None)` rather than an error, so a read never breaks the
        // shell. Under the Node runner that is the *only* reachable path, which
        // is why the assertion checks the Result rather than a stored value.
        let storage = LocalStorageBrowserStorage;
        let result = block_on(storage.get("missing"));
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(result.expect("total get"), None);
    }

    #[wasm_bindgen_test]
    fn runtime_preview_contains_entries() {
        let lines = preview_runtime_environment();
        assert!(lines.len() >= 6);
        assert!(lines.iter().any(|line| line.contains("http_client=")));
        assert!(lines.iter().any(|line| line.contains("event_source=")));
        assert!(lines.iter().any(|line| line.contains("websocket=")));
        assert!(lines.iter().any(|line| line.contains("clock_now_ms=")));
    }

    #[wasm_bindgen_test]
    fn runtime_status_contains_field_level_data() {
        let status = runtime_environment_status();

        assert_eq!(status.http_client, "browser-fetch");
        assert_eq!(status.event_source, "native-browser-sse");
        assert_eq!(status.volatile_storage, "memory");
        assert_eq!(status.websocket, "native-browser-websocket");
        assert!(!status.rng_state_preview.is_empty());
    }
}

#[cfg(test)]
mod resource_tests;
