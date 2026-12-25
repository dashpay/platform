//! Serves an application to Tenderdash over its socket protocol.

use std::io::{self, BufReader, BufWriter, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use platform_consensus::proto::abci::{
    request, response, CheckTxType, Request, Response, ResponseCheckTx, ResponseEcho,
    ResponseException, ResponseFlush, ResponseInfo, ResponseListSnapshots,
    ResponseLoadSnapshotChunk, ResponseQuery,
};
use platform_consensus_cli::read_frame;
use platform_consensus_node::{Application, SnapshotSource};
use prost::Message;

use super::parts::lock;
use super::snapshots::Snapshots;

type SharedApp = Arc<Mutex<Box<dyn Application>>>;

/// Serves connections until the process ends. Gives the port.
pub(super) fn serve(app: Box<dyn Application>, snapshots: Snapshots) -> io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let app: SharedApp = Arc::new(Mutex::new(app));
    let snapshots = Arc::new(snapshots);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (app, snapshots) = (app.clone(), snapshots.clone());
            // Tenderdash hangs up when it stops, which is no failure.
            thread::spawn(move || answer_all(&stream, &app, &snapshots));
        }
    });
    Ok(port)
}

fn answer_all(stream: &TcpStream, app: &SharedApp, snapshots: &Snapshots) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(stream);
    loop {
        let request = Request::decode(read_frame(&mut reader)?.as_slice());
        let request = request.map_err(io::Error::other)?;
        let is_flush = matches!(request.value, Some(request::Value::Flush(_)));
        let value = answer(request, app, snapshots).unwrap_or_else(|error| {
            eprintln!("the application fails: {error}");
            response::Value::Exception(ResponseException { error })
        });
        let response = Response { value: Some(value) };
        writer.write_all(&response.encode_length_delimited_to_vec())?;
        if is_flush || reader.buffer().is_empty() {
            writer.flush()?;
        }
    }
}

fn answer(
    request: Request,
    app: &SharedApp,
    snapshots: &Snapshots,
) -> Result<response::Value, String> {
    let mut app = lock(app);
    Ok(match request.value.ok_or("an unknown request")? {
        request::Value::Echo(echo) => response::Value::Echo(ResponseEcho {
            message: echo.message,
        }),
        request::Value::Flush(_) => response::Value::Flush(ResponseFlush {}),
        request::Value::Info(_) => {
            let info = app.info()?;
            response::Value::Info(ResponseInfo {
                app_version: info.app_version,
                last_block_height: info.height,
                last_block_app_hash: info.app_hash,
                last_block_seed_required: info.seed_required,
                ..Default::default()
            })
        }
        request::Value::InitChain(request) => response::Value::InitChain(app.init_chain(request)?),
        request::Value::Query(_) => response::Value::Query(ResponseQuery::default()),
        request::Value::CheckTx(request) => {
            // Everything is good, the first time and later.
            let _: CheckTxType = request.r#type();
            response::Value::CheckTx(ResponseCheckTx::default())
        }
        request::Value::PrepareProposal(request) => {
            response::Value::PrepareProposal(app.prepare_proposal(request)?)
        }
        request::Value::ProcessProposal(request) => {
            response::Value::ProcessProposal(app.process_proposal(request)?)
        }
        request::Value::ExtendVote(request) => {
            response::Value::ExtendVote(app.extend_vote(request)?)
        }
        request::Value::VerifyVoteExtension(request) => {
            response::Value::VerifyVoteExtension(app.verify_vote_extension(request)?)
        }
        request::Value::FinalizeBlock(request) => {
            response::Value::FinalizeBlock(app.finalize_block(request)?)
        }
        request::Value::ListSnapshots(_) => response::Value::ListSnapshots(ResponseListSnapshots {
            snapshots: snapshots.snapshots()?,
        }),
        request::Value::LoadSnapshotChunk(request) => {
            let chunk = snapshots.chunk(request.height, request.version, &request.chunk_id)?;
            response::Value::LoadSnapshotChunk(ResponseLoadSnapshotChunk {
                chunk: chunk.unwrap_or_default(),
            })
        }
        request::Value::OfferSnapshot(request) => {
            response::Value::OfferSnapshot(app.offer_snapshot(request)?)
        }
        request::Value::ApplySnapshotChunk(request) => {
            response::Value::ApplySnapshotChunk(app.apply_snapshot_chunk(request)?)
        }
    })
}
