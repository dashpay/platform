//! The encrypted connection between two nodes. Both send a one-time key, derive the secrets of
//! each direction from the two, and then sign what they derived with their node keys.

use std::io;

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce, Tag};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use hkdf::Hkdf;
use merlin::Transcript;
use platform_consensus::decode;
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::proto::p2p::AuthSigMessage;
use prost::Message;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::identity::NodeKey;

const LENGTH: usize = 4;
const CHUNK: usize = 1024;
const FRAME: usize = LENGTH + CHUNK;
const TAG: usize = 16;
const SEALED: usize = FRAME + TAG;

const MAX_ONE_TIME_KEY: usize = 128;
const MAX_PROOF: usize = 1024;

/// Why there is no connection, or no more of it.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// The network failed, or the peer is gone.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The peer did something the protocol does not allow.
    #[error("the peer broke the protocol: {0}")]
    Broken(String),
    /// The peer is of no use to this node.
    #[error("the peer does not fit: {0}")]
    Unfit(String),
    /// Nothing came from the peer for too long.
    #[error("the peer is silent")]
    Silent,
    /// This node ended the connection.
    #[error("the connection was closed")]
    Closed,
}

pub(crate) fn broken(reason: impl ToString) -> ConnectionError {
    ConnectionError::Broken(reason.to_string())
}

/// A key and the count of the frames it sealed.
struct Direction {
    cipher: ChaCha20Poly1305,
    frames: u64,
}

impl Direction {
    fn new(secret: &[u8]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(secret)),
            frames: 0,
        }
    }

    fn next_nonce(&mut self) -> Result<Nonce, ConnectionError> {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.frames.to_le_bytes());
        self.frames = self.frames.checked_add(1).ok_or(ConnectionError::Closed)?;
        Ok(nonce.into())
    }
}

/// The half of a connection to read from.
pub(crate) struct SecretReader<R> {
    stream: R,
    direction: Direction,
    frame: Box<[u8; SEALED]>,
    /// The part of the frame that was not read yet.
    unread: std::ops::Range<usize>,
}

/// The half of a connection to write to.
pub(crate) struct SecretWriter<W> {
    stream: W,
    direction: Direction,
    /// What is sealed and not sent.
    sealed: Vec<u8>,
}

impl<R: AsyncRead + Unpin> SecretReader<R> {
    async fn next_frame(&mut self) -> Result<(), ConnectionError> {
        self.stream.read_exact(self.frame.as_mut_slice()).await?;
        let nonce = self.direction.next_nonce()?;
        let (text, tag) = self.frame.split_at_mut(FRAME);
        self.direction
            .cipher
            .decrypt_in_place_detached(&nonce, &[], text, Tag::from_slice(tag))
            .map_err(|_| broken("a frame cannot be decrypted"))?;
        let mut length = [0; LENGTH];
        length.copy_from_slice(&self.frame[..LENGTH]);
        let length = u32::from_le_bytes(length) as usize;
        if length > CHUNK {
            return Err(broken("a frame holds more than it can"));
        }
        self.unread = LENGTH..LENGTH + length;
        Ok(())
    }

    /// Fills the buffer.
    async fn read_exact(&mut self, mut buffer: &mut [u8]) -> Result<(), ConnectionError> {
        while !buffer.is_empty() {
            while self.unread.is_empty() {
                self.next_frame().await?;
            }
            let length = buffer.len().min(self.unread.len());
            let (now, later) = buffer.split_at_mut(length);
            now.copy_from_slice(&self.frame[self.unread.start..self.unread.start + length]);
            self.unread.start += length;
            buffer = later;
        }
        Ok(())
    }

    /// Reads a message that comes after its length, which is `limit` at most.
    pub(crate) async fn read_message<M: Message + prost::Name + Default>(
        &mut self,
        limit: usize,
    ) -> Result<M, ConnectionError> {
        let mut length = Varint::default();
        let length = loop {
            let mut byte = [0];
            self.read_exact(&mut byte).await?;
            if let Some(length) = length.push(byte[0])? {
                break length;
            }
        };
        let mut encoded = vec![0; checked_length(length, limit)?];
        self.read_exact(&mut encoded).await?;
        decode(&encoded).map_err(broken)
    }
}

