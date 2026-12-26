use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use platform_consensus::QuorumKey;
use platform_consensus_safety::{QuorumSigner, SignerError, SigningRequest};
use serde_json::Value;

/// Signs with the key shares in Tenderdash's `priv_validator_key.json`, which only test networks
/// have.
#[derive(Clone)]
pub struct FileSigner {
    pro_tx_hash: [u8; 32],
    shares: BTreeMap<[u8; 32], QuorumKey>,
}

fn odd(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the key file: {what}"))
}

fn hash(text: &str) -> Option<[u8; 32]> {
    hex::decode(text).ok()?.try_into().ok()
}

impl FileSigner {
    /// Reads the shares.
    pub fn read(path: &Path) -> io::Result<Self> {
        let file: Value = serde_json::from_slice(&fs::read(path)?)?;
        let pro_tx_hash = file["pro_tx_hash"].as_str().and_then(hash);
        let keys = file["private_keys"].as_object();
        let shares = keys.into_iter().flatten().map(|(quorum, keys)| {
            let quorum = hash(quorum).ok_or_else(|| odd("a quorum hash that is none"))?;
            let secret = keys["priv_key"]["value"].as_str();
            let secret = secret.and_then(|secret| BASE64.decode(secret).ok());
            let secret = secret.and_then(|secret| <[u8; 32]>::try_from(secret).ok());
            let secret = secret.ok_or_else(|| odd("a key that is none"))?;
            let share = QuorumKey::from_secret(&secret).map_err(|error| odd(&error.to_string()))?;
            Ok((quorum, share))
        });
        Ok(Self {
            pro_tx_hash: pro_tx_hash.ok_or_else(|| odd("no proTxHash"))?,
            shares: shares.collect::<io::Result<_>>()?,
        })
    }

    /// The validator.
    pub fn pro_tx_hash(&self) -> [u8; 32] {
        self.pro_tx_hash
    }
}

impl QuorumSigner for FileSigner {
    fn sign(&mut self, request: &SigningRequest, _: i64) -> Result<Vec<u8>, SignerError> {
        let share = self.shares.get(request.quorum_hash());
        let share = share.ok_or_else(|| SignerError::Failed("not a member".to_string()))?;
        Ok(share.sign(&request.sign_hash()).to_vec())
    }
}
