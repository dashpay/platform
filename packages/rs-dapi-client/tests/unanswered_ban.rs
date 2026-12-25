//! A client that loses its own network gets no answer from any node. Each failed attempt
//! used to ban its node on the exponential ladder, and an app's background requests keep
//! failing for as long as the network is away, so every node ended up banned for minutes
//! after the network was back.
//!
//! An attempt without an answer is held against its node only when the attempt before it,
//! on any node, got an answer. Otherwise the node is set aside for a few seconds. A node
//! that fails while others answer stays on the ladder, and so does a node whose failure was
//! its own answer.

mod common;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{FakeResponse, ScriptedRequest};
use dapi_grpc::platform::v0::{get_status_request, GetStatusRequest};
use dapi_grpc::tonic::Status;
use rs_dapi_client::transport::TransportError;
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
