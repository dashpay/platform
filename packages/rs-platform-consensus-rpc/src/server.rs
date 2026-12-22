//! Takes calls over HTTP and WebSockets.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{DefaultBodyLimit, Path, RawQuery, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::Router;
use platform_consensus::SignatureScheme;
use platform_consensus_node::{Database, Genesis, NodeHandle};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, Semaphore};
use tokio::task::spawn_blocking;
use tokio::time::{interval, timeout, MissedTickBehavior};
use tracing::debug;

use crate::calls::{AppVersion, Calls, Queries, RpcError, MAX_QUERY};
use crate::events::{Announcer, Notice};
use crate::index::Index;
use crate::params::{find, Params};
use crate::query::Query;

const MAX_BODY: usize = 1_000_000;
const MAX_BATCH: usize = 100;
/// The connections that listen for events, and the queries each can have.
const MAX_LISTENERS: usize = 100;
const MAX_QUERIES: usize = 5;
/// The notices that wait for a listener.
const MAX_NOTICES: usize = 500;
const PING_INTERVAL: Duration = Duration::from_secs(27);
const SILENCE: Duration = Duration::from_secs(60);
const WRITE_TIME: Duration = Duration::from_secs(10);

/// What the server needs of a node.
pub struct RpcParts {
    /// The node.
    pub node: NodeHandle,
    /// How its chain starts.
    pub genesis: Genesis,
    /// What the application says about itself.
    pub app: AppVersion,
    /// The application's own queries, for one that has them.
    pub queries: Option<Arc<dyn Queries>>,
    /// The masternode, for a node that is one.
    pub pro_tx_hash: Option<[u8; 32]>,
    /// Where to keep the index of transactions. It can be the node's own database.
    pub database: Arc<dyn Database>,
    /// The signature scheme.
    pub bls: Arc<dyn SignatureScheme>,
}

#[derive(Clone)]
struct Server {
    calls: Arc<Calls>,
    notices: broadcast::Sender<Arc<Notice>>,
    listeners: Arc<Semaphore>,
}

/// Answers calls until the future is dropped.
pub fn serve(parts: RpcParts, listener: TcpListener) -> impl Future<Output = io::Result<()>> {
    let RpcParts {
        node,
        genesis,
        app,
        queries,
        pro_tx_hash,
        database,
        bls,
    } = parts;
    let height = node.height();
    let index = Index::new(database);
    let (notices, _) = broadcast::channel(MAX_NOTICES);
    let announcer = Announcer {
        store: node.store().clone(),
        index: index.clone(),
        bls: bls.clone(),
        subscribers: notices.clone(),
        start: *height.borrow(),
    };
    let server = Server {
        calls: Arc::new(Calls {
            node,
            genesis,
            app,
            queries,
            pro_tx_hash,
            bls,
            index,
            room: Calls::room(),
        }),
        notices,
        listeners: Arc::new(Semaphore::new(MAX_LISTENERS)),
    };
    let routes = Router::new()
        .route("/", post(answer_requests).get(say_hello))
        .route("/websocket", any(open_socket))
        .route("/{method}", get(answer_url).post(answer_url))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(server);
    async move {
        let runtime = Handle::current();
        // It ends when the node is gone.
        spawn_blocking(move || announcer.run(&runtime, height));
        axum::serve(listener, routes).await
    }
}

fn reply(body: &Value) -> Response {
    let headers = [(header::CONTENT_TYPE, "application/json")];
    (headers, body.to_string()).into_response()
}

async fn say_hello() -> &'static str {
    "POST JSON-RPC requests here, or GET a method by its name.\n"
}

/// A call by the method's name in the URL. The answer has no envelope.
async fn answer_url(
    State(server): State<Server>,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(method) = find(&name) else {
        return (StatusCode::NOT_FOUND, "404 page not found\n").into_response();
    };
    let params = match Params::from_url(method, &query.unwrap_or_default()) {
        Ok(params) => params,
        Err(error) => return (StatusCode::BAD_REQUEST, format!("{error}\n")).into_response(),
    };
    match server.calls.call(method.name, params).await {
        Ok(answer) => reply(&answer),
        Err(error) => reply(&error.to_json()),
    }
}

