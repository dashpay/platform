//! A client that loses its own network gets no answer from any node. Each failed attempt
//! used to ban its node on the exponential ladder, and an app's background requests keep
//! failing for as long as the network is away, so every node ended up banned for minutes
//! after the network was back.
//!
//! An attempt without an answer is held against its node only when a node has answered
//! since the last attempt without an answer. Otherwise the node is set aside for a few
//! seconds. A node
//! that fails while others answer stays on the ladder, and so does a node whose failure was
//! its own answer.

mod common;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{FakeResponse, ScriptedRequest};
use dapi_grpc::platform::v0::{get_status_request, GetStatusRequest};
use dapi_grpc::tonic::transport::{Channel, Endpoint};
use dapi_grpc::tonic::{Code, Status};
use hyper_util::rt::TokioIo;
use rs_dapi_client::transport::{PlatformGrpcClient, TransportError};
use rs_dapi_client::{
    AddressBanInfo, AddressList, CanRetry, DapiClient, DapiRequestExecutor, RequestSettings, Uri,
};

/// How long a node is set aside for an attempt without an answer that followed another one.
const RETRY_PERIOD: Duration = Duration::from_secs(5);

const THIRTEEN_NODES: &str = "http://127.0.0.1:10001,http://127.0.0.1:10002,\
    http://127.0.0.1:10003,http://127.0.0.1:10004,http://127.0.0.1:10005,\
    http://127.0.0.1:10006,http://127.0.0.1:10007,http://127.0.0.1:10008,\
    http://127.0.0.1:10009,http://127.0.0.1:10010,http://127.0.0.1:10011,\
    http://127.0.0.1:10012,http://127.0.0.1:10013";

/// What tonic reports when the device has no network: a status it builds from the failure of
/// its own transport, which it keeps as the status' source.
fn no_network() -> TransportError {
    TransportError::Grpc(Status::from_error(Box::new(io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "Software caused connection abort",
    ))))
}

/// A request every node fails without an answer while `offline` is set, and answers after.
fn request_over(offline: &Arc<AtomicBool>) -> ScriptedRequest {
    let offline = Arc::clone(offline);
    ScriptedRequest::new(move |_uri| {
        if offline.load(Ordering::SeqCst) {
            Err(no_network())
        } else {
            Ok(FakeResponse)
        }
    })
}

/// How long from now each node is free of its ban, longest first.
fn waits(bans: &[AddressBanInfo]) -> Vec<chrono::TimeDelta> {
    let now = chrono::Utc::now();
    let mut waits: Vec<_> = bans
        .iter()
        .map(|ban| {
            ban.banned_until
                .map_or(chrono::TimeDelta::zero(), |until| until - now)
        })
        .collect();
    waits.sort_by(|a, b| b.cmp(a));
    waits
}

#[tokio::test]
async fn should_reach_a_node_within_seconds_of_the_network_returning() {
    let offline = Arc::new(AtomicBool::new(false));
    let client = DapiClient::new(
        THIRTEEN_NODES.parse().expect("valid address list"),
        RequestSettings::default(),
    );
    client
        .execute(request_over(&offline), RequestSettings::default())
        .await
        .expect("a node answers while the network is up");

    // The network goes away, and background syncs keep asking.
    offline.store(true, Ordering::SeqCst);
    for _ in 0..20 {
        let error = client
            .execute(request_over(&offline), RequestSettings::default())
            .await
            .expect_err("no node can be reached");
        assert!(
            (error.is_unanswered() && error.can_retry()) || error.is_no_available_addresses(),
            "{error:?}"
        );
    }

    let bans = client.address_list().ban_info();
    let waits = waits(&bans);
    let retry_period = chrono::TimeDelta::from_std(RETRY_PERIOD).unwrap();
    // The first failure followed an answer, so its node is on the ladder. Nothing was heard
    // from any node after it, so no other node is.
    assert!(waits[0] > retry_period, "{bans:#?}");
    assert!(
        waits[1..].iter().all(|wait| *wait <= retry_period),
        "the client is locked out after the network returns: {bans:#?}"
    );
    assert!(bans.iter().all(|ban| ban.ban_count <= 1), "{bans:#?}");
}

