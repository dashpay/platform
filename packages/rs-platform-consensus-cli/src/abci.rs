//! Calls an application over Tenderdash's socket protocol.

use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use platform_consensus::machine::Witnessed;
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
use platform_consensus_p2p::P2P_VERSION;
use platform_consensus_rpc::Queries;
use prost::Message;

use crate::program::{BLOCK_VERSION, VERSION};

/// The largest message.
const MAX_FRAME: usize = 104_857_600;
/// How long to wait for the application to listen.
const PATIENCE: Duration = Duration::from_secs(60);
/// The version of the calls that this version of Tenderdash has.
const ABCI_VERSION: &str = "2.0.0";
/// The version of applications that know no witnesses. They work as long as the chain has none.
const OLDER_ABCI_VERSION: &str = "1.5.0";

/// Reads a message with its length before it.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut length = 0_u64;
    for shift in (0..).step_by(7) {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        length |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] < 0x80 {
            break;
        }
        if shift > 28 {
            return Err(io::Error::other("an odd length"));
        }
    }
    let length = usize::try_from(length).unwrap_or(usize::MAX);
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
            _ => Err(Failure::Broken(
                "the application answers another call".to_string(),
            )),
        }
    };
}

trait Stream: Read + Write + Send {}

impl<T: Read + Write + Send> Stream for T {}

/// Why there is no answer.
enum Failure {
    /// The application does not want to give one.
    Refused(String),
    /// The connection is of no use any more.
    Broken(String),
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused(error) | Failure::Broken(error) => error,
        }
    }
}

/// One connection to an application. It answers one call after the other.
struct Connection(BufReader<Box<dyn Stream>>);

impl Connection {
    /// Connects to `tcp://<host>:<port>` or `unix://<path>` once something listens there.
    fn wait_for(address: &str, answer_time: Option<Duration>) -> io::Result<Self> {
        let start = Instant::now();
        loop {
            match Self::open(address, answer_time) {
                Err(_) if start.elapsed() < PATIENCE => thread::sleep(Duration::from_millis(100)),
                result => return result,
            }
        }
    }

