//! Takes calls over HTTP and WebSockets.

use std::future::{pending, Future};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Extension, Path, RawQuery, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1::Builder;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use platform_consensus::SignatureScheme;
use platform_consensus_node::{Database, Genesis, NodeHandle};
use serde::Serialize;
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use socket2::SockRef;
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::{spawn_blocking, JoinSet};
use tokio::time::{interval, sleep, timeout, Instant, MissedTickBehavior};
use tower::ServiceExt;
use tracing::{debug, warn};

use crate::calls::{
    write, AppVersion, Calls, Queries, Recent, Room, RpcError, Written, LOOK_UP_TIME, MAX_QUERY,
};
use crate::event_log::{EventLog, EventLogSettings};
use crate::events::{Announcer, Listeners, Notice};
use crate::index::Index;
use crate::params::{find, Method, Params, FLUSH};
use crate::query::Query;
use crate::stream::Lenient;

const MAX_BATCH: usize = 100;
/// The bytes of all answers to a batch.
const MAX_ANSWERS: usize = 100_000_000;
/// The queries each listener can have.
const MAX_QUERIES: usize = 5;
/// The notices that wait for the slowest listener.
const MAX_NOTICES: usize = 5000;
const PING_INTERVAL: Duration = Duration::from_secs(27);
const SILENCE: Duration = Duration::from_secs(60);
/// How long a client has to send a request, and to take an answer.
const READ_TIME: Duration = Duration::from_secs(10);
const WRITE_TIME: Duration = Duration::from_secs(10);
/// How long to wait when the system has no connection to give.
const PAUSE: Duration = Duration::from_secs(1);

/// The limits of the server, by default those of Tenderdash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcSettings {
    /// The connections at a time.
    pub max_connections: usize,
    /// The connections that listen for events.
    pub max_listeners: usize,
    /// The bytes of a request.
    pub max_body: usize,
    /// How long a client waits for the check of a transaction. Without this it waits for as long
    /// as the check takes.
    pub check_time: Option<Duration>,
    /// How much of what happened to keep for clients that ask later, if anything.
    pub event_log: Option<EventLogSettings>,
    /// Whether clients may drop all transactions that wait.
    pub is_unsafe: bool,
}

impl Default for RpcSettings {
    fn default() -> Self {
        Self {
            max_connections: 900,
            max_listeners: 100,
            max_body: 1_000_000,
            check_time: Some(Duration::from_secs(1)),
            event_log: Some(EventLogSettings {
                window: Duration::from_secs(30),
                max_items: 0,
            }),
            is_unsafe: false,
        }
    }
}

/// What the server needs of a node.
pub struct RpcParts {
    /// The limits.
    pub settings: RpcSettings,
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
    /// It ends when the server does.
    closing: watch::Receiver<()>,
    listeners: Arc<Semaphore>,
    max_listeners: usize,
    max_body: usize,
    is_unsafe: bool,
}

/// The place of a connection among those there can be.
#[derive(Clone)]
struct Place {
    _permit: Arc<OwnedSemaphorePermit>,
}