impl<W: AsyncWrite + Unpin> SecretWriter<W> {
    /// Seals bytes to send with the next [`SecretWriter::flush`].
    pub(crate) fn seal(&mut self, bytes: &[u8]) -> Result<(), ConnectionError> {
        for chunk in bytes.chunks(CHUNK) {
            let start = self.sealed.len();
            self.sealed.resize(start + FRAME, 0);
            let frame = &mut self.sealed[start..];
            frame[..LENGTH].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
            frame[LENGTH..LENGTH + chunk.len()].copy_from_slice(chunk);
            let nonce = self.direction.next_nonce()?;
            let tag = self
                .direction
                .cipher
                .encrypt_in_place_detached(&nonce, &[], frame)
                .map_err(|_| broken("a frame cannot be encrypted"))?;
            self.sealed.extend_from_slice(&tag);
        }
        Ok(())
    }

    /// Sends what was sealed.
    pub(crate) async fn flush(&mut self) -> Result<(), ConnectionError> {
        self.stream.write_all(&self.sealed).await?;
        self.sealed.clear();
        self.stream.flush().await?;
        Ok(())
    }

    pub(crate) async fn write_message(
        &mut self,
        message: &impl Message,
    ) -> Result<(), ConnectionError> {
        self.seal(&message.encode_length_delimited_to_vec())?;
        self.flush().await
    }

    pub(crate) async fn close(&mut self) {
        // The peer may be gone already.
        let _ = self.stream.shutdown().await;
    }
}

/// A number that comes byte by byte.
#[derive(Default)]
struct Varint {
    value: u64,
    bytes: u32,
}

impl Varint {
    fn push(&mut self, byte: u8) -> Result<Option<u64>, ConnectionError> {
        if self.bytes == 9 && byte > 1 {
            return Err(broken("a length has more than 64 bits"));
        }
        self.value |= u64::from(byte & 0x7f) << (7 * self.bytes);
        self.bytes += 1;
        Ok((byte < 0x80).then_some(self.value))
    }
}

fn checked_length(length: u64, limit: usize) -> Result<usize, ConnectionError> {
    usize::try_from(length)
        .ok()
        .filter(|length| *length <= limit)
        .ok_or_else(|| broken("a message is too long"))
}

/// Google's `BytesValue`.
#[derive(Clone, PartialEq, Message)]
struct OneTimeKey {
    #[prost(bytes = "vec", tag = "1")]
    value: Vec<u8>,
}

async fn read_one_time_key<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<[u8; 32], ConnectionError> {
    let mut length = Varint::default();
    let length = loop {
        if let Some(length) = length.push(stream.read_u8().await?)? {
            break length;
        }
    };
    let mut encoded = vec![0; checked_length(length, MAX_ONE_TIME_KEY)?];
    stream.read_exact(&mut encoded).await?;
    let value = OneTimeKey::decode(encoded.as_slice())
        .map_err(broken)?
        .value;
    value
        .try_into()
        .map_err(|_| broken("a one-time key has another length"))
}

/// The secrets of a connection.
struct Secrets {
    receive: [u8; 32],
    send: [u8; 32],
    challenge: [u8; 32],
}

fn derive(
    secret: [u8; 32],
    public: &[u8; 32],
    remote: &[u8; 32],
) -> Result<Secrets, ConnectionError> {
    let shared = MontgomeryPoint(*remote).mul_clamped(secret).to_bytes();
    if shared == [0; 32] {
        return Err(broken("a one-time key hides nothing"));
    }
    let is_lower = public < remote;
    let (lower, upper) = if is_lower {
        (public, remote)
    } else {
        (remote, public)
    };
    let mut transcript = Transcript::new(b"TENDERMINT_SECRET_CONNECTION_TRANSCRIPT_HASH");
    transcript.append_message(b"EPHEMERAL_LOWER_PUBLIC_KEY", lower);
    transcript.append_message(b"EPHEMERAL_UPPER_PUBLIC_KEY", upper);
    transcript.append_message(b"DH_SECRET", &shared);
    let mut challenge = [0; 32];
    transcript.challenge_bytes(b"SECRET_CONNECTION_MAC", &mut challenge);

    let mut keys = [[0; 32]; 2];
    Hkdf::<Sha256>::new(None, &shared)
        .expand(
            b"TENDERMINT_SECRET_CONNECTION_KEY_AND_CHALLENGE_GEN",
            keys.as_flattened_mut(),
        )
        .map_err(broken)?;
    let [first, second] = keys;
    let (receive, send) = if is_lower {
        (first, second)
    } else {
        (second, first)
    };
    Ok(Secrets {
        receive,
        send,
        challenge,
    })
}