    fn open(address: &str, answer_time: Option<Duration>) -> io::Result<Self> {
        let stream: Box<dyn Stream> = match address.strip_prefix("unix://") {
            Some(path) => {
                let stream = UnixStream::connect(path)?;
                stream.set_read_timeout(answer_time)?;
                stream.set_write_timeout(answer_time)?;
                Box::new(stream)
            }
            None => {
                let host = address.strip_prefix("tcp://").unwrap_or(address);
                let stream = TcpStream::connect(host)?;
                stream.set_nodelay(true)?;
                stream.set_read_timeout(answer_time)?;
                stream.set_write_timeout(answer_time)?;
                Box::new(stream)
            }
        };
        Ok(Self(BufReader::new(stream)))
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

    fn call(&mut self, call: request::Value) -> Result<response::Value, Failure> {
        let answer = self.exchange(call);
        match answer.map_err(|error| Failure::Broken(error.to_string()))? {
            Some(response::Value::Exception(exception)) => Err(Failure::Refused(exception.error)),
            Some(answer) => Ok(answer),
            None => Err(Failure::Broken(
                "the application's answer is empty".to_string(),
            )),
        }
    }

    fn info(&mut self) -> Result<ResponseInfo, Failure> {
        // An application refuses a version of the calls that it does not have.
        match self.info_for(ABCI_VERSION) {
            Err(Failure::Refused(_)) => self.info_for(OLDER_ABCI_VERSION),
            result => result,
        }
    }

    fn info_for(&mut self, abci_version: &str) -> Result<ResponseInfo, Failure> {
        let request = RequestInfo {
            version: VERSION.to_string(),
            block_version: BLOCK_VERSION,
            p2p_version: P2P_VERSION,
            abci_version: abci_version.to_string(),
        };
        call!(self, Info, request)
    }
}

/// The application behind a socket, for what belongs to blocks.
pub struct SocketApp(Connection);

impl SocketApp {
    /// Connects to an application at `tcp://<host>:<port>` or `unix://<path>`.
    pub fn open(address: &str) -> io::Result<Self> {
        // Nobody can tell how long a block takes.
        Connection::wait_for(address, None).map(Self)
    }
}

impl Application for SocketApp {
    fn info(&mut self) -> Result<AppInfo, String> {
        let info = self.0.info()?;
        Ok(AppInfo {
            height: info.last_block_height,
            app_hash: info.last_block_app_hash,
            app_version: info.app_version,
            seed_required: info.last_block_seed_required,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        Ok(call!(self.0, InitChain, request)?)
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        Ok(call!(self.0, PrepareProposal, request)?)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        Ok(call!(self.0, ProcessProposal, request)?)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        Ok(call!(self.0, ExtendVote, request)?)
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        Ok(call!(self.0, VerifyVoteExtension, request)?)
    }

    fn offer_snapshot(
        &mut self,
        request: RequestOfferSnapshot,
    ) -> Result<ResponseOfferSnapshot, String> {
        Ok(call!(self.0, OfferSnapshot, request)?)
    }

    fn apply_snapshot_chunk(
        &mut self,
        request: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        Ok(call!(self.0, ApplySnapshotChunk, request)?)
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        Ok(call!(self.0, FinalizeBlock, request)?)
    }
}

/// How long the application has to answer what is not about a block.
const ANSWER_TIME: Duration = Duration::from_secs(60);

/// The application behind a socket, for what many may ask at any time.
pub struct SharedApp {
    address: String,
    /// It is gone after a failure, as nobody can tell what comes next on it.
    connection: Mutex<Option<Connection>>,
}

impl SharedApp {
    /// Connects to an application at `tcp://<host>:<port>` or `unix://<path>`.
    pub fn open(address: &str) -> io::Result<Self> {
        let connection = Connection::wait_for(address, Some(ANSWER_TIME))?;
        Ok(Self {
            address: address.to_string(),
            connection: Mutex::new(Some(connection)),
        })
    }

    /// What the application says about itself.
    pub fn info(&self) -> Result<ResponseInfo, String> {
        self.ask(Connection::info)
    }

    fn ask<T>(&self, ask: impl FnOnce(&mut Connection) -> Result<T, Failure>) -> Result<T, String> {
        let mut place = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut connection = match place.take() {
            Some(connection) => connection,
            None => Connection::open(&self.address, Some(ANSWER_TIME))
                .map_err(|error| error.to_string())?,
        };
        let answer = ask(&mut connection);
        if !matches!(answer, Err(Failure::Broken(_))) {
            *place = Some(connection);
        }
        Ok(answer?)
    }
}

impl Checker for SharedApp {
    fn check(&self, offered: &Witnessed, is_again: bool) -> Result<ResponseCheckTx, String> {
        let kind = match is_again {
            true => CheckTxType::Recheck,
            false => CheckTxType::New,
        };
        let request = RequestCheckTx {
            tx: offered.transaction.clone(),
            r#type: kind.into(),
            witness: offered.witness.clone(),
        };
        self.ask(|connection| call!(connection, CheckTx, request))
    }
}

impl SnapshotSource for SharedApp {
    fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        let answer =
            self.ask(|connection| call!(connection, ListSnapshots, RequestListSnapshots {}));
        answer.map(|answer| answer.snapshots)
    }

    fn chunk(&self, height: u64, version: u32, id: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let request = RequestLoadSnapshotChunk {
            height,
            version,
            chunk_id: id.to_vec(),
        };
        let answer = self.ask(|connection| call!(connection, LoadSnapshotChunk, request));
        answer.map(|answer| Some(answer.chunk).filter(|chunk| !chunk.is_empty()))
    }
}

impl Queries for SharedApp {
    fn query(&self, request: RequestQuery) -> Result<ResponseQuery, String> {
        self.ask(|connection| call!(connection, Query, request))
    }
}
