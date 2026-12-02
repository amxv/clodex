//! A stand-in for the relay Worker on loopback: the device API
//! (`/device/status`, `/device/snapshot`) and the device link WebSocket
//! (`/device/connect`), speaking the same frames as `relay/relay.js`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use clodex::relay::frame::{self, CallId};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

type Pending = Arc<Mutex<HashMap<CallId, oneshot::Sender<(u16, String, Vec<u8>)>>>>;

struct Shared {
    secret: Mutex<String>,
    snapshot: Mutex<Option<Value>>,
    /// Frames to send to the connected device.
    outbox: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    pending: Pending,
    connects: Mutex<u32>,
    pings: Mutex<u32>,
    protocol: Mutex<u32>,
}

pub struct FakeRelay {
    pub url: String,
    shared: Arc<Shared>,
}

fn authorized(shared: &Shared, request: &Request) -> bool {
    let expected = format!("Bearer {}", shared.secret.lock().unwrap());
    request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        == Some(expected.as_str())
}

async fn status(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    if !authorized(&shared, &request) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let connected = shared.outbox.lock().unwrap().is_some();
    axum::Json(json!({
        "relay_protocol": *shared.protocol.lock().unwrap(),
        "relay_build": clodex::relay::build_id(),
        "connected": connected,
        "connections": 0,
        "snapshot_version": shared.snapshot.lock().unwrap().as_ref().map(|s| s["clodex_version"].clone()),
    }))
    .into_response()
}

async fn snapshot(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    if !authorized(&shared, &request) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let body = axum::body::to_bytes(request.into_body(), 1 << 20)
        .await
        .unwrap();
    *shared.snapshot.lock().unwrap() = Some(serde_json::from_slice(&body).unwrap());
    StatusCode::NO_CONTENT.into_response()
}

async fn connect(
    State(shared): State<Arc<Shared>>,
    ws: WebSocketUpgrade,
    request: Request,
) -> Response {
    if !authorized(&shared, &request) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| device(shared, socket))
}

async fn device(shared: Arc<Shared>, socket: WebSocket) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    *shared.outbox.lock().unwrap() = Some(tx);
    *shared.connects.lock().unwrap() += 1;
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(frame) => { let _ = sink.send(Message::Binary(frame.into())).await; }
                None => break,
            },
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) if text.as_str() == "ping" => {
                    *shared.pings.lock().unwrap() += 1;
                    let _ = sink.send(Message::Text("pong".into())).await;
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let (id, status, content_type, body) = frame::decode_reply(&bytes).unwrap();
                    if let Some(waiter) = shared.pending.lock().unwrap().remove(&id) {
                        let _ = waiter.send((status, content_type, body));
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            }
        }
    }
    *shared.outbox.lock().unwrap() = None;
}

impl FakeRelay {
    pub async fn start(secret: &str) -> Self {
        let shared = Arc::new(Shared {
            secret: Mutex::new(secret.to_owned()),
            snapshot: Mutex::new(None),
            outbox: Mutex::new(None),
            pending: Arc::default(),
            connects: Mutex::new(0),
            pings: Mutex::new(0),
            protocol: Mutex::new(clodex::relay::RELAY_PROTOCOL),
        });
        let app = Router::new()
            .route("/device/status", get(status))
            .route("/device/snapshot", post(snapshot))
            .route("/device/connect", get(connect))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { url, shared }
    }

    pub fn set_secret(&self, secret: &str) {
        *self.shared.secret.lock().unwrap() = secret.to_owned();
    }

    pub fn set_protocol(&self, protocol: u32) {
        *self.shared.protocol.lock().unwrap() = protocol;
    }

    pub fn connects(&self) -> u32 {
        *self.shared.connects.lock().unwrap()
    }

    pub fn snapshot(&self) -> Option<Value> {
        self.shared.snapshot.lock().unwrap().clone()
    }

    pub fn connected(&self) -> bool {
        self.shared.outbox.lock().unwrap().is_some()
    }

    /// Drop the device link from the relay side.
    pub fn disconnect(&self) {
        self.shared.outbox.lock().unwrap().take();
    }

    pub async fn wait_connected(&self) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !self.connected() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("clodex should connect to the relay");
    }

    /// Send a call frame and wait for clodex's reply.
    pub async fn call(
        &self,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    ) -> (u16, String, Vec<u8>) {
        let id: CallId = rand::random();
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().unwrap().insert(id, tx);
        let frame = frame::encode_call(&id, &headers, &body);
        self.shared
            .outbox
            .lock()
            .unwrap()
            .as_ref()
            .expect("device connected")
            .send(frame)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), rx)
            .await
            .expect("reply in time")
            .expect("reply")
    }

    /// Send a frame to the device without waiting for a reply.
    pub fn send_raw(&self, frame: Vec<u8>) {
        if let Some(outbox) = self.shared.outbox.lock().unwrap().as_ref() {
            let _ = outbox.send(frame);
        }
    }

    pub fn cancel(&self, id: &CallId) {
        let mut frame = vec![frame::CANCEL];
        frame.extend_from_slice(id);
        self.send_raw(frame);
    }

    pub async fn call_tool(&self, name: &str, args: Value, session: &str) -> Value {
        let mut headers = super::mcp_headers("tools/call");
        headers.insert("mcp-name".into(), name.into());
        let (status, _, body) = self
            .call(headers, super::tool_call_body(name, args, session))
            .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }
}