/// One request, once its envelope is read.
struct Request {
    /// A request without an ID wants no answer.
    id: Option<Value>,
    method: String,
    params: Value,
}

fn response(id: Option<&Value>, answer: Result<Value, RpcError>) -> Value {
    let mut response = json!({"jsonrpc": "2.0"});
    if let Some(id) = id {
        response["id"] = id.clone();
    }
    match answer {
        Ok(result) => response["result"] = result,
        Err(error) => response["error"] = error.to_json(),
    }
    response
}

fn read_request(value: Value) -> Result<Request, String> {
    let Value::Object(mut fields) = value else {
        return Err("a request is an object".to_string());
    };
    if let Some(version) = fields.get("jsonrpc") {
        if version != "2.0" && version != "" {
            return Err(format!("invalid version: {version}"));
        }
    }
    let id = fields.remove("id").filter(|id| !id.is_null());
    let is_fit = |id: &Value| id.is_string() || id.is_i64() || id.is_u64();
    if let Some(id) = id.as_ref().filter(|id| !is_fit(id)) {
        return Err(format!("invalid request ID: {id}"));
    }
    let method = match fields.remove("method") {
        None => String::new(),
        Some(Value::String(method)) => method,
        Some(_) => return Err("the method is not text".to_string()),
    };
    Ok(Request {
        id,
        method,
        params: fields.remove("params").unwrap_or_default(),
    })
}

impl Server {
    async fn call(&self, request: Request) -> Result<Value, RpcError> {
        let method = find(&request.method).ok_or_else(|| RpcError::no_method(&request.method))?;
        let params = Params::from_json(method, request.params)?;
        self.calls.call(method.name, params).await
    }
}

async fn answer_requests(State(server): State<Server>, body: Bytes) -> Response {
    let refuse = |error| reply(&response(None, Err(error)));
    if body.is_empty() {
        return say_hello().await.into_response();
    }
    let read = |value| {
        let error = |error| RpcError::parse(format!("decoding request: {error}"));
        read_request(value).map_err(error)
    };
    let value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => return refuse(RpcError::parse(format!("decoding request: {error}"))),
    };
    let requests = match value {
        Value::Array(requests) => requests.into_iter().map(read).collect(),
        request => read(request).map(|request| vec![request]),
    };
    let requests: Vec<Request> = match requests {
        Ok(requests) => requests,
        Err(error) => return refuse(error),
    };
    if requests.is_empty() {
        return refuse(RpcError::invalid_request("empty batch request"));
    }
    if requests.len() > MAX_BATCH {
        return refuse(RpcError::invalid_request(format!(
            "batch contains {} requests, but the maximum is {MAX_BATCH}",
            requests.len()
        )));
    }
    let mut responses = Vec::new();
    for request in requests {
        if let Some(id) = request.id.clone() {
            responses.push(response(Some(&id), server.call(request).await));
        }
    }
    match responses.as_slice() {
        [] => StatusCode::OK.into_response(),
        [only] => reply(only),
        _ => reply(&Value::Array(responses)),
    }
}

/// Whether a page that a browser shows may connect: only one from the same host.
fn is_same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let origin = origin
        .to_str()
        .ok()
        .and_then(|origin| origin.split("://").nth(1));
    origin
        .zip(host)
        .is_some_and(|(origin, host)| origin.eq_ignore_ascii_case(host))
}

async fn open_socket(
    State(server): State<Server>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !is_same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(MAX_BODY)
        .on_upgrade(|socket| async move {
            if let Err(error) = listen(server, socket).await {
                debug!(%error, "a listener is gone");
            }
        })
}

struct Subscription {
    id: Value,
    text: String,
    query: Query,
}

async fn send(socket: &mut WebSocket, message: Message) -> Result<(), String> {
    let sent = timeout(WRITE_TIME, socket.send(message)).await;
    sent.map_err(|_| "it does not read".to_string())?
        .map_err(|error| error.to_string())
}