/// Answers calls until the future is dropped.
pub fn serve(parts: RpcParts, listener: TcpListener) -> impl Future<Output = io::Result<()>> {
    let RpcParts {
        settings,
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
    let log = settings.event_log.map(EventLog::new).map(Arc::new);
    let listeners = Listeners {
        subscribers: notices.clone(),
        log: log.clone(),
    };
    let told = listeners.clone().follow(node.news());
    let announcer = Announcer {
        store: node.store().clone(),
        index: index.clone(),
        bls: bls.clone(),
        listeners,
        start: *height.borrow(),
    };
    let (open, closing) = watch::channel(());
    let server = Server {
        closing,
        calls: Arc::new(Calls {
            node,
            genesis,
            app,
            queries,
            pro_tx_hash,
            bls,
            index,
            log,
            check_time: settings.check_time,
            room: Room::default(),
            recent: Recent::default(),
        }),
        notices,
        listeners: Arc::new(Semaphore::new(settings.max_listeners)),
        max_listeners: settings.max_listeners,
        max_body: settings.max_body,
        is_unsafe: settings.is_unsafe,
    };
    let routes = Router::new()
        .route("/", post(answer_requests).get(say_hello))
        .route("/websocket", any(open_socket))
        .route("/{method}", get(answer_url).post(answer_url))
        .with_state(server);
    async move {
        // WebSockets hear of the end when this goes.
        let _open = open;
        // They end when the node is gone.
        let (older, blocks) = (announcer.clone(), height.clone());
        let runtime = Handle::current();
        spawn_blocking(move || older.run_older(&runtime, blocks));
        let runtime = Handle::current();
        spawn_blocking(move || announcer.run(&runtime, height));
        let told = async {
            told.await;
            pending().await
        };
        tokio::select! {
            result = accept(listener, routes, settings.max_connections) => result,
            result = told => result,
        }
    }
}

/// Serves up to `most` connections at a time.
pub(crate) async fn accept(listener: TcpListener, routes: Router, most: usize) -> io::Result<()> {
    let room = Arc::new(Semaphore::new(most));
    // They end with this.
    let mut connections = JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        let permit = room.clone().acquire_owned().await;
        let place = Place {
            _permit: Arc::new(permit.map_err(io::Error::other)?),
        };
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                warn!(%error, "cannot take a connection");
                sleep(PAUSE).await;
                continue;
            }
        };
        let routes = routes.clone();
        connections.spawn(async move {
            // A client that takes no answer must go, and the system can tell.
            #[cfg(target_os = "linux")]
            if let Err(error) = SockRef::from(&stream).set_tcp_user_timeout(Some(WRITE_TIME)) {
                debug!(%error, "a client can take its time");
            }
            let service = service_fn(move |mut request: hyper::Request<Incoming>| {
                // A WebSocket outlives this task, so the place goes with the request.
                request.extensions_mut().insert(place.clone());
                routes.clone().oneshot(request.map(Body::new))
            });
            let served = Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(READ_TIME)
                .serve_connection(TokioIo::new(Lenient::new(stream)), service)
                .with_upgrades()
                .await;
            if let Err(error) = served {
                debug!(%error, "a connection ended early");
            }
        });
    }
}

fn reply(body: String) -> Response {
    let headers = [(header::CONTENT_TYPE, "application/json")];
    (headers, body).into_response()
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
    let Some(method) = server.find(&name) else {
        return (StatusCode::NOT_FOUND, "404 page not found\n").into_response();
    };
    let params = match Params::from_url(method, &query.unwrap_or_default()) {
        Ok(params) => params,
        Err(error) => return (StatusCode::BAD_REQUEST, format!("{error}\n")).into_response(),
    };
    match server.calls.call(method.name, params).await {
        Ok(answer) => reply(answer.get().to_string()),
        Err(error) => reply(error.to_json().to_string()),
    }
}

/// One request, once its envelope is read.
struct Request {
    /// A request without an ID wants no answer.
    id: Option<Value>,
    method: String,
    params: Value,
}

