//! Serves an application to Tenderdash over its socket protocol.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use platform_consensus::proto::abci::{
    request, response, CheckTxType, Request, Response, ResponseCheckTx, ResponseEcho,
    ResponseException, ResponseFlush, ResponseInfo, ResponseListSnapshots,
    ResponseLoadSnapshotChunk, ResponseQuery,
};
use platform_consensus_node::{Application, SnapshotSource};
use prost::Message;

use super::parts::lock;
use super::snapshots::Snapshots;

const MAX_MESSAGE: usize = 104_857_600;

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
        let request = read(&mut reader)?;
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

fn read(reader: &mut impl Read) -> io::Result<Request> {
    let mut length = 0_usize;
    for shift in (0..).step_by(7) {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        length |= usize::from(byte[0] & 0x7f) << shift;
        if byte[0] < 0x80 {
            break;
        }
        if shift > 28 {
            return Err(io::Error::other("an odd length"));
        }
    }
    if length > MAX_MESSAGE {
        return Err(io::Error::other("a request is too long"));
    }
    let mut encoded = vec![0; length];
    reader.read_exact(&mut encoded)?;
    Request::decode(encoded.as_slice()).map_err(io::Error::other)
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
