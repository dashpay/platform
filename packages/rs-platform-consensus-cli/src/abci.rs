//! Calls an application over Tenderdash's socket protocol.

use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use platform_consensus::proto::abci::{
    request, response, CheckTxType, Request, RequestApplySnapshotChunk, RequestCheckTx,
    RequestExtendVote, RequestFinalizeBlock, RequestFlush, RequestInfo, RequestInitChain,
    RequestListSnapshots, RequestLoadSnapshotChunk, RequestOfferSnapshot, RequestPrepareProposal,
    RequestProcessProposal, RequestQuery, RequestVerifyVoteExtension, Response,
    ResponseApplySnapshotChunk, ResponseCheckTx, ResponseExtendVote, ResponseFinalizeBlock,
    ResponseInfo, ResponseInitChain, ResponseOfferSnapshot, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseQuery, ResponseVerifyVoteExtension, Snapshot,
};
use platform_consensus_node::{AppInfo, Application, Checker, SnapshotSource};
use platform_consensus_rpc::Queries;
use prost::Message;

/// The largest message.
const MAX_FRAME: usize = 104_857_600;
/// How long to wait for the application to listen.
const PATIENCE: Duration = Duration::from_secs(60);
/// The versions of the calls and of the blocks that Tenderdash v2.0.0 has.
const ABCI_VERSION: &str = "1.5.0";
const BLOCK_VERSION: u64 = 14;
const P2P_VERSION: u64 = 11;

/// Reads a message with its length before it.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Vec<u8>> {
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
    if length > MAX_FRAME {
        return Err(io::Error::other("a message is too long"));
    }
    let mut encoded = vec![0; length];
    reader.read_exact(&mut encoded)?;
    Ok(encoded)
}

/// Makes a call and takes the answer to it.
macro_rules! call {
    ($connection:expr, $name:ident, $request:expr) => {
        match $connection.call(request::Value::$name($request))? {
            response::Value::$name(answer) => Ok(answer),
            _ => Err("the application answers another call".to_string()),
        }
    };
}

trait Stream: Read + Write + Send {}

impl<T: Read + Write + Send> Stream for T {}

/// One connection to an application. It answers one call after the other.
struct Connection(BufReader<Box<dyn Stream>>);

impl Connection {
    /// Connects to `tcp://<host>:<port>` or `unix://<path>`, and waits until something listens
    /// there.
    fn open(address: &str) -> io::Result<Self> {
        let start = Instant::now();
        loop {
            let stream = match address.strip_prefix("unix://") {
                Some(path) => UnixStream::connect(path).map(|stream| Box::new(stream) as Box<_>),
                None => {
                    let host = address.strip_prefix("tcp://").unwrap_or(address);
                    TcpStream::connect(host).and_then(|stream| {
                        stream.set_nodelay(true)?;
                        Ok(Box::new(stream) as Box<dyn Stream>)
                    })
                }
            };
            match stream {
                Ok(stream) => return Ok(Self(BufReader::new(stream))),
                Err(error) if start.elapsed() > PATIENCE => return Err(error),
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn receive(&mut self) -> io::Result<Option<response::Value>> {
        let frame = read_frame(&mut self.0)?;
        let response = Response::decode(frame.as_slice()).map_err(io::Error::other)?;
        Ok(response.value)
    }

    fn exchange(&mut self, call: request::Value) -> io::Result<Option<response::Value>> {
        let mut frames = Request { value: Some(call) }.encode_length_delimited_to_vec();
        // Without this the application may keep its answer.
        let flush = request::Value::Flush(RequestFlush {});
        frames.extend(Request { value: Some(flush) }.encode_length_delimited_to_vec());
        let stream = self.0.get_mut();
        stream.write_all(&frames)?;
        stream.flush()?;
        let answer = self.receive()?;
        match self.receive()? {
            Some(response::Value::Flush(_)) => Ok(answer),
            _ => Err(io::Error::other(
                "the application's answers are out of order",
            )),
        }
    }

    fn call(&mut self, call: request::Value) -> Result<response::Value, String> {
        match self.exchange(call).map_err(|error| error.to_string())? {
            Some(response::Value::Exception(exception)) => Err(exception.error),
            Some(answer) => Ok(answer),
            None => Err("the application's answer is empty".to_string()),
        }
    }

    fn info(&mut self) -> Result<ResponseInfo, String> {
        let request = RequestInfo {
            version: "2.0.0".to_string(),
            block_version: BLOCK_VERSION,
            p2p_version: P2P_VERSION,
            abci_version: ABCI_VERSION.to_string(),
        };
        call!(self, Info, request)
    }
}

/// The application behind a socket, for what belongs to blocks.
pub struct SocketApp(Connection);

impl SocketApp {
    /// Connects to an application at `tcp://<host>:<port>` or `unix://<path>`.
    pub fn open(address: &str) -> io::Result<Self> {
        Connection::open(address).map(Self)
    }
}

impl Application for SocketApp {
    fn info(&mut self) -> Result<AppInfo, String> {
        let info = self.0.info()?;
        Ok(AppInfo {
            height: info.last_block_height,
            app_hash: info.last_block_app_hash,
            app_version: info.app_version,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        call!(self.0, InitChain, request)
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        call!(self.0, PrepareProposal, request)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        call!(self.0, ProcessProposal, request)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        call!(self.0, ExtendVote, request)
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        call!(self.0, VerifyVoteExtension, request)
    }

    fn offer_snapshot(
        &mut self,
        request: RequestOfferSnapshot,
    ) -> Result<ResponseOfferSnapshot, String> {
        call!(self.0, OfferSnapshot, request)
    }

    fn apply_snapshot_chunk(
        &mut self,
        request: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        call!(self.0, ApplySnapshotChunk, request)
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        call!(self.0, FinalizeBlock, request)
    }
}

/// The application behind a socket, for what many may ask at any time.
pub struct SharedApp(Mutex<Connection>);

impl SharedApp {
    /// Connects to an application at `tcp://<host>:<port>` or `unix://<path>`.
    pub fn open(address: &str) -> io::Result<Self> {
        Connection::open(address).map(|connection| Self(Mutex::new(connection)))
    }

    /// What the application says about itself.
    pub fn info(&self) -> Result<ResponseInfo, String> {
        self.lock().info()
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Checker for SharedApp {
    fn check(&self, transaction: &[u8], is_again: bool) -> Result<ResponseCheckTx, String> {
        let kind = match is_again {
            true => CheckTxType::Recheck,
            false => CheckTxType::New,
        };
        let request = RequestCheckTx {
            tx: transaction.to_vec(),
            r#type: kind.into(),
        };
        call!(self.lock(), CheckTx, request)
    }
}

impl SnapshotSource for SharedApp {
    fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        let answer = call!(self.lock(), ListSnapshots, RequestListSnapshots {});
        answer.map(|answer| answer.snapshots)
    }

    fn chunk(&self, height: u64, version: u32, id: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let request = RequestLoadSnapshotChunk {
            height,
            version,
            chunk_id: id.to_vec(),
        };
        let answer = call!(self.lock(), LoadSnapshotChunk, request);
        answer.map(|answer| Some(answer.chunk).filter(|chunk| !chunk.is_empty()))
    }
}

impl Queries for SharedApp {
    fn query(&self, request: RequestQuery) -> Result<ResponseQuery, String> {
        call!(self.lock(), Query, request)
    }
}
