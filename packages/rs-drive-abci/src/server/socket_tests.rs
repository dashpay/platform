use super::consensus_server_builder;
use crate::abci::app::{ConsensusAbciApplication, FullAbciApplication};
use crate::abci::config::AbciConfig;
use crate::test::helpers::setup::TestPlatformBuilder;
use prost::{encode_length_delimiter, Message};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tenderdash_abci::proto::abci::{
    request, response, Request, RequestInfo, RequestPrepareProposal, RequestProcessProposal,
    Response, ResponseException, ResponsePrepareProposal, ResponseProcessProposal, TxRecord,
};
use tenderdash_abci::proto::ABCI_VERSION;
use tenderdash_abci::{Application, Error};

// Exercise framing independently of execution. The combined block and sidecar
// limit is 99 MiB. The messages also carry protobuf tags and lengths.
const BLOCK: usize = 98 * 1024 * 1024;
const SIDECAR: usize = 1024 * 1024;
struct SocketApp;
impl Application for SocketApp {
    fn process_proposal(
        &self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, ResponseException> {
        assert_eq!(request.txs[0].len(), BLOCK);
        assert_eq!(request.witnesses[0].len(), SIDECAR);
        Ok(ResponseProcessProposal {
            app_hash: vec![42; 32],
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &self,
        _: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, ResponseException> {
        Ok(ResponsePrepareProposal {
            tx_records: vec![TxRecord {
                tx: vec![1; BLOCK],
                witness: vec![2; SIDECAR],
                ..Default::default()
            }],
            ..Default::default()
        })
    }
}

fn exchange(stream: &mut UnixStream, value: request::Value) -> response::Value {
    let frame = Request { value: Some(value) }.encode_length_delimited_to_vec();
    stream.write_all(&frame).unwrap();
    drop(frame);
    let mut prefix = vec![];
    loop {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        prefix.push(byte[0]);
        if byte[0] < 128 {
            break;
        }
        assert!(prefix.len() < 10);
    }
    let mut body = vec![0; prost::decode_length_delimiter(&prefix[..]).unwrap()];
    stream.read_exact(&mut body).unwrap();
    Response::decode(&body[..]).unwrap().value.unwrap()
}

#[test]
fn should_carry_limit_proposals_over_the_consensus_socket_and_close_on_oversize() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("abci.sock");
    let config = AbciConfig {
        // Below the library default so ignoring the override fails the EOF check.
        consensus_max_message_size: BLOCK + SIDECAR + 1024,
        consensus_bind_address: format!("unix://{}", path.display()),
        ..Default::default()
    };
    let limit = config.consensus_max_message_size;
    let server = consensus_server_builder(SocketApp, &config)
        .build()
        .unwrap();
    let client = std::thread::spawn(move || {
        let mut stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let result = exchange(
            &mut stream,
            request::Value::ProcessProposal(RequestProcessProposal {
                txs: vec![vec![1; BLOCK]],
                witnesses: vec![vec![2; SIDECAR]],
                ..Default::default()
            }),
        );
        let response::Value::ProcessProposal(processed) = result else {
            panic!("expected process response")
        };
        assert_eq!(processed.app_hash, vec![42; 32]);
        let result = exchange(
            &mut stream,
            request::Value::PrepareProposal(Default::default()),
        );
        let response::Value::PrepareProposal(prepared) = result else {
            panic!("expected prepare response")
        };
        assert_eq!(prepared.tx_records[0].tx.len(), BLOCK);
        assert_eq!(prepared.tx_records[0].witness.len(), SIDECAR);
        let mut prefix = vec![];
        encode_length_delimiter(limit + 1, &mut prefix).unwrap();
        stream.write_all(&prefix).unwrap();
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
    match server.next_client() {
        Ok(()) | Err(Error::Cancelled()) => {}
        Err(error) => panic!("unexpected consensus socket error: {error}"),
    }
    client.join().unwrap();
}

/// Serves `app` on a socket, sends it `requests` and then `info` on one connection, and returns
/// the responses to `requests`.
fn responses_before_info<A: Application>(
    app: A,
    requests: Vec<request::Value>,
) -> Vec<response::Value> {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("abci.sock");
    let config = AbciConfig {
        consensus_bind_address: format!("unix://{}", path.display()),
        ..Default::default()
    };
    let server = consensus_server_builder(app, &config).build().unwrap();
    let client = std::thread::spawn(move || {
        let mut stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let responses = requests
            .into_iter()
            .map(|request| exchange(&mut stream, request))
            .collect();
        let info = exchange(
            &mut stream,
            request::Value::Info(RequestInfo {
                abci_version: ABCI_VERSION.to_string(),
                ..Default::default()
            }),
        );
        assert!(matches!(info, response::Value::Info(_)), "{info:?}");
        responses
    });
    // The client hangs up when it has its answers, which the server may report as a
    // cancellation. An answer that is missing or wrong still fails in the client.
    match server.next_client() {
        Ok(()) | Err(Error::Cancelled()) => {}
        Err(error) => panic!("unexpected consensus socket error: {error}"),
    }
    client.join().unwrap()
}

#[test]
fn should_answer_unsupported_methods_with_an_error_code() {
    let platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc();
    // `HandlerErrorCode::Unimplemented`
    let unimplemented = 12;

    let responses = responses_before_info(
        ConsensusAbciApplication::new(&platform.platform),
        vec![
            request::Value::Query(Default::default()),
            request::Value::CheckTx(Default::default()),
        ],
    );
    let [response::Value::Query(query), response::Value::CheckTx(check_tx)] = &responses[..] else {
        panic!("expected a query and a check tx response, got {responses:?}")
    };
    assert_eq!(query.code, unimplemented);
    assert!(query.log.contains("not supported"), "{}", query.log);
    assert_eq!(check_tx.code, unimplemented);

    let responses = responses_before_info(
        FullAbciApplication::new(&platform.platform),
        vec![request::Value::Query(Default::default())],
    );
    let [response::Value::Query(query)] = &responses[..] else {
        panic!("expected a query response, got {responses:?}")
    };
    assert_eq!(query.code, unimplemented);
    assert!(query.log.contains("not supported"), "{}", query.log);
}
