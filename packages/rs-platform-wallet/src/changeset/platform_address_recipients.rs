//! The Platform addresses an external Platform-address funding pays,
//! recorded with its tracked asset lock.
//!
//! A lock that funds the wallet's own Platform addresses needs no record: any
//! owned destination a resume names is the wallet's own money. A lock built
//! by `fund_from_asset_lock_external` pays someone else as well: without a
//! record, a resume cannot tell it from an owned top-up and would consume it
//! into the wallet, refunding the sender while the payee is never paid. The
//! record is written on the row before the lock is sent (see
//! `AssetLockManager::broadcast_funded_asset_lock_tracked`) and is immutable
//! afterwards, so a resume after restart still has it to check against.
//!
//! Persistence backends carry it as opaque bytes
//! ([`PlatformAddressRecipients::to_bytes`]); only this module reads them.

use std::collections::BTreeMap;

use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::Credits;

/// The largest stored form a backend has to keep, in bytes. Recipients over
/// it are refused before anything is built, so a host can load any stored
/// record into a buffer of this size. Consensus admits 128 outputs per
/// funding; 128 recipients at the widest address (33 bytes, P2PQKH or
/// P2PQSH, the remainder without an amount) take 5,371 bytes.
pub const PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE: usize = 8192;

/// The first byte of the stored form: the format the rest is in.
const FORMAT_V1: u8 = 1;
/// Format byte and the `u16` recipient count.
const HEADER_SIZE: usize = 3;

/// The size of the stored form of `recipients`, from each address's own
/// width; `None` when it overflows.
fn stored_size(recipients: &BTreeMap<PlatformAddress, Option<Credits>>) -> Option<usize> {
    recipients
        .iter()
        .try_fold(HEADER_SIZE, |size, (address, amount)| {
            // The address, the amount flag and, with an amount, the `u64`.
            let entry = address.byte_len() + 1 + if amount.is_some() { 8 } else { 0 };
            size.checked_add(entry)
        })
}

/// The recipient map of `fund_from_asset_lock_external`, exactly as the
/// funding was built from it: explicit-amount entries may be any Platform
/// address, and the single `None` entry is the sender's own remainder (change
/// and fee).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformAddressRecipients(BTreeMap<PlatformAddress, Option<Credits>>);

