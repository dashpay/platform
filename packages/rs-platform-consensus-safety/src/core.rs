use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_STANDARD};
use serde::Deserialize;
use serde_json::json;

use crate::guard::{QuorumSigner, SignerError, SigningRequest};

/// Far more than an answer takes.
const MAX_ANSWER: u64 = 1 << 20;
const LONGEST_WAIT: Duration = Duration::from_secs(600);

/// Asks a Dash Core masternode for signatures with `quorum platformsign`. The password crosses the
/// connection as it is, so Dash Core belongs on the same machine or a private network.
pub struct CoreSigner {
    host: String,
    addresses: Vec<SocketAddr>,
    authorization: String,
}

#[derive(Deserialize)]
struct Answer {
    result: Option<Signed>,
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Signed {
    signature: String,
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

impl CoreSigner {
    /// A signer that calls Dash Core's RPC at `host:port`.
    pub fn new(host: &str, user: &str, password: &str) -> io::Result<Self> {
        Ok(Self {
            host: host.to_string(),
            addresses: host.to_socket_addrs()?.collect(),
            authorization: BASE64_STANDARD.encode(format!("{user}:{password}")),
        })
    }

    fn call(&self, body: &str, deadline: Instant) -> io::Result<Vec<u8>> {
        let address = self
            .addresses
            .first()
            .ok_or_else(|| io::Error::other("Dash Core has no address"))?;
        let mut stream = TcpStream::connect_timeout(address, time_left(deadline)?)?;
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

impl QuorumSigner for CoreSigner {
    fn sign(&mut self, request: &SigningRequest, timeout: i64) -> Result<Vec<u8>, SignerError> {
        let failed = |error: String| SignerError::Failed(error);
        let item = request.item();
        // `false` keeps the share here instead of handing it to the quorum's own recovery.
        let body = json!({
            "jsonrpc": "1.0",
            "id": "consensus",
            "method": "quorum",
            "params": [
                "platformsign",
                hex::encode(item.request_id),
                hex::encode(item.message_hash),
                hex::encode(request.quorum_hash()),
                false,
            ],
        });
        let timeout = Duration::from_nanos(timeout.max(0) as u64).min(LONGEST_WAIT);
        let content = self
            .call(&body.to_string(), Instant::now() + timeout)
            .map_err(|error| failed(error.to_string()))?;
        let answer: Answer = serde_json::from_slice(&content)
            .map_err(|_| failed("Dash Core's answer is not JSON".to_string()))?;
        match (answer.result, answer.error) {
            (Some(signed), _) => hex::decode(signed.signature)
                .map_err(|_| failed("Dash Core's signature is not hex".to_string())),
            (None, error) => Err(failed(format!("Dash Core: {}", error.unwrap_or_default()))),
        }
    }
}
