//! DashPay `contactInfo` self-encryption (DIP-15).

use crate::WalletResult;
use key_wallet::bip32::{ChildIndex, ChildNumber};
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use zeroize::Zeroizing;

use key_wallet::bip32::KeyDerivationType;

use crate::error::PlatformWalletError;
use crate::wallet::identity::network::identity_auth_derivation_path_for_type;

/// DIP-15 child index for the `encToUserId` encryption key (2^16 — "to discount other potential
/// derivations of this key in other applications"). Canonical value lives in `key_wallet::dip9`;
/// re-exposed under the local name this module's callers use.
pub const ENC_TO_USER_ID_CHILD: u32 = key_wallet::dip9::DASHPAY_CONTACT_INFO_ENC_TO_USER_ID_CHILD;

/// DIP-15 child index for the `privateData` encryption key (2^16 + 1).
/// Canonical value lives in `key_wallet::dip9`.
pub const PRIVATE_DATA_CHILD: u32 = key_wallet::dip9::DASHPAY_CONTACT_INFO_PRIVATE_DATA_CHILD;

const PRIVATE_DATA_MIN_LEN: usize = 48;

const MIN_PLAINTEXT_LEN: usize = PRIVATE_DATA_MIN_LEN - 16 - 15;

const PRIVATE_DATA_MAX_LEN: usize = 2048;

/// Plaintext ceiling so `IV(16) ‖ AES-256-CBC/PKCS7(plaintext)` fits the schema's 2048-byte cap:
/// PKCS7 always adds 1..=16 padding bytes, so the largest admissible plaintext is `(2048 - 16) - 1
/// = 2031` bytes (a 2031-byte plaintext pads to a 2032-byte ciphertext; 2032 + 16 = 2048).
pub const MAX_PLAINTEXT_LEN: usize = PRIVATE_DATA_MAX_LEN - 16 - 1;

const PRIVATE_DATA_VERSION_V0: u32 = 0;

const SUPPORTED_MAJOR: u32 = 0;

/// The pair of AES-256 keys for one `contactInfo` document.
pub struct ContactInfoKeys {
    /// Key for `encToUserId` (AES-256-ECB).
    pub enc_to_user_id_key: Zeroizing<[u8; 32]>,
    /// Key for `privateData` (AES-256-CBC).
    pub private_data_key: Zeroizing<[u8; 32]>,
}

/// Derive the two `contactInfo` AES keys from the wallet seed.
pub fn derive_contact_info_keys(
    wallet: &Wallet,
    network: Network,
    identity_index: u32,
    root_encryption_key_id: u32,
    derivation_index: u32,
) -> WalletResult<ContactInfoKeys> {
    let root_path = identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        root_encryption_key_id,
    )?;

    let derive_child = |feature: u32| -> WalletResult<Zeroizing<[u8; 32]>> {
        let path = root_path.extend([
            ChildIndex::new(feature)
                .map(ChildNumber::Hardened)
                .map_err(PlatformWalletError::identity_failure(
                    "Invalid contactInfo feature index",
                ))?,
            ChildIndex::new(derivation_index)
                .map(ChildNumber::Hardened)
                .map_err(PlatformWalletError::identity_failure(
                    "Invalid contactInfo derivation index",
                ))?,
        ]);
        let ext = wallet.derive_extended_private_key(&path).map_err(
            PlatformWalletError::identity_failure("Failed to derive contactInfo key"),
        )?;
        Ok(ext.private_key.to_bytes())
    };

    Ok(ContactInfoKeys {
        enc_to_user_id_key: derive_child(ENC_TO_USER_ID_CHILD)?,
        private_data_key: derive_child(PRIVATE_DATA_CHILD)?,
    })
}

/// Decrypted `contactInfo.privateData` payload (DIP-15 v0 fields).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContactInfoPrivateData {
    /// User-chosen nickname for the contact.
    pub alias_name: Option<String>,
    /// Free-form note.
    pub note: Option<String>,
    /// Whether the contact is hidden (DIP-15 `displayHidden`).
    pub display_hidden: bool,
    /// Accepted rotated account-references of an established contact (DIP-15
    /// `acceptedAccounts`). This wallet adds none; an update keeps the stored ones.
    pub accepted_accounts: Vec<u32>,
}

// --- DIP-15 "Dash message data" (Bitcoin P2P) (de)serialization helpers ---

fn write_varint(out: &mut Vec<u8>, n: u64) {
    if n < 0xFD {
        out.push(n as u8);
    } else if n <= 0xFFFF {
        out.push(0xFD);
        out.extend_from_slice(&(n as u16).to_le_bytes());
    } else if n <= 0xFFFF_FFFF {
        out.push(0xFE);
        out.extend_from_slice(&(n as u32).to_le_bytes());
    } else {
        out.push(0xFF);
        out.extend_from_slice(&n.to_le_bytes());
    }
}

fn write_varstr(out: &mut Vec<u8>, s: &str) {
    write_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// Bounds-checked little-endian reader over the decrypted plaintext.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> WalletResult<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        let Some(end) = end else {
            return Err(PlatformWalletError::InvalidIdentityData(
                "contactInfo privateData is truncated".to_string(),
            ));
        };
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> WalletResult<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32_le(&mut self) -> WalletResult<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn varint(&mut self) -> WalletResult<u64> {
        match self.u8()? {
            0xFF => {
                let b = self.take(8)?;
                Ok(u64::from_le_bytes(b.try_into().expect("8 bytes")))
            }
            0xFE => Ok(self.u32_le()? as u64),
            0xFD => {
                let b = self.take(2)?;
                Ok(u16::from_le_bytes([b[0], b[1]]) as u64)
            }
            n => Ok(n as u64),
        }
    }

    fn varstr(&mut self) -> WalletResult<String> {
        let len = self.varint()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| {
            PlatformWalletError::InvalidIdentityData(
                "contactInfo privateData string is not valid UTF-8".to_string(),
            )
        })
    }
}