#[tokio::test]
async fn should_answer_again_once_the_network_is_back() {
    let offline = Arc::new(AtomicBool::new(true));
    // With a base ban of 50 ms a node is set aside for 50 ms, where the ladder would reach
    // seconds within the ten rounds.
    let addresses: AddressList = "http://127.0.0.1:10001,http://127.0.0.1:10002"
        .parse::<AddressList>()
        .expect("valid address list")
        .into_iter()
        .fold(
            AddressList::with_settings(Duration::from_millis(50)),
            |mut list, (address, _)| {
                list.add(address);
                list
            },
        );
    let client = DapiClient::new(addresses, RequestSettings::default());

    for _ in 0..10 {
        client
            .execute(request_over(&offline), RequestSettings::default())
            .await
            .expect_err("no node can be reached");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    offline.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(60)).await;

    client
        .execute(request_over(&offline), RequestSettings::default())
        .await
        .expect("a node must be asked again once the pause has passed");
}

#[tokio::test]
async fn should_keep_a_node_that_gives_no_answer_banned_while_another_node_answers() {
    let down: Uri = "http://127.0.0.1:10001".parse().unwrap();
    let down_node = down.clone();
    let went_down = Arc::new(AtomicBool::new(false));
    let is_down = Arc::clone(&went_down);
    let request = ScriptedRequest::new(move |uri| {
        if uri == down_node && is_down.load(Ordering::SeqCst) {
            Err(no_network())
        } else {
            Ok(FakeResponse)
        }
    });
    let addresses: AddressList = "http://127.0.0.1:10001,http://127.0.0.1:10002"
        .parse()
        .expect("valid address list");
    let client = DapiClient::new(addresses, RequestSettings::default());

    // Both nodes answer, then one goes down.
    for _ in 0..2 {
        client
            .execute(request.clone(), RequestSettings::default())
            .await
            .expect("both nodes answer");
    }
    request.hit_uris.lock().unwrap().clear();
    went_down.store(true, Ordering::SeqCst);

    for _ in 0..4 {
        client
            .execute(request.clone(), RequestSettings::default())
            .await
            .expect("the other node answers");
    }

    let attempts_on_the_down_node = request
        .hit_uris
        .lock()
        .unwrap()
        .iter()
        .filter(|uri| **uri == down)
        .count();
    assert_eq!(
        attempts_on_the_down_node, 1,
        "a node that is down is asked once and then left alone"
    );
    let bans = client.address_list().ban_info();
    let ban = bans
        .iter()
        .find(|ban| ban.uri == down.to_string())
        .expect("the down node is listed");
    assert!(ban.banned, "{ban:?}");
    let left = ban.banned_until.expect("banned until") - chrono::Utc::now();
    assert!(
        left > chrono::TimeDelta::seconds(50),
        "a node that is down keeps its ban of a minute: {left}"
    );
}

#[tokio::test]
async fn should_keep_every_node_banned_for_a_failure_the_node_answered_with() {
    let request = ScriptedRequest::new(|_uri| {
        Err(TransportError::Grpc(Status::internal(
            "the node itself failed",
        )))
    });
    let addresses: AddressList = "http://127.0.0.1:10001,http://127.0.0.1:10002"
        .parse()
        .expect("valid address list");
    let client = DapiClient::new(addresses, RequestSettings::default());

    for _ in 0..3 {
        client
            .execute(request.clone(), RequestSettings::default())
            .await
            .expect_err("every node fails");
    }

    assert_eq!(
        request.hit_uris.lock().unwrap().len(),
        2,
        "each node is asked once, and no request reaches a banned node"
    );
    let bans = client.address_list().ban_info();
    assert!(
        waits(&bans)
            .iter()
            .all(|wait| *wait > chrono::TimeDelta::seconds(50)),
        "nodes that answered with a failure keep their ban of a minute: {bans:#?}"
    );
}

/// An answer the request is not retried for, such as "not found", still shows that the
/// client's network reached a node: the next node that gives no answer failed alone.
#[tokio::test]
async fn should_count_an_answer_the_request_is_not_retried_for_as_an_answer() {
    let silent: Arc<std::sync::Mutex<Option<Uri>>> = Default::default();
    let goes_silent = Arc::clone(&silent);
    let request = ScriptedRequest::new(move |uri| {
        if goes_silent.lock().unwrap().as_ref() == Some(&uri) {
            Err(no_network())
        } else {
            Err(TransportError::Grpc(Status::not_found("no such identity")))
        }
    });
    let addresses: AddressList = "http://127.0.0.1:10001,http://127.0.0.1:10002"
        .parse()
        .expect("valid address list");
    let client = DapiClient::new(addresses, RequestSettings::default());

    let answered = client
        .execute(request.clone(), RequestSettings::default())
        .await
        .expect_err("the node answers that it has no such identity");
    assert!(
        !answered.can_retry() && !answered.is_unanswered(),
        "{answered:?}"
    );
    let answering = answered.address.expect("the node that answered");

    // The other node is asked next, and gives no answer.
    let other = client
        .address_list()
        .get_live_addresses()
        .into_iter()
        .find(|address| *address != answering)
        .expect("the other node");
    *silent.lock().unwrap() = Some(other.uri().clone());
    client
        .execute(request, RequestSettings::default())
        .await
        .expect_err("one node gives no answer and the other has no such identity");

    let bans = client.address_list().ban_info();
    let ban = bans
        .iter()
        .find(|ban| ban.uri == other.to_string())
        .expect("the silent node is listed");
    let left = ban.banned_until.expect("banned") - chrono::Utc::now();
    assert!(
        left > chrono::TimeDelta::seconds(50),
        "the node that alone gave no answer is banned for a minute: {bans:#?}"
    );
}

