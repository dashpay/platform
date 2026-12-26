use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::thread::sleep;
use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_STANDARD};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use crate::guard::{QuorumSigner, SignerError, SigningRequest};

/// Far more than an answer takes.
const MAX_ANSWER: u64 = 1 << 20;
const LONGEST_WAIT: Duration = Duration::from_secs(600);
/// The error of a Dash Core that is on its way up.
const IN_WARMUP: i64 = -28;
/// The pause after the first failure to reach Dash Core. Each next one is longer by as much.
const PAUSE: Duration = Duration::from_millis(500);

/// How long to wait for what Dash Core knows without work.
const LOOK_UP_TIME: Duration = Duration::from_secs(10);

const READY: &str = "READY";
const WAITING_FOR_PROTX: &str = "WAITING_FOR_PROTX";

/// Calls Dash Core. The password crosses the connection as it is, so Dash Core belongs on the same
/// machine or a private network.
pub struct CoreRpc {
    host: String,
    authorization: String,
}

/// Asks a Dash Core masternode for signatures with `quorum platformsign`.
pub struct CoreSigner(CoreRpc);

/// What Dash Core knows of a quorum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreQuorum {
    /// The members that take part, each with its share of the public key when Dash Core has it.
    pub members: Vec<([u8; 32], Option<Vec<u8>>)>,
    /// The quorum's public key.
    pub public_key: Vec<u8>,
}

