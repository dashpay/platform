//! A request every node refuses is the caller's mistake, not a node's: the client must
//! neither ban the node that refused it nor send it on to the next one. A client that did
//! both banned every node in a few calls with an empty id list.

mod common;

use common::ScriptedRequest;
use dapi_grpc::platform::v0::get_addresses_public_keys_request::{
    self, GetAddressesPublicKeysRequestV0,
};
use dapi_grpc::platform::v0::get_data_contracts_request::{self, GetDataContractsRequestV0};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, GetAddressesPublicKeysRequest, GetDataContractsRequest,
    GetEpochsInfoRequest, GetIdentityKeysRequest, GetStatusRequest,
};
use dapi_grpc::tonic::{Code, Status};
use rs_dapi_client::transport::{older_query_version_refusal, TransportError, TransportRequest};
use rs_dapi_client::{
    Address, AddressList, CanRetry, DapiClient, DapiClientError, DapiRequestExecutor,
    RequestSettings,
};

fn two_nodes() -> AddressList {
    "http://127.0.0.1:10011,http://127.0.0.1:10012"
        .parse()
        .expect("valid address list")
}

fn banning() -> RequestSettings {
    RequestSettings {
        ban_failed_address: Some(true),
        ..RequestSettings::default()
    }
}

/// Asserts the status reached the caller unchanged, from one node, and banned none.
async fn assert_refused_by_one_node_without_a_ban(status: Status) {
    let code = status.code();
    let message = status.message().to_string();
    let reply = message.clone();
    let request = ScriptedRequest::new(move |_uri| {
        Err(TransportError::Grpc(Status::new(code, reply.clone())))
    });
    let client = DapiClient::new(two_nodes(), RequestSettings::default());

    let error = client
        .execute(request.clone(), banning())
        .await
        .expect_err("the node refused the request");

    assert_eq!(
        request.hit_uris.lock().unwrap().len(),
        1,
        "{message}: the request must not be sent to another node"
    );
    assert!(!error.can_retry(), "{message}: the refusal is final");
    match error.inner {
        DapiClientError::Transport(TransportError::Grpc(returned)) => {
            assert_eq!(returned.code(), code);
            assert_eq!(returned.message(), message);
        }
        other => panic!("{message}: expected the node's status, got {other:?}"),
    }
    let refusing_node = error.address.expect("the refusing node is known");
    assert!(
        !client.address_list().is_banned(&refusing_node),
        "{message}: the refusing node must not be banned"
    );
    assert!(
        client
            .address_list()
            .get_live_addresses()
            .contains(&refusing_node),
        "{message}: the refusing node must stay reachable"
    );
}

#[tokio::test]
async fn should_neither_ban_nor_retry_a_node_that_answers_invalid_argument() {
    assert_refused_by_one_node_without_a_ban(Status::invalid_argument(
        "ids must contain at least one identifier",
    ))
    .await;
}

/// Older nodes answer some refusals with UNKNOWN or INTERNAL; these are the messages they
/// send for an empty id list or a limit of 0.
#[tokio::test]
async fn should_neither_ban_nor_retry_an_older_node_that_refuses_the_request() {
    for status in [
        Status::internal(
            "query: storage: query: query invalid limit error: limit greater than max limit 100",
        ),
        Status::unknown(
            "drive error: query: no query items error: We did not ask for the votes of any \
             validators",
        ),
        Status::internal(
            "query: storage: grovedb: invalid query: proved path queries can not be for limit 0",
        ),
        Status::unknown(
            "drive error: grovedb: invalid query: proved path queries can not be for limit 0",
        ),
    ] {
        assert_refused_by_one_node_without_a_ban(status).await;
    }
}

/// A node that has dropped a query version is in step with a network that moved past it,
/// as a node at protocol 15 is when it refuses history request V0. It must stay reachable,
/// so the caller can ask it for the network's version and send the newer request.
#[tokio::test]
async fn should_neither_ban_nor_retry_a_node_that_refuses_an_older_query_version() {
    assert_refused_by_one_node_without_a_ban(Status::unknown(
        "unsupported version for query: document_history, currently supporting versions 1 to \
         1 on platform protocol 15, given 0",
    ))
    .await;
}

/// A node that does not serve a newer query version yet is behind the network: another
/// node may serve it.
#[test]
fn should_retry_elsewhere_when_a_node_refuses_a_newer_query_version() {
    assert!(Status::unknown(
        "unsupported version for query: document_history, currently supporting versions 0 to \
         0 on platform protocol 14, given 1",
    )
    .can_retry());
}