/// Why stored recipient bytes could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("asset-lock Platform-address recipients are malformed: {0}")]
pub struct PlatformAddressRecipientsDecodeError(&'static str);

/// Why recipients have no stored form: not exactly one remainder recipient,
/// or a stored form over [`PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE`] (which also
/// bounds the `u16` count).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("asset-lock Platform-address recipients have no stored form: {0}")]
pub struct PlatformAddressRecipientsEncodeError(&'static str);

impl PlatformAddressRecipients {
    /// Recipients a funding is built from. Refused, so they are never
    /// recorded in a form restoration would reject or a host could not load:
    /// a map without exactly one remainder (`None`) recipient, or one whose
    /// stored form is over [`PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE`].
    pub fn new(
        recipients: BTreeMap<PlatformAddress, Option<Credits>>,
    ) -> Result<Self, PlatformAddressRecipientsEncodeError> {
        if recipients
            .values()
            .filter(|amount| amount.is_none())
            .count()
            != 1
        {
            return Err(PlatformAddressRecipientsEncodeError(
                "not exactly one remainder recipient",
            ));
        }
        if recipients.len() > usize::from(u16::MAX)
            || stored_size(&recipients)
                .is_none_or(|size| size > PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE)
        {
            return Err(PlatformAddressRecipientsEncodeError(
                "larger than the stored-form limit",
            ));
        }
        Ok(Self(recipients))
    }

    /// The recipient map, in the order consensus resolves it.
    pub fn as_map(&self) -> &BTreeMap<PlatformAddress, Option<Credits>> {
        &self.0
    }

    /// Whether both pay an amount to the same address. The remainder is the sender's own change,
    /// so it is no payee.
    pub(crate) fn shares_a_payee_with(&self, other: &Self) -> bool {
        self.0
            .iter()
            .filter(|(_, amount)| amount.is_some())
            .any(|(address, _)| matches!(other.0.get(address), Some(Some(_))))
    }

    /// The remainder, and of the addresses that get an amount those that `keep` accepts.
    pub(crate) fn with_payees_only(&self, keep: impl Fn(&PlatformAddress) -> bool) -> Self {
        let kept = self
            .0
            .iter()
            .filter(|(address, amount)| amount.is_none() || keep(address));
        Self(kept.map(|(address, amount)| (*address, *amount)).collect())
    }

    /// The single remainder recipient: the sender's own change address.
    pub fn remainder(&self) -> Option<&PlatformAddress> {
        self.0
            .iter()
            .find_map(|(address, amount)| amount.is_none().then_some(address))
    }

    /// The stored form: a format byte, a big-endian `u16` count and, per
    /// recipient in map order, the `PlatformAddress::to_bytes` form (its type
    /// byte and hash: 21 bytes for P2PKH and P2SH, 33 for P2PQKH and P2PQSH),
    /// a `0`/`1` amount flag and, after `1`, the big-endian `u64` amount in
    /// credits. At most [`PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE`] bytes, which
    /// [`Self::new`] guarantees.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(stored_size(&self.0).unwrap_or(HEADER_SIZE));
        bytes.push(FORMAT_V1);
        // `new` bounds the count well below `u16::MAX`.
        bytes.extend_from_slice(&(self.0.len() as u16).to_be_bytes());
        for (address, amount) in &self.0 {
            bytes.extend_from_slice(&address.to_bytes());
            match amount {
                Some(credits) => {
                    bytes.push(1);
                    bytes.extend_from_slice(&credits.to_be_bytes());
                }
                None => bytes.push(0),
            }
        }
        bytes
    }

    /// Read the stored form back. Strict: input over
    /// [`PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE`] is refused before it is
    /// parsed, and so is an unknown format, a short or long body, an
    /// address not in the form `to_bytes` writes, an unordered or repeated address, an empty map, or a map without exactly
    /// one remainder (`None`) recipient, so a row whose recipients cannot be
    /// read is never treated as having none.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PlatformAddressRecipientsDecodeError> {
        if bytes.len() > PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE {
            return Err(PlatformAddressRecipientsDecodeError(
                "larger than the stored-form limit",
            ));
        }
        let (&format, body) = bytes
            .split_first()
            .ok_or(PlatformAddressRecipientsDecodeError("empty"))?;
        if format != FORMAT_V1 {
            return Err(PlatformAddressRecipientsDecodeError("unknown format"));
        }
        let (count, mut rest) =
            body.split_first_chunk::<2>()
                .ok_or(PlatformAddressRecipientsDecodeError(
                    "missing recipient count",
                ))?;
        let count = u16::from_be_bytes(*count);
        if count == 0 {
            return Err(PlatformAddressRecipientsDecodeError("no recipients"));
        }
        let mut recipients = BTreeMap::new();
        let mut previous: Option<PlatformAddress> = None;
        for _ in 0..count {
            // The type byte names the address and its width. Only the form
            // `to_bytes` writes is read back: the decoder also takes longer
            // forms of the type byte and does not say how much it read, so
            // stepping the canonical width past one would read hash bytes as
            // what follows the address.
            let address = PlatformAddress::from_bytes(rest).map_err(|_| {
                PlatformAddressRecipientsDecodeError("invalid or truncated address")
            })?;
            let after = rest.strip_prefix(address.to_bytes().as_slice()).ok_or(
                PlatformAddressRecipientsDecodeError("noncanonical address encoding"),
            )?;
            if previous.is_some_and(|previous| previous >= address) {
                return Err(PlatformAddressRecipientsDecodeError(
                    "recipients out of order or repeated",
                ));
            }
            let (&flag, after) = after
                .split_first()
                .ok_or(PlatformAddressRecipientsDecodeError("truncated amount"))?;
            let (amount, after) = match flag {
                0 => (None, after),
                1 => {
                    let (credits, after) = after
                        .split_first_chunk::<8>()
                        .ok_or(PlatformAddressRecipientsDecodeError("truncated amount"))?;
                    (Some(u64::from_be_bytes(*credits)), after)
                }
                _ => return Err(PlatformAddressRecipientsDecodeError("invalid amount flag")),
            };
            recipients.insert(address, amount);
            previous = Some(address);
            rest = after;
        }
        if !rest.is_empty() {
            return Err(PlatformAddressRecipientsDecodeError("trailing bytes"));
        }
        // The funding was built only from recipients `new` accepted, so a
        // stored map it would refuse was not written by it.
        Self::new(recipients).map_err(|_| {
            PlatformAddressRecipientsDecodeError("not exactly one remainder recipient")
        })
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for PlatformAddressRecipients {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.to_bytes())
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for PlatformAddressRecipients {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `serialize_bytes` reaches a binary format (CBOR) as a byte string
        // and a text one (JSON) as an array, so the reader takes both.
        // Each form is refused once it passes the bound, before it is
        // copied or grown further.
        const OVERSIZED: &str = "stored recipient bytes exceed the maximum size";
        struct StoredBytes;
        impl<'de> serde::de::Visitor<'de> for StoredBytes {
            type Value = Vec<u8>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("the stored bytes of Platform-address recipients")
            }
            fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
                if bytes.len() > PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE {
                    return Err(E::custom(OVERSIZED));
                }
                Ok(bytes.to_vec())
            }
            fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<Vec<u8>, E> {
                if bytes.len() > PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE {
                    return Err(E::custom(OVERSIZED));
                }
                Ok(bytes)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Vec<u8>, A::Error> {
                let mut bytes = Vec::with_capacity(
                    seq.size_hint()
                        .unwrap_or(0)
                        .min(PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE),
                );
                while let Some(byte) = seq.next_element()? {
                    if bytes.len() == PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE {
                        return Err(serde::de::Error::custom(OVERSIZED));
                    }
                    bytes.push(byte);
                }
                Ok(bytes)
            }
        }
        let bytes = deserializer.deserialize_byte_buf(StoredBytes)?;
        Self::from_bytes(&bytes).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipients() -> PlatformAddressRecipients {
        PlatformAddressRecipients::new(BTreeMap::from([
            (PlatformAddress::P2pkh([0x11; 20]), Some(5_000_000)),
            (PlatformAddress::P2pkh([0x22; 20]), None),
            (PlatformAddress::P2sh([0x01; 20]), Some(7)),
        ]))
        .expect("one remainder")
    }

    /// A binary format hands the stored form back as a byte string, a text
    /// one as a sequence; both restore the same recipients.
    #[cfg(feature = "serde")]
    #[test]
    fn should_deserialize_recipients_from_a_byte_string_and_a_sequence() {
        use serde::Deserialize;

        let stored = recipients().to_bytes();
        let from_bytes =
            PlatformAddressRecipients::deserialize(serde::de::value::BytesDeserializer::<
                serde::de::value::Error,
            >::new(&stored))
            .expect("a byte string");
        assert_eq!(from_bytes, recipients());

        let json = serde_json::to_string(&recipients()).expect("serializes");
        let from_seq: PlatformAddressRecipients = serde_json::from_str(&json).expect("a sequence");
        assert_eq!(from_seq, recipients());
    }

    /// Every serde form of the stored bytes is refused past the bound, a
    /// sequence included, before the whole input is collected.
    #[cfg(feature = "serde")]
    #[test]
    fn should_refuse_oversized_recipients_in_every_serde_form() {
        use serde::Deserialize;

        let over = vec![0u8; PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE + 1];
        let from_bytes =
            PlatformAddressRecipients::deserialize(serde::de::value::BytesDeserializer::<
                serde::de::value::Error,
            >::new(&over));
        assert!(from_bytes
            .unwrap_err()
            .to_string()
            .contains("exceed the maximum size"));

        let json = serde_json::to_string(&over).expect("serializes");
        let from_seq = serde_json::from_str::<PlatformAddressRecipients>(&json);
        assert!(from_seq
            .unwrap_err()
            .to_string()
            .contains("exceed the maximum size"));
    }

    /// Every address width reads back at its own width: a post-quantum payee
    /// (33 bytes) between 21-byte ones, and a post-quantum remainder.
    #[test]
    fn should_round_trip_recipients_of_every_address_width() {
        let mixed = PlatformAddressRecipients::new(BTreeMap::from([
            (PlatformAddress::P2pkh([0x11; 20]), Some(5_000_000)),
            (PlatformAddress::P2sh([0x01; 20]), Some(7)),
            (PlatformAddress::P2pqkh([0x33; 32]), Some(9)),
            (PlatformAddress::P2pqsh([0x44; 32]), None),
        ]))
        .expect("one remainder");
        let bytes = mixed.to_bytes();
        assert_eq!(bytes.len(), 3 + (21 + 9) * 2 + (33 + 9) + (33 + 1));
        assert_eq!(PlatformAddressRecipients::from_bytes(&bytes), Ok(mixed));
    }

    #[test]
    fn should_round_trip_platform_address_recipients_through_their_stored_form() {
        let bytes = recipients().to_bytes();
        assert_eq!(bytes.len(), 3 + 21 * 3 + 9 + 1 + 9);
        assert_eq!(
            PlatformAddressRecipients::from_bytes(&bytes).unwrap(),
            recipients()
        );
        assert_eq!(
            recipients().remainder(),
            Some(&PlatformAddress::P2pkh([0x22; 20]))
        );
    }

    #[test]
    fn should_refuse_malformed_stored_recipients() {
        let bytes = recipients().to_bytes();
        let mut unknown_format = bytes.clone();
        unknown_format[0] = 9;
        let mut trailing = bytes.clone();
        trailing.push(0);
        let mut bad_flag = bytes.clone();
        bad_flag[3 + 21] = 2;
        let empty = vec![FORMAT_V1, 0, 0];
        let mut repeated = vec![FORMAT_V1, 0, 2];
        for _ in 0..2 {
            repeated.extend_from_slice(&PlatformAddress::P2pkh([0x11; 20]).to_bytes());
            repeated.push(0);
        }
        for malformed in [
            &[][..],
            &unknown_format,
            &trailing,
            &bytes[..bytes.len() - 1],
            &bad_flag,
            &empty,
            &repeated,
        ] {
            assert!(
                PlatformAddressRecipients::from_bytes(malformed).is_err(),
                "{malformed:?} must not decode"
            );
        }
    }

    /// Only the address form `to_bytes` writes is read back. The decoder
    /// also takes the variant tag of P2PKH in a longer varint form (`0xFB`
    /// and a `u16`), which reads 2 bytes more than the canonical form: a
    /// reader that then steps the canonical width would take the end of
    /// the hash as the amount flag and amount, and every later check could
    /// still pass.
    #[test]
    fn should_refuse_stored_recipients_with_a_noncanonical_address() {
        let mut noncanonical = vec![FORMAT_V1, 0, 2];
        // A P2PKH with its tag as `0xFB 0x00 0x00`, whose last 2 hash
        // bytes read as the flag `1` and the first byte of an amount.
        noncanonical.extend_from_slice(&[0xFB, 0, 0]);
        noncanonical.extend_from_slice(&[0x11; 18]);
        noncanonical.extend_from_slice(&[1, 0]);
        // The amount's other 7 bytes.
        noncanonical.extend_from_slice(&[0, 0, 0, 0, 0, 0, 7]);
        noncanonical.extend_from_slice(&PlatformAddress::P2sh([0x22; 20]).to_bytes());
        noncanonical.push(0);

        assert_eq!(
            PlatformAddressRecipients::from_bytes(&noncanonical),
            Err(PlatformAddressRecipientsDecodeError(
                "noncanonical address encoding"
            ))
        );
    }

    /// The stored form of `recipients` written by hand, bypassing the
    /// constructor's shape check.
    fn raw(recipients: &[(PlatformAddress, Option<Credits>)]) -> Vec<u8> {
        let mut bytes = vec![FORMAT_V1];
        bytes.extend_from_slice(&(recipients.len() as u16).to_be_bytes());
        for (address, amount) in recipients {
            bytes.extend_from_slice(&address.to_bytes());
            match amount {
                Some(credits) => {
                    bytes.push(1);
                    bytes.extend_from_slice(&credits.to_be_bytes());
                }
                None => bytes.push(0),
            }
        }
        bytes
    }

    #[test]
    fn should_refuse_stored_recipients_without_exactly_one_remainder() {
        let none = raw(&[
            (PlatformAddress::P2pkh([0x11; 20]), Some(5_000_000)),
            (PlatformAddress::P2pkh([0x22; 20]), Some(7)),
        ]);
        let two = raw(&[
            (PlatformAddress::P2pkh([0x11; 20]), Some(5_000_000)),
            (PlatformAddress::P2pkh([0x22; 20]), None),
            (PlatformAddress::P2pkh([0x33; 20]), None),
        ]);
        for malformed in [none, two] {
            assert!(PlatformAddressRecipients::from_bytes(&malformed).is_err());
        }
    }

    /// Input over the limit is refused before it is parsed, even when every
    /// byte of it would otherwise read back; input at the limit is parsed.
    #[test]
    fn should_refuse_stored_recipients_over_the_size_limit_before_parsing() {
        let mut over = recipients().to_bytes();
        over.resize(PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE + 1, 0);
        assert_eq!(
            PlatformAddressRecipients::from_bytes(&over),
            Err(PlatformAddressRecipientsDecodeError(
                "larger than the stored-form limit"
            ))
        );
        let mut at_limit = recipients().to_bytes();
        at_limit.resize(PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE, 0);
        assert_eq!(
            PlatformAddressRecipients::from_bytes(&at_limit),
            Err(PlatformAddressRecipientsDecodeError("trailing bytes"))
        );
    }

    /// The constructor refuses every shape the decoder refuses, so no record
    /// fails restoration: an empty map, none or two remainder recipients.
    #[test]
    fn should_refuse_recipients_its_decoder_would_reject() {
        for recipients in [
            BTreeMap::new(),
            BTreeMap::from([(PlatformAddress::P2pkh([0x11; 20]), Some(5))]),
            BTreeMap::from([
                (PlatformAddress::P2pkh([0x11; 20]), None),
                (PlatformAddress::P2pkh([0x22; 20]), None),
            ]),
        ] {
            assert_eq!(
                PlatformAddressRecipients::new(recipients),
                Err(PlatformAddressRecipientsEncodeError(
                    "not exactly one remainder recipient"
                ))
            );
        }
    }

    /// `count` post-quantum payees with an amount and a post-quantum
    /// remainder: 42 bytes per payee, 34 for the remainder.
    fn post_quantum(count: u16) -> BTreeMap<PlatformAddress, Option<Credits>> {
        (0..count)
            .map(|i| {
                let mut hash = [0u8; 32];
                hash[..2].copy_from_slice(&i.to_be_bytes());
                (PlatformAddress::P2pqkh(hash), Some(1))
            })
            .chain([(PlatformAddress::P2pqkh([0xff; 32]), None)])
            .collect()
    }

    /// The limit is checked against the real stored size: around it, a map is
    /// accepted exactly when its stored form fits, at any address width.
    #[test]
    fn should_refuse_recipients_whose_stored_form_is_over_the_limit() {
        // 3 + 194 * 42 + 34 = 8,185 bytes fit; 195 payees take 8,227.
        for count in 190..=200 {
            let map = post_quantum(count);
            let size = 3 + usize::from(count) * 42 + 34;
            match PlatformAddressRecipients::new(map) {
                Ok(recipients) => {
                    assert!(
                        size <= PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE,
                        "{count} payees"
                    );
                    assert_eq!(recipients.to_bytes().len(), size);
                }
                Err(error) => {
                    assert!(
                        size > PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE,
                        "{count} payees"
                    );
                    assert_eq!(
                        error,
                        PlatformAddressRecipientsEncodeError("larger than the stored-form limit")
                    );
                }
            }
        }
        let p2pkh = (0..=272u16)
            .map(|i| {
                let mut hash = [0u8; 20];
                hash[..2].copy_from_slice(&i.to_be_bytes());
                (PlatformAddress::P2pkh(hash), Some(1))
            })
            .chain([(PlatformAddress::P2pkh([0xff; 20]), None)])
            .collect::<BTreeMap<_, _>>();
        // 3 + 273 * 30 + 22 = 8,215 bytes.
        assert!(PlatformAddressRecipients::new(p2pkh).is_err());
    }

    /// Consensus admits 128 outputs per funding: 127 post-quantum payees and
    /// a post-quantum remainder, the widest such map, fit and read back.
    #[test]
    fn should_fit_every_recipient_count_consensus_admits() {
        let recipients = PlatformAddressRecipients::new(post_quantum(127)).expect("fits");
        let bytes = recipients.to_bytes();
        assert!(bytes.len() <= PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE);
        assert_eq!(
            PlatformAddressRecipients::from_bytes(&bytes),
            Ok(recipients)
        );
    }
}