#[derive(Deserialize)]
struct Answer<T> {
    result: Option<T>,
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Signed {
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuorumInfo {
    members: Vec<MemberInfo>,
    quorum_public_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemberInfo {
    pro_tx_hash: String,
    valid: bool,
    #[serde(default)]
    pub_key_share: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MasternodeStatus {
    state: String,
    #[serde(default)]
    pro_tx_hash: String,
}

/// Whether it is worth to ask again.
enum Failure {
    Passing,
    Final,
}

/// A connection whose every read and write ends at one time.
struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

fn time_left(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(time_left(self.deadline)?))?;
        self.stream.read(buffer)
    }
}

fn bytes(text: &str) -> Result<Vec<u8>, String> {
    hex::decode(text).map_err(|_| "Dash Core's answer is not hex".to_string())
}

fn hash(text: &str) -> Result<[u8; 32], String> {
    let hash = bytes(text)?.try_into();
    hash.map_err(|_| "Dash Core gives a hash that is none".to_string())
}

impl CoreRpc {
    /// A client that calls Dash Core's RPC at `host:port`.
    pub fn new(host: &str, user: &str, password: &str) -> Self {
        Self {
            host: host.to_string(),
            authorization: BASE64_STANDARD.encode(format!("{user}:{password}")),
        }
    }

    /// Where Dash Core is now. In a container its address can change while this program runs.
    fn address(&self) -> io::Result<SocketAddr> {
        let mut addresses = self.host.to_socket_addrs()?;
        let address = addresses.next();
        address.ok_or_else(|| io::Error::other("Dash Core has no address"))
    }

    /// A quorum, as `quorum info` tells.
    pub fn quorum(&self, quorum_type: u8, quorum_hash: &[u8; 32]) -> Result<CoreQuorum, String> {
        let params = json!(["info", quorum_type, hex::encode(quorum_hash), false]);
        let info: QuorumInfo = self.call("quorum", &params, LOOK_UP_TIME)?;
        let members = info.members.iter().filter(|member| member.valid);
        Ok(CoreQuorum {
            members: members
                .map(|member| {
                    let share = Some(bytes(&member.pub_key_share)?).filter(|key| !key.is_empty());
                    Ok((hash(&member.pro_tx_hash)?, share))
                })
                .collect::<Result<_, String>>()?,
            public_key: bytes(&info.quorum_public_key)?,
        })
    }

    /// The proTxHash of the masternode that Dash Core runs. Waits for one that is not registered
    /// yet.
    pub fn masternode(&self) -> Result<[u8; 32], String> {
        let mut is_told = false;
        loop {
            if let Some(pro_tx_hash) = self.registered_masternode()? {
                return Ok(pro_tx_hash);
            }
            if !is_told {
                warn!("waiting until the masternode is registered");
                is_told = true;
            }
            sleep(Duration::from_secs(1));
        }
    }

    /// The proTxHash of the masternode that Dash Core runs, or nothing when it is not registered
    /// yet.
    pub fn registered_masternode(&self) -> Result<Option<[u8; 32]>, String> {
        let status = self.masternode_status()?;
        match status.state.as_str() {
            READY => hash(&status.pro_tx_hash).map(Some),
            WAITING_FOR_PROTX => Ok(None),
            state => Err(format!("the masternode's state is {state}")),
        }
    }

    /// Why the masternode that Dash Core runs is out of service, as when it is banned. Nobody can
    /// sign for it then, or tell which one it is.
    pub fn outage(&self) -> Result<Option<String>, String> {
        let state = self.masternode_status()?.state;
        Ok(Some(state).filter(|state| ![READY, WAITING_FOR_PROTX].contains(&state.as_str())))
    }

    fn masternode_status(&self) -> Result<MasternodeStatus, String> {
        self.call("masternode", &json!(["status"]), LOOK_UP_TIME)
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: &serde_json::Value,
        timeout: Duration,
    ) -> Result<T, String> {
        let body = json!({
            "jsonrpc": "1.0",
            "id": "consensus",
            "method": method,
            "params": params,
        });
        let body = body.to_string();
        let deadline = Instant::now() + timeout;
        let mut pause = PAUSE;
        // Asking twice does no harm.
        loop {
            match self.ask(&body, deadline) {
                Err((Failure::Passing, _)) if Instant::now() + pause < deadline => sleep(pause),
                answer => return answer.map_err(|(_, reason)| reason),
            }
            pause += PAUSE;
        }
    }

    fn ask<T: DeserializeOwned>(
        &self,
        body: &str,
        deadline: Instant,
    ) -> Result<T, (Failure, String)> {
        let content = self
            .post(body, deadline)
            .map_err(|error| (Failure::Passing, error.to_string()))?;
        let answer: Answer<T> = serde_json::from_slice(&content).map_err(|_| {
            let reason = "Dash Core's answer is not what it should be".to_string();
            (Failure::Final, reason)
        })?;
        answer.result.ok_or_else(|| {
            let error = answer.error.unwrap_or_default();
            let failure = match error["code"].as_i64() {
                Some(IN_WARMUP) => Failure::Passing,
                _ => Failure::Final,
            };
            (failure, format!("Dash Core: {error}"))
        })
    }

    fn post(&self, body: &str, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&self.address()?, time_left(deadline)?)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(time_left(deadline)?))?;
        let request = format!(
            "POST / HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.host,
            self.authorization,
            body.len()
        );
        stream.write_all(request.as_bytes())?;
        let mut answer = Vec::new();
        Timed { stream, deadline }
            .take(MAX_ANSWER)
            .read_to_end(&mut answer)?;
        let end = answer
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .ok_or_else(|| io::Error::other("Dash Core's answer is cut short"))?;
        Ok(answer.split_off(end + 4))
    }
}

impl CoreSigner {
    /// A signer that calls Dash Core's RPC at `host:port`.
    pub fn new(host: &str, user: &str, password: &str) -> Self {
        Self(CoreRpc::new(host, user, password))
    }
}

impl QuorumSigner for CoreSigner {
    fn sign(&mut self, request: &SigningRequest, timeout: i64) -> Result<Vec<u8>, SignerError> {
        let item = request.item();
        // `false` keeps the share here instead of handing it to the quorum's own recovery.
        let params = json!([
            "platformsign",
            hex::encode(item.request_id),
            hex::encode(item.message_hash),
            hex::encode(request.quorum_hash()),
            false,
        ]);
        let timeout = Duration::from_nanos(timeout.max(0) as u64).min(LONGEST_WAIT);
        self.0
            .call("quorum", &params, timeout)
            .and_then(|signed: Signed| bytes(&signed.signature))
            .map_err(SignerError::Failed)
    }
}
