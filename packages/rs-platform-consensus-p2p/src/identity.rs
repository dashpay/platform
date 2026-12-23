use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::str::FromStr;

use base64::prelude::{Engine, BASE64_STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const KEY_TYPE: &str = "tendermint/PrivKeyEd25519";

/// What a node is called: the first 20 bytes of the hash of its public key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub [u8; 20]);

impl NodeId {
    /// The ID that belongs to a public key.
    pub fn of(key: &VerifyingKey) -> Self {
        let hash = Sha256::digest(key.as_bytes());
        let mut id = [0; 20];
        id.copy_from_slice(&hash[..20]);
        Self(id)
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

/// Text that is not a node ID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a node ID is 40 hex digits")]
pub struct NotANodeId;

impl FromStr for NodeId {
    type Err = NotANodeId;

    fn from_str(text: &str) -> Result<Self, NotANodeId> {
        let mut id = [0; 20];
        hex::decode_to_slice(text, &mut id).map_err(|_| NotANodeId)?;
        Ok(Self(id))
    }
}

/// The key a node proves its ID with. It signs nothing of the consensus.
#[derive(Clone)]
pub struct NodeKey(SigningKey);

#[derive(Serialize, Deserialize)]
struct KeyFile {
    #[serde(default)]
    id: String,
    priv_key: TaggedKey,
}

#[derive(Serialize, Deserialize)]
struct TaggedKey {
    r#type: String,
    value: String,
}

fn odd(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the node key: {reason}"),
    )
}

impl NodeKey {
    /// Makes a new key.
    pub fn generate() -> Self {
        Self(SigningKey::generate(&mut OsRng))
    }

    /// The key with this secret.
    pub fn from_secret(secret: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(secret))
    }

    /// Reads Tenderdash's `node_key.json`.
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut text = String::new();
        File::open(path)?.read_to_string(&mut text)?;
        let file: KeyFile = serde_json::from_str(&text).map_err(|error| odd(&error.to_string()))?;
        if file.priv_key.r#type != KEY_TYPE {
            return Err(odd("it is not an Ed25519 key"));
        }
        let bytes = BASE64_STANDARD
            .decode(&file.priv_key.value)
            .map_err(|error| odd(&error.to_string()))?;
        // The secret, then the public key.
        let pair: [u8; 64] = bytes.try_into().map_err(|_| odd("it has another length"))?;
        let key = SigningKey::from_keypair_bytes(&pair).map_err(|error| odd(&error.to_string()))?;
        let key = Self(key);
        // Tenderdash writes no ID when it was not asked for one.
        if !file.id.is_empty() && key.id().to_string() != file.id {
            return Err(odd("the ID belongs to another key"));
        }
        Ok(key)
    }

    /// Reads the key, or makes one and writes it when there is none.
    pub fn read_or_generate(path: &Path) -> io::Result<Self> {
        match Self::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let key = Self::generate();
                key.write(path)?;
                Ok(key)
            }
            result => result,
        }
    }

    /// The key as Tenderdash's `node_key.json` holds it.
    pub fn to_json(&self) -> io::Result<String> {
        let file = KeyFile {
            id: self.id().to_string(),
            priv_key: TaggedKey {
                r#type: KEY_TYPE.to_string(),
                value: BASE64_STANDARD.encode(self.0.to_keypair_bytes()),
            },
        };
        serde_json::to_string(&file).map_err(io::Error::other)
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        let text = self.to_json()?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
            .write_all(text.as_bytes())
    }

    /// The node's ID.
    pub fn id(&self) -> NodeId {
        NodeId::of(&self.0.verifying_key())
    }

    pub(crate) fn public(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    pub(crate) fn sign(&self, message: &[u8]) -> Signature {
        self.0.sign(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_keep_a_key_in_a_file_only_its_owner_reads() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("node_key.json");
        let key = NodeKey::read_or_generate(&path).expect("a new key");
        let again = NodeKey::read_or_generate(&path).expect("the same key");
        assert_eq!(key.id(), again.id());
        let mode = std::fs::metadata(&path)
            .expect("a file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let text = std::fs::read_to_string(&path).expect("text");
        let other = NodeKey::from_secret(&[1; 32]).id().to_string();
        std::fs::write(&path, text.replace(&key.id().to_string(), &other)).expect("it writes");
        assert!(NodeKey::read_or_generate(&path).is_err());
    }

    #[test]
    fn should_name_a_node_as_tenderdash_does() {
        // From RFC 8032, with the ID that Go's `NodeIDFromPubKey` gives.
        let mut secret = [0; 32];
        hex::decode_to_slice(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            &mut secret,
        )
        .expect("hex");
        assert_eq!(
            NodeKey::from_secret(&secret).id().to_string(),
            "21fe31dfa154a261626bf854046fd2271b7bed4b"
        );
    }
}