/// Only the whole message Drive writes is read as that refusal: one that resembles it says
/// nothing about the network, and the request moves to the next node.
#[test]
fn should_retry_elsewhere_for_a_message_that_only_resembles_the_refusal() {
    let refusal = "unsupported version for query: document_history, currently supporting \
                   versions 1 to 1 on platform protocol 15, given 0";
    assert!(older_query_version_refusal(&Status::unknown(refusal)).is_some());
    for status in [
        Status::unknown("unsupported version for query: document_history"),
        Status::unknown(format!("storage: {refusal}")),
        Status::internal(refusal),
        Status::unknown(
            "unsupported version for query: document_history, currently supporting versions 1 \
             to 1, given 0",
        ),
        Status::unknown(
            "unsupported version for query: document_history, currently supporting versions 2 \
             to 1 on platform protocol 15, given 0",
        ),
        Status::unknown(
            "unsupported version for query: , currently supporting versions 1 to 1 on platform \
             protocol 15, given 0",
        ),
        Status::unknown(format!("{refusal} or so")),
    ] {
        assert!(older_query_version_refusal(&status).is_none(), "{status}");
        assert!(status.can_retry(), "{status}");
    }
}

/// Only a refusal of the request is final: a fault inside the node still bans it and moves
/// the request to the next node.
#[tokio::test]
async fn should_still_ban_and_retry_a_node_that_fails_on_its_own() {
    let request = ScriptedRequest::new(|_uri| {
        Err(TransportError::Grpc(Status::internal(
            "query: storage: grovedb: corrupted data",
        )))
    });
    let client = DapiClient::new(two_nodes(), RequestSettings::default());

    let error = client
        .execute(request.clone(), banning())
        .await
        .expect_err("every node failed");

    let hit = request.hit_uris.lock().unwrap().clone();
    assert_eq!(hit.len(), 2, "the request moves to the next node");
    for uri in hit {
        let address = Address::try_from(uri).expect("valid address");
        assert!(client.address_list().is_banned(&address));
    }
    assert!(matches!(
        error.inner,
        DapiClientError::NoAvailableAddressesToRetry(_)
    ));
}

/// A proof of nothing is refused without a node: no node is asked, so none can answer it
/// with an error, or a proof the client cannot verify, that gets it banned.
#[tokio::test]
async fn should_refuse_a_request_that_names_nothing_without_sending_it() {
    let client = DapiClient::new(two_nodes(), RequestSettings::default());
    let request = GetDataContractsRequest {
        version: Some(get_data_contracts_request::Version::V0(
            GetDataContractsRequestV0 {
                ids: vec![],
                prove: true,
            },
        )),
    };

    let error = client
        .execute(request, banning())
        .await
        .expect_err("an empty id list is refused");

    assert_eq!(error.retries, 0);
    assert!(error.address.is_none(), "no node was asked");
    assert!(!error.can_retry());
    match error.inner {
        DapiClientError::Transport(TransportError::Grpc(status)) => {
            assert_eq!(status.code(), Code::InvalidArgument);
            assert_eq!(
                status.message(),
                "ids must contain at least one identifier when requesting a proof"
            );
        }
        other => panic!("expected an INVALID_ARGUMENT status, got {other:?}"),
    }
    assert!(client
        .address_list()
        .ban_info()
        .iter()
        .all(|info| !info.banned));
}

/// A request that lacks its version, as a default-constructed one does, is refused without a
/// node. The node that serves queries cannot tell it from a version newer than its own, and
/// answers with a status that gets it banned and the request sent to the next node.
#[tokio::test]
async fn should_refuse_a_request_without_a_version_without_sending_it() {
    async fn assert_refused<R>(request: R)
    where
        R: TransportRequest,
    {
        let method = request.method_name();
        let client = DapiClient::new(two_nodes(), RequestSettings::default());

        let error = client
            .execute(request, banning())
            .await
            .expect_err("a request without a version is refused");

        assert_eq!(error.retries, 0, "{method}");
        assert!(error.address.is_none(), "{method}: no node was asked");
        assert!(!error.can_retry(), "{method}: the refusal is final");
        match error.inner {
            DapiClientError::Transport(TransportError::Grpc(status)) => {
                assert_eq!(status.code(), Code::InvalidArgument, "{method}");
                assert_eq!(status.message(), "missing request version", "{method}");
            }
            other => panic!("{method}: expected an INVALID_ARGUMENT status, got {other:?}"),
        }
        assert_eq!(
            client.address_list().get_live_addresses().len(),
            2,
            "{method}: both nodes must stay reachable"
        );
        assert!(
            client
                .address_list()
                .ban_info()
                .iter()
                .all(|info| !info.banned),
            "{method}: no node is banned"
        );
    }

    assert_refused(GetAddressesPublicKeysRequest::default()).await;
    assert_refused(GetDataContractsRequest { version: None }).await;
    assert_refused(GetIdentityKeysRequest::default()).await;
    assert_refused(GetEpochsInfoRequest::default()).await;
}