/// Writes a response around an answer that is written already.
fn response(id: Option<&Value>, answer: Result<&RawValue, &RpcError>) -> String {
    let id = id.map_or_else(String::new, |id| format!(r#""id":{id},"#));
    let (name, answer) = match answer {
        Ok(answer) => ("result", answer.get()),
        Err(error) => ("error", &*error.to_json().to_string()),
    };
    format!(r#"{{"jsonrpc":"2.0",{id}"{name}":{answer}}}"#)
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
    fn find(&self, name: &str) -> Option<&'static Method> {
        find(name).filter(|_| self.is_unsafe || name != FLUSH)
    }

    async fn call(&self, request: Request) -> Written {
        let method = self.find(&request.method);
        let method = method.ok_or_else(|| RpcError::no_method(&request.method))?;
        let params = Params::from_json(method, request.params)?;
        self.calls.call(method.name, params).await
    }
}

async fn answer_requests(State(server): State<Server>, body: Body) -> Response {
    let refuse = |error| reply(response(None, Err(&error)));
    let body = match timeout(READ_TIME, to_bytes(body, server.max_body)).await {
        Ok(Ok(body)) => body,
        Ok(Err(error)) => {
            return refuse(RpcError::invalid_request(format!(
                "reading request: {error}"
            )))
        }
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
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
    let mut size = 0;
    let start = Instant::now();
    for request in requests {
        let Some(id) = request.id.clone() else {
            continue;
        };
        let answer = if size > MAX_ANSWERS {
            Err(RpcError::internal("the answers to the batch are too large"))
        } else if start.elapsed() > LOOK_UP_TIME {
            Err(RpcError::internal("context deadline exceeded"))
        } else {
            server.call(request).await
        };
        let response = response(Some(&id), answer.as_deref());
        size += response.len();
        responses.push(response);
    }
    match responses.as_slice() {
        [] => StatusCode::OK.into_response(),
        [_] => reply(responses.concat()),
        _ => reply(format!("[{}]", responses.join(","))),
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
    Extension(place): Extension<Place>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !is_same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(server.max_body)
        .max_frame_size(server.max_body)
        .on_upgrade(|socket| async move {
            let _place = place;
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

async fn send_text(socket: &mut WebSocket, text: String) -> Result<(), String> {
    send(socket, Message::Text(text.into())).await
}

/// What a listener hears, for one of its queries.
#[derive(Serialize)]
struct Told<'a> {
    subscription_id: &'a str,
    query: &'a str,
    data: &'a RawValue,
    events: &'a RawValue,
}

/// Tells a listener what happened, once for each of its queries that picks it.
async fn tell(
    socket: &mut WebSocket,
    subscriptions: &[Subscription],
    notice: &Notice,
) -> Result<(), String> {
    for one in subscriptions {
        if !one.query.matches(&notice.events) {
            continue;
        }
        let told = to_raw_value(&Told {
            subscription_id: "",
            query: &one.text,
            data: &notice.data,
            events: &notice.text,
        });
        let told = told.map_err(|error| error.to_string())?;
        send_text(socket, response(Some(&one.id), Ok(&told))).await?;
    }
    Ok(())
}

/// A call that is under way, as the text of its response.
type Pending = Pin<Box<dyn Future<Output = String> + Send>>;

async fn listen(mut server: Server, mut socket: WebSocket) -> Result<(), String> {
    let mut subscriptions: Vec<Subscription> = Vec::new();
    // The connection counts once it listens for something.
    let mut place = None;
    let mut notices = server.notices.subscribe();
    let mut pings = interval(PING_INTERVAL);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    // The client's calls are answered in order, while notices go on.
    let mut call: Option<Pending> = None;
    loop {
        tokio::select! {
            _ = server.closing.changed() => return Ok(()),
            _ = pings.tick() => {
                if call.is_none() && heard.elapsed() > SILENCE {
                    return Err("it is silent".to_string());
                }
                send(&mut socket, Message::Ping(Bytes::new())).await?;
            }
            notice = notices.recv() => match notice {
                Ok(notice) => tell(&mut socket, &subscriptions, &notice).await?,
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
                Err(broadcast::error::RecvError::Lagged(_)) if subscriptions.is_empty() => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // It missed something, which it has to know. Clients connect anew then.
                    let error = RpcError::internal("subscription terminated by publisher");
                    for one in &subscriptions {
                        send_text(&mut socket, response(Some(&one.id), Err(&error))).await?;
                    }
                    return Err("it is too slow".to_string());
                }
            },
            text = next(&mut call) => {
                call = None;
                heard = Instant::now();
                send_text(&mut socket, text).await?;
            }
            message = socket.recv(), if call.is_none() => {
                heard = Instant::now();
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
                let request = match request {
                    Ok(request) => request,
                    Err(error) => {
                        let error = RpcError::parse(format!("unmarshaling request: {error}"));
                        send_text(&mut socket, response(None, Err(&error))).await?;
                        continue;
                    }
                };
                let Some(id) = request.id.clone() else {
                    continue;
                };
                let is_about_events =
                    ["subscribe", "unsubscribe", "unsubscribe_all"].contains(&&*request.method);
                if !is_about_events {
                    let server = server.clone();
                    call = Some(Box::pin(async move {
                        let answer = server.call(request).await;
                        response(Some(&id), answer.as_deref())
                    }));
                    continue;
                }
                if place.is_none() && request.method == "subscribe" {
                    place = server.listeners.clone().try_acquire_owned().ok();
                }
                let answer = if place.is_none() && request.method == "subscribe" {
                    Err(RpcError::internal(format!(
                        "max_subscription_clients {} reached",
                        server.max_listeners
                    )))
                } else {
                    change(&mut subscriptions, &request)
                };
                if subscriptions.is_empty() {
                    place = None;
                }
                let text = response(Some(&id), write(answer).as_deref());
                send_text(&mut socket, text).await?;
            }
        }
    }
}

/// Waits for the call that is under way, or for ever when there is none.
async fn next(call: &mut Option<Pending>) -> String {
    match call {
        Some(call) => call.await,
        None => pending().await,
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