fn empty_to_none(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Encode the `privateData` plaintext in the DIP-15 var-int format.
pub fn encode_private_data(data: &ContactInfoPrivateData) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&PRIVATE_DATA_VERSION_V0.to_le_bytes());
    write_varstr(&mut out, data.alias_name.as_deref().unwrap_or(""));
    write_varstr(&mut out, data.note.as_deref().unwrap_or(""));
    out.push(u8::from(data.display_hidden));
    write_varint(&mut out, data.accepted_accounts.len() as u64);
    for account in &data.accepted_accounts {
        out.extend_from_slice(&account.to_le_bytes());
    }
    if out.len() < MIN_PLAINTEXT_LEN {
        out.resize(MIN_PLAINTEXT_LEN, 0);
    }
    out
}

/// [`encode_private_data`] with the schema's size cap enforced.
///
/// The publish path MUST use this (before persisting any local state): an over-cap plaintext
/// produces a `privateData` blob the contract's 2048-byte `maxItems` rejects at broadcast — a
/// PERMANENT failure, not a transient one, so it has to surface as an error to the caller instead
/// of leaving locally-persisted metadata durably divergent from chain. Unlike the account-label
/// codec (which truncates to its 80-byte field), alias/note are user-visible verbatim, so we reject
/// rather than silently truncate.
pub fn encode_private_data_bounded(data: &ContactInfoPrivateData) -> WalletResult<Vec<u8>> {
    let out = encode_private_data(data);
    if out.len() > MAX_PLAINTEXT_LEN {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "contactInfo privateData plaintext is {} bytes; the encrypted document would \
             exceed the contract's {PRIVATE_DATA_MAX_LEN}-byte cap (max plaintext \
             {MAX_PLAINTEXT_LEN} bytes) — shorten the alias/note",
            out.len()
        )));
    }
    Ok(out)
}

/// Decode a `privateData` plaintext (inverse of [`encode_private_data`]).
pub fn decode_private_data(bytes: &[u8]) -> WalletResult<ContactInfoPrivateData> {
    decode_v0_fields(bytes).map(|(data, _)| data)
}

/// Why [`decode_private_data_exact`] cannot read a `privateData` plaintext in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UnreadableContactInfo {
    /// A format version other than the v0 this codec reads, newer major or minor.
    #[error("it uses format version {major}.{minor}, newer than this wallet reads")]
    UnsupportedVersion { major: u16, minor: u16 },
    /// The v0 fields do not parse, for example a 253 to 255-byte nickname or note written with
    /// the one-byte length older Dash Evo Tool versions used.
    #[error("its fields do not parse")]
    Malformed,
    /// `len` bytes follow the v0 fields that are not padding a known writer adds.
    #[error("it holds {len} bytes this wallet does not understand")]
    UnknownTrailingData { len: usize },
}

/// [`decode_private_data`] for a payload about to be replaced: it refuses, with the reason, any
/// payload holding something this codec cannot read, so rewriting it drops nothing.
pub fn decode_private_data_exact(
    bytes: &[u8],
) -> Result<ContactInfoPrivateData, UnreadableContactInfo> {
    let version = bytes
        .first_chunk::<4>()
        .map(|b| u32::from_le_bytes(*b))
        .ok_or(UnreadableContactInfo::Malformed)?;
    if version != PRIVATE_DATA_VERSION_V0 {
        return Err(UnreadableContactInfo::UnsupportedVersion {
            major: (version >> 16) as u16,
            minor: version as u16,
        });
    }
    let (data, end) = decode_v0_fields(bytes).map_err(|_| UnreadableContactInfo::Malformed)?;
    let trailing = &bytes[end..];
    // Padding: none; this codec's zeros up to MIN_PLAINTEXT_LEN; or older Dash Evo Tool
    // versions' zero byte then any bytes, to exactly 16 bytes in all.
    let padding = match trailing.first() {
        None => true,
        Some(0) if bytes.len() == 16 => true,
        Some(_) => bytes.len() <= MIN_PLAINTEXT_LEN && trailing.iter().all(|b| *b == 0),
    };
    if !padding {
        return Err(UnreadableContactInfo::UnknownTrailingData {
            len: trailing.len(),
        });
    }
    Ok(data)
}

/// The v0 fields of a `privateData` plaintext and the offset where they end.
fn decode_v0_fields(bytes: &[u8]) -> Result<(ContactInfoPrivateData, usize), PlatformWalletError> {
    let mut r = Reader::new(bytes);

    let version = r.u32_le()?;
    let major = version >> 16;
    if major != SUPPORTED_MAJOR {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "contactInfo privateData major version {major} is incompatible — discarding"
        )));
    }

    let alias_name = empty_to_none(r.varstr()?);
    let note = empty_to_none(r.varstr()?);
    let display_hidden = r.u8()? != 0;

    let count = r.varint()?;
    let mut accepted_accounts = Vec::new();
    for _ in 0..count {
        accepted_accounts.push(r.u32_le()?);
    }

    Ok((
        ContactInfoPrivateData {
            alias_name,
            note,
            display_hidden,
            accepted_accounts,
        },
        r.pos,
    ))
}

#[cfg(test)]
mod tests;