/// What the local refusal replaces: the status the node that serves queries answers a
/// request without a version with stays retryable, because a request that node cannot decode
/// may carry a version a newer node serves. A node that answers it is banned, and the request
/// goes on to the next.
#[tokio::test]
async fn should_ban_each_node_that_answers_a_request_it_cannot_decode() {
    let request = ScriptedRequest::new(|_uri| {
        Err(TransportError::Grpc(Status::unknown(
            "could not decode addresses public keys query",
        )))
    });
    let client = DapiClient::new(two_nodes(), RequestSettings::default());

    let error = client
        .execute(request.clone(), banning())
        .await
        .expect_err("no node decodes the request");

    assert_eq!(
        request.hit_uris.lock().unwrap().len(),
        2,
        "the request is sent on to the second node"
    );
    assert!(
        matches!(error.inner, DapiClientError::NoAvailableAddressesToRetry(_)),
        "expected both nodes used up, got {:?}",
        error.inner
    );
    assert!(client.address_list().get_live_addresses().is_empty());
    assert!(client
        .address_list()
        .ban_info()
        .iter()
        .all(|info| info.banned));
}

/// A request lacks its version only when its message declares one and none is set. A status
/// request is sent without one: version 0 has no fields, and nodes answer either way. A
/// broadcast request's message declares no version.
#[test]
fn should_lack_a_version_only_when_a_declared_version_is_not_set() {
    assert!(GetDataContractsRequest { version: None }.lacks_version());
    assert!(!GetDataContractsRequest {
        version: Some(get_data_contracts_request::Version::V0(
            GetDataContractsRequestV0 {
                ids: vec![],
                prove: false,
            },
        )),
    }
    .lacks_version());
    assert!(!GetStatusRequest::default().lacks_version());
    assert!(!BroadcastStateTransitionRequest::default().lacks_version());
}

/// Without a proof, nodes answer an empty list with an empty result, so only a proof of
/// nothing is refused.
#[test]
fn should_name_nothing_only_for_a_proof_of_an_empty_list() {
    let contracts = |ids: Vec<Vec<u8>>, prove: bool| GetDataContractsRequest {
        version: Some(get_data_contracts_request::Version::V0(
            GetDataContractsRequestV0 { ids, prove },
        )),
    };

    assert_eq!(
        contracts(vec![], true).names_nothing(),
        Some("ids must contain at least one identifier when requesting a proof")
    );
    assert_eq!(contracts(vec![], false).names_nothing(), None);
    assert_eq!(contracts(vec![vec![1; 32]], true).names_nothing(), None);
    assert_eq!(
        GetDataContractsRequest { version: None }.names_nothing(),
        None
    );
}

/// A request can declare both what makes it name nothing and the protocol version every node
/// serves it from: a request for stored address public keys names nothing when it asks a proof
/// of no address, and only nodes from protocol version 16 know its method.
#[test]
fn should_declare_both_an_empty_proof_and_the_protocol_version_of_a_public_keys_request() {
    let public_keys = |addresses: Vec<Vec<u8>>, prove: bool| GetAddressesPublicKeysRequest {
        version: Some(get_addresses_public_keys_request::Version::V0(
            GetAddressesPublicKeysRequestV0 { addresses, prove },
        )),
    };
    let address = || vec![vec![2; 33]];

    assert_eq!(
        public_keys(vec![], true).names_nothing(),
        Some("addresses must contain at least one address when requesting a proof")
    );
    assert_eq!(public_keys(vec![], false).names_nothing(), None);
    assert_eq!(public_keys(address(), true).names_nothing(), None);
    for prove in [false, true] {
        assert_eq!(
            public_keys(address(), prove).needs_protocol_version(),
            Some(16)
        );
    }
}