/// The failure tonic itself reports for a node nothing listens on. No network is needed: the
/// connection to a closed loopback port is refused at once.
#[tokio::test]
async fn should_read_a_refused_connection_as_unanswered() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind a loopback port")
        .local_addr()
        .expect("local address")
        .port();
    let client = DapiClient::new(
        format!("http://127.0.0.1:{port}")
            .parse()
            .expect("valid address list"),
        RequestSettings {
            retries: Some(0),
            ..RequestSettings::default()
        },
    );
    let request = GetStatusRequest {
        version: Some(get_status_request::Version::V0(
            get_status_request::GetStatusRequestV0 {},
        )),
    };

    let error = client
        .execute(request, RequestSettings::default())
        .await
        .expect_err("nothing listens on the port");

    assert!(error.is_unanswered(), "{error:?}");
    assert!(error.can_retry(), "{error:?}");
    // No node has answered this client, so the node is only set aside.
    let bans = client.address_list().ban_info();
    assert!(bans[0].banned, "{bans:#?}");
    assert!(
        waits(&bans)[0] <= chrono::TimeDelta::from_std(RETRY_PERIOD).unwrap(),
        "{bans:#?}"
    );
}

/// What a node does with a request once it has the request's headers.
#[derive(Clone, Copy)]
enum Node {
    /// Answers with a gRPC status of its own.
    Refuses,
    /// Sends the response headers, then loses the connection.
    DropsTheConnection,
}

/// A gRPC client whose channel runs over an in-memory stream to an HTTP/2 server that treats
/// its first request as `node` says. No network is needed.
fn client_of(node: Node) -> PlatformGrpcClient {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let mut connection = h2::server::handshake(server_io)
            .await
            .expect("h2 handshake");
        let (_request, mut respond) = connection
            .accept()
            .await
            .expect("a request")
            .expect("accept request");
        let response = http::Response::builder()
            .status(200)
            .header("content-type", "application/grpc");
        match node {
            Node::Refuses => {
                let refusal = response
                    .header("grpc-status", "13")
                    .header("grpc-message", "the node itself failed")
                    .body(())
                    .expect("response headers");
                respond
                    .send_response(refusal, true)
                    .expect("send the refusal");
                // Keep the connection up until the client has read the answer.
                while connection.accept().await.is_some() {}
            }
            Node::DropsTheConnection => {
                let headers = response.body(()).expect("response headers");
                let _body = respond
                    .send_response(headers, false)
                    .expect("send response headers");
                // Let the headers leave, then drop the connection with the body unsent.
                let _ = tokio::time::timeout(Duration::from_millis(50), connection.accept()).await;
            }
        }
    });

    let mut io = Some(client_io);
    let channel: Channel = Endpoint::from_static("http://node.in-memory")
        .connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
            let io = io.take();
            async move {
                io.map(TokioIo::new)
                    .ok_or_else(|| io::Error::other("the in-memory stream is single-use"))
            }
        }));
    PlatformGrpcClient::new(channel)
}

async fn status_from(node: Node) -> Status {
    let request = GetStatusRequest {
        version: Some(get_status_request::Version::V0(
            get_status_request::GetStatusRequestV0 {},
        )),
    };
    client_of(node)
        .get_status(request)
        .await
        .expect_err("the node does not serve the request")
}

/// Through tonic and hyper themselves: a status the node sent is an answer, and a
/// connection lost while the response arrived is not.
#[tokio::test]
async fn should_tell_a_lost_connection_from_a_status_the_node_sent() {
    let refused = status_from(Node::Refuses).await;
    assert_eq!(refused.code(), Code::Internal, "{refused:?}");
    assert!(!refused.is_unanswered(), "{refused:?}");

    let lost = status_from(Node::DropsTheConnection).await;
    assert!(lost.is_unanswered(), "{lost:?}");
    assert!(lost.can_retry(), "{lost:?}");
}
