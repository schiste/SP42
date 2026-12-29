//! Exercise the real web-sys bindings against deterministic Node fixtures.
use super::*;
use futures::executor::block_on;
use js_sys::Function;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::wasm_bindgen_test;

fn js(script: &str) -> JsValue {
    Function::new_no_args(script)
        .call0(&JsValue::UNDEFINED)
        .expect("fixture script")
}

struct Restore(Function);

impl Drop for Restore {
    fn drop(&mut self) {
        self.0.call0(&JsValue::UNDEFINED).expect("restore globals");
    }
}

fn fake_transports() -> Restore {
    Restore(
        js(r"
        const {EventSource, WebSocket} = globalThis;
        globalThis.transports = [];
        globalThis.EventSource = globalThis.WebSocket = class {
            constructor(url) {
                if (url.includes('fail')) throw Error('constructor failed');
                transports.push(this);
                this.url = url;
                this.closes = 0;
            }
            close() {
                this.closes++;
                this.detached = this.onmessage == null && this.onerror == null &&
                    (!('onclose' in this) || this.onclose == null);
            }
        };
        return () => {
            Object.assign(globalThis, {EventSource, WebSocket});
            delete globalThis.transports;
        };
    ")
        .unchecked_into(),
    )
}

#[wasm_bindgen_test]
fn event_sources_detach_on_reconnect_and_last_drop() {
    let _fixture = fake_transports();
    let url = Url::parse("https://example.test/events").unwrap();
    let mut source = BrowserEventSource::connect(&url).unwrap();
    drop(source.clone());
    assert_eq!(js("return transports[0].closes"), 0);
    assert!(block_on(source.reconnect(Some("fail".into()))).is_err());
    js("transports[0].onmessage({lastEventId:'1', data:'before'})");
    let mut other = source.clone();
    block_on(other.reconnect(Some("1".into()))).unwrap();
    assert_eq!(js("return transports[0].detached"), true);
    js("transports[1].onmessage({lastEventId:'2', data:'after'})");
    for expected in ["before", "after"] {
        let event = block_on(source.next_event()).unwrap().unwrap();
        assert_eq!(event.data, expected);
    }
    block_on(source.reconnect(Some("2".into()))).unwrap();
    assert_eq!(
        js("return transports[2].url"),
        "https://example.test/events?sp42_last_event_id=2"
    );
    drop(other);
    assert_eq!(js("return transports[2].closes"), 0);
    drop(source);
    drop(crate::platform::eventstream::start_eventstream("frwiki", |_| {}).unwrap());
    assert_eq!(
        js("return transports.every(t => t.detached && t.closes === 1)"),
        true
    );
}

#[wasm_bindgen_test]
fn websocket_retains_close_after_overflow_and_detaches_once() {
    let _fixture = fake_transports();
    let url = Url::parse("wss://example.test/coordination").unwrap();
    let mut socket = BrowserWebSocket::connect(&url).unwrap();
    drop(socket.clone());
    assert_eq!(js("return transports[0].closes"), 0);
    js(&format!(
        "for (let i=0; i<{}; ++i) transports[0].onmessage({{data:String(i)}})",
        MAX_PENDING * 3
    ));
    block_on(socket.send(WebSocketFrame::Close)).unwrap();
    assert_eq!(js("return transports[0].detached"), true);
    for i in 0..MAX_PENDING {
        assert_eq!(
            block_on(socket.receive()).unwrap(),
            Some(WebSocketFrame::Text(i.to_string()))
        );
    }
    assert!(matches!(block_on(socket.receive()),
        Err(WebSocketError::Transport { message }) if message.contains("overflow")
    ));
    assert_eq!(
        block_on(socket.receive()).unwrap(),
        Some(WebSocketFrame::Close)
    );
    assert_eq!(block_on(socket.receive()).unwrap(), None);
    drop(socket);
    drop(BrowserWebSocket::connect(&url).unwrap());
    assert_eq!(
        js("return transports.every(t => t.detached && t.closes === 1)"),
        true
    );
}

fn request(method: HttpMethod, phase: &str) -> HttpRequest {
    HttpRequest {
        method,
        url: Url::parse(&format!("https://example.test/{phase}")).unwrap(),
        headers: BTreeMap::new(),
        body: vec![],
    }
}

async fn settle() {
    let promise = js("return new Promise(resolve => setTimeout(resolve, 0))");
    JsFuture::from(js_sys::Promise::from(promise))
        .await
        .unwrap();
}

#[wasm_bindgen_test]
async fn dropped_reads_abort_before_dispatch_at_headers_and_during_body() {
    let _fixture = Restore(js(r"
        const {fetch} = globalThis;
        globalThis.calls = [];
        globalThis.fetch = async request => {
            const call = {signal: request.signal, body: false};
            calls.push(call);
            const pending = () => new Promise((_, reject) => {
                request.signal.onabort = () => reject(Error('aborted'));
            });
            if (request.url.endsWith('headers')) return pending();
            const response = new Response();
            response.arrayBuffer = () => {
                call.body = true;
                return request.url.endsWith('body') ? pending() : Promise.resolve(new ArrayBuffer(3));
            };
            return response;
        };
        return () => { globalThis.fetch = fetch; delete globalThis.calls; };
    ").unchecked_into());
    let client = BrowserHttpClient;
    let mut cancelled = client.execute(request(HttpMethod::Get, "early"));
    assert!(futures::poll!(&mut cancelled).is_pending());
    drop(cancelled);
    settle().await;
    assert_eq!(js("return calls.length"), 0);

    for phase in ["headers", "body"] {
        let mut pending = client.execute(request(HttpMethod::Get, phase));
        assert!(futures::poll!(&mut pending).is_pending());
        settle().await;
        assert_eq!(js("return calls.at(-1).body"), phase == "body");
        assert_eq!(js("return calls.at(-1).signal.aborted"), false);
        drop(pending);
        settle().await;
        assert_eq!(js("return calls.at(-1).signal.aborted"), true);
    }

    let mut write = client.execute(request(HttpMethod::Post, "write"));
    assert!(futures::poll!(&mut write).is_pending());
    drop(write);
    settle().await;
    assert_eq!(js("return calls.length"), 3);
    assert_eq!(js("return calls[2].body && !calls[2].signal.aborted"), true);

    let completed = client
        .execute(request(HttpMethod::Get, "done"))
        .await
        .unwrap();
    assert_eq!(completed.body, [0; 3]);
    assert_eq!(js("return calls[3].signal.aborted"), false);
}