async fn listen(server: Server, mut socket: WebSocket) -> Result<(), String> {
    let mut subscriptions: Vec<Subscription> = Vec::new();
    // The connection counts once it listens for something.
    let mut place = None;
    let mut notices = server.notices.subscribe();
    let mut pings = interval(PING_INTERVAL);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = pings.tick() => {
                if heard.elapsed() > SILENCE {
                    return Err("it is silent".to_string());
                }
                send(&mut socket, Message::Ping(Bytes::new())).await?;
            }
            notice = notices.recv() => match notice {
                Ok(notice) => {
                    for one in &subscriptions {
                        if one.query.matches(&notice.events) {
                            let result = json!({
                                "subscription_id": "",
                                "query": one.text,
                                "data": notice.data,
                                "events": crate::json::events(&notice.events),
                            });
                            let text = response(Some(&one.id), Ok(result)).to_string();
                            send(&mut socket, Message::Text(text.into())).await?;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // It missed something, which it has to know.
                    for one in subscriptions.drain(..) {
                        let error = RpcError::internal("subscription terminated by publisher");
                        let text = response(Some(&one.id), Err(error)).to_string();
                        send(&mut socket, Message::Text(text.into())).await?;
                    }
                }
            },
            message = socket.recv() => {
                heard = tokio::time::Instant::now();
                let text = match message {
                    None | Some(Ok(Message::Close(_))) => return Ok(()),
                    Some(Err(error)) => return Err(error.to_string()),
                    Some(Ok(Message::Text(text))) => text.as_bytes().to_vec(),
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(_)) => continue,
                };
                let request = serde_json::from_slice(&text)
                    .map_err(|error| error.to_string())
                    .and_then(read_request);
                let answer = match request {
                    Err(error) => {
                        let error = RpcError::parse(format!("unmarshaling request: {error}"));
                        response(None, Err(error))
                    }
                    Ok(Request { id: None, .. }) => continue,
                    Ok(request) => {
                        let id = request.id.clone();
                        if place.is_none() && request.method == "subscribe" {
                            place = server.listeners.clone().try_acquire_owned().ok();
                        }
                        let answer = match request.method.as_str() {
                            "subscribe" if place.is_none() => Err(RpcError::internal(format!(
                                "max_subscription_clients {MAX_LISTENERS} reached"
                            ))),
                            "subscribe" | "unsubscribe" | "unsubscribe_all" => {
                                change(&mut subscriptions, &request)
                            }
                            _ => server.call(request).await,
                        };
                        response(id.as_ref(), answer)
                    }
                };
                send(&mut socket, Message::Text(answer.to_string().into())).await?;
            }
        }
    }
}

fn change(subscriptions: &mut Vec<Subscription>, request: &Request) -> Result<Value, RpcError> {
    let query = match &request.params {
        Value::Array(params) => params.first(),
        params => params.get("query"),
    };
    let text = query.and_then(Value::as_str).unwrap_or_default();
    let missing = || RpcError::internal("subscription not found");
    match request.method.as_str() {
        "subscribe" => {
            if subscriptions.len() >= MAX_QUERIES {
                return Err(RpcError::internal(format!(
                    "max_subscriptions_per_client {MAX_QUERIES} reached"
                )));
            }
            if text.len() > MAX_QUERY {
                return Err(RpcError::internal("maximum query length exceeded"));
            }
            let query = Query::parse(text)
                .map_err(|error| RpcError::internal(format!("failed to parse query: {error}")))?;
            if subscriptions.iter().any(|one| one.query == query) {
                return Err(RpcError::internal("already subscribed"));
            }
            subscriptions.push(Subscription {
                id: request.id.clone().unwrap_or_default(),
                text: text.to_string(),
                query,
            });
        }
        "unsubscribe" => {
            let query = Query::parse(text).ok();
            let at = subscriptions
                .iter()
                .position(|one| Some(&one.query) == query.as_ref());
            subscriptions.remove(at.ok_or_else(missing)?);
        }
        _ => {
            if subscriptions.is_empty() {
                return Err(missing());
            }
            subscriptions.clear();
        }
    }
    Ok(json!({}))
}