/// Makes a connection secret, and tells who is at the other end.
pub(crate) async fn shake_hands<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut writer: W,
    key: &NodeKey,
) -> Result<(SecretReader<R>, SecretWriter<W>, VerifyingKey), ConnectionError> {
    let mut secret = [0; 32];
    OsRng.fill_bytes(&mut secret);
    let public = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
    let hello = OneTimeKey {
        value: public.to_vec(),
    };
    writer
        .write_all(&hello.encode_length_delimited_to_vec())
        .await?;
    writer.flush().await?;
    let remote = read_one_time_key(&mut reader).await?;
    let secrets = derive(secret, &public, &remote)?;

    let mut reader = SecretReader {
        stream: reader,
        direction: Direction::new(&secrets.receive),
        frame: Box::new([0; SEALED]),
        unread: 0..0,
    };
    let mut writer = SecretWriter {
        stream: writer,
        direction: Direction::new(&secrets.send),
        sealed: Vec::new(),
    };
    writer
        .write_message(&AuthSigMessage {
            pub_key: Some(PublicKey {
                sum: Some(public_key::Sum::Ed25519(key.public().as_bytes().to_vec())),
            }),
            sig: key.sign(&secrets.challenge).to_vec(),
        })
        .await?;
    let proof: AuthSigMessage = reader.read_message(MAX_PROOF).await?;
    let Some(public_key::Sum::Ed25519(remote_key)) = proof.pub_key.and_then(|key| key.sum) else {
        return Err(broken("the node key is not an Ed25519 key"));
    };
    let remote_key = VerifyingKey::try_from(remote_key.as_slice()).map_err(broken)?;
    let signature = Signature::from_slice(&proof.sig).map_err(broken)?;
    remote_key
        .verify(&secrets.challenge, &signature)
        .map_err(|_| broken("the peer did not prove its node key"))?;
    Ok((reader, writer, remote_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn should_agree_on_secrets_and_prove_the_node_keys() {
        let (one, other) = tokio::io::duplex(1 << 16);
        let keys = [
            NodeKey::from_secret(&[1; 32]),
            NodeKey::from_secret(&[2; 32]),
        ];
        let (one_reader, one_writer) = tokio::io::split(one);
        let (other_reader, other_writer) = tokio::io::split(other);
        let (one, other) = tokio::join!(
            shake_hands(one_reader, one_writer, &keys[0]),
            shake_hands(other_reader, other_writer, &keys[1]),
        );
        let (_, mut writer, seen_by_one) = one.expect("a connection");
        let (mut reader, _, seen_by_other) = other.expect("a connection");
        assert_eq!(seen_by_one, keys[1].public());
        assert_eq!(seen_by_other, keys[0].public());

        let sent: Vec<u8> = (0..3000_u32).map(|number| number as u8).collect();
        writer.seal(&sent).expect("it seals");
        writer.flush().await.expect("it sends");
        let mut received = vec![0; 3000];
        reader.read_exact(&mut received).await.expect("it reads");
        assert_eq!(received, sent);
    }

    #[test]
    fn should_refuse_keys_that_hide_nothing() {
        for remote in [[0; 32], {
            let mut one = [0; 32];
            one[0] = 1;
            one
        }] {
            assert!(derive([3; 32], &[9; 32], &remote).is_err());
        }
    }

    #[test]
    fn should_read_lengths_as_go_does() {
        let read = |bytes: &[u8]| {
            let mut varint = Varint::default();
            for (index, byte) in bytes.iter().enumerate() {
                if let Some(value) = varint.push(*byte)? {
                    assert_eq!(index + 1, bytes.len());
                    return Ok(value);
                }
            }
            Err(broken("it ends too soon"))
        };
        assert_eq!(read(&[0x7f]).ok(), Some(127));
        assert_eq!(read(&[0x80, 0]).ok(), Some(0));
        let largest = [[0xff; 9].as_slice(), &[1]].concat();
        assert_eq!(read(&largest).ok(), Some(u64::MAX));
        assert!(read(&[[0xff; 9].as_slice(), &[2]].concat()).is_err());
        assert!(read(&[0x80; 11]).is_err());
    }
}
