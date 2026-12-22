use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_STANDARD};
use serde::Deserialize;
use serde_json::json;

use crate::guard::{QuorumSigner, SignerError, SigningRequest};

/// Far more than an answer takes.
const MAX_ANSWER: u64 = 1 << 20;

/// Asks a Dash Core masternode for signatures with `quorum platformsign`.
pub struct CoreSigner {
    address: String,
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

impl CoreSigner {
    /// A signer that calls Dash Core's RPC at `host:port`.
    pub fn new(address: &str, user: &str, password: &str) -> Self {
        Self {
            address: address.to_string(),
            authorization: BASE64_STANDARD.encode(format!("{user}:{password}")),
        }
    }

    fn call(&self, body: &str, deadline: Instant) -> io::Result<Vec<u8>> {
        let left = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
        };
        let address = self
            .address
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other("the address of Dash Core does not resolve"))?;
        let mut stream = TcpStream::connect_timeout(&address, left()?)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(left()?))?;
        write!(
            stream,
            "POST / HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            self.authorization,
            body.len()
        )?;
        // Dash Core sends the answer in one piece once it has it, so one wait covers it.
        stream.set_read_timeout(Some(left()?))?;
        let mut reader = BufReader::new(stream.take(MAX_ANSWER));
        let mut line = String::new();
        while reader.read_line(&mut line)? > 2 {
            line.clear();
        }
        let mut content = Vec::new();
        reader.read_to_end(&mut content)?;
        left()?;
        Ok(content)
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
        let timeout = Duration::from_nanos(timeout.max(0) as u64);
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
