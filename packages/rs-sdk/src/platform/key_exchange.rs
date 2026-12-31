//! Private key exchanges (protocol version 16): one secret two identities share, which any
//! contract's documents between the two can be keyed with.
//!
//! A key exchange is an entry of the private `keyExchange` type of the key exchange system
//! contract: 1,371 encrypted bytes in one of its 256 buckets, which the chain stores without
//! reading. One identity, the initiator, writes it to another, the recipient, and nothing about
//! the two is public. The entry's bytes are `platform_encryption`'s key exchange format
//! (version 1, its byte layout is in that module and in the key exchange guide):
//!
//! - the initiator encapsulates to the recipient's `ML_KEM_768_ECDH_P384` key (type 13), bound
//!   to `keyExchange`, which gives both a 32-byte secret;
//! - the initiator signs the exchange with an `ECDSA_P384` key (type 10), an AUTHENTICATION
//!   key at MEDIUM with no expiry. The secret is post-quantum; this signature, which says who wrote the
//!   entry, is classical, and 96 bytes. It cannot be forged into the past: an entry carries
//!   the time of the block that appended it ([`KeyExchangeEntry::block_time_ms`]), which its
//!   writer does not choose, and a reader judges the key by that time;
//! - the signature stops counting once the network turns ECDSA P-384 off: a reader refuses an
//!   entry appended at or after the time the `KeyTypeEcdsaP384` emergency switch went off
//!   ([`KeyExchangeSigningCutOff`]), and keeps every entry appended before it;
//! - the secret is sealed for the initiator too, under its seed-only recovery secret, so it
//!   reads its own exchanges back without knowing the recipient.
//!
//! The chain checks none of this: which keys an exchange uses, where it is written and whether
//! its bytes are an exchange at all are the clients' rules, and this module owns them.
//!
//! - [`key_exchange_recipient_keys`] and [`key_exchange_initiator_keys`]: the keys each side
//!   may use.
//! - [`key_exchange_bucket`] and [`key_exchange_buckets_to_scan`]: where an exchange is
//!   written, and the 31 buckets an identity reads.
//! - [`prepare_key_exchange`], then [`PreparedKeyExchange::sign_and_seal`]: write one.
//! - [`Sdk::fetch_key_exchange_recipient_key`], then [`prepare_key_exchange_in_row_with`] and
//!   [`PreparedKeyExchange::seal`]: write one from a wallet whose sender recovery secret and
//!   signing key stay in a signer, to a recipient whose key is read with a bound.
//! - [`open_key_exchange_as_initiator`], [`open_key_exchange_as_recipient`] and
//!   [`open_key_exchange_with_secret`], then [`Sdk::fetch_key_exchange_keys`],
//!   [`Sdk::fetch_key_exchange_signing_cut_off`] and [`UnverifiedKeyExchange::verify`]: read
//!   one entry of a proved page ([`KeyExchangeEntry`]), against its two identities proved at or
//!   after the block that appended it and against the signing cut-off ([`KeyExchangeCheck`]).
//! - [`Sdk::fetch_key_exchange_counts`], [`KeyExchangeCursors`] and
//!   [`Sdk::fetch_key_exchange_page`] ([`KeyExchangePage`]): find new ones, counts first. Both
//!   reads need protocol version 16, which installs the key exchange contract.
//! - [`KeyExchange::use_key`]: the key of one use of an exchange's secret.
//!
//! Reading an entry ends in one of four classes, and each outcome below says which:
//!
//! | Class | What the reader does | Outcomes |
//! | --- | --- | --- |
//! | Verified | keeps the exchange | [`KeyExchangeCheck::Verified`] |
//! | Final | passes the entry over | [`KeyExchangeError::NotForRecipient`], `Envelope`, `WrongBucket`, `OtherRecipientKey`, `SameIdentity`, `UnusableKey` (a named key proved absent included), `Signature`, `IdentityNotFound`, `SignedAfterCutOff` |
//! | Not yet | reads it again later | [`RecipientOpening::NotYetProvable`], [`RecipientOpening::KeyUnavailable`], [`KeyExchangeCheck::NotYetProvable`], [`KeyExchangeCheck::SigningCutOffNotYetProvable`], and every failed read (a page, the identities' keys, the signing cut-off) |
//! | The caller's own failure | fixes its keys or its call | [`KeyExchangeError::Encapsulation`] (a private key handed over that is not one), [`KeyExchangeError::OtherParties`] (identities given that the entry does not name), [`KeyExchangeError::KeyNotRead`] (keys read that do not include the one the entry names) |
//!
//! A reader checks its candidate keys are available before it reads pages, and takes
//! [`RecipientOpening::KeyUnavailable`] as "stop this pass": without the key it cannot tell
//! the entries written to it from the others in the bucket.
//!
//! A final outcome rests only on proved data or on the entry's own bytes. No failure of a read,
//! a transport error included, is ever final: a node cannot make a reader lose an exchange.
//! A bucket's cursor moves only past entries that ended verified or final
//! ([`KeyExchangeCursors::advance`]): past one that is not yet read, it would skip an exchange.
//!
//! A recipient reads its own identity whole, to try each of its keys before it can open an
//! entry ([`Sdk::fetch_key_exchange_own_identity`]). Once an entry is open, the reader checks
//! it against only the keys it names of its two identities, proved
//! ([`UnverifiedKeyExchange::add_needed`], [`Sdk::fetch_key_exchange_keys`]): one small
//! answer per identity, however many keys the identity holds.
//!
//! An entry is appended with a `PrivateDocumentCreateFromShieldedPool` transition of version 1
//! naming [`SealedKeyExchange::bucket`], paid from shielded notes:
//! `dpp::shielded::builder::build_private_document_create_from_shielded_pool_transition_in_bucket`
//! builds it from the wallet's notes, with the key exchange contract, `keyExchange` and the one
//! entry, and the caller broadcasts it.
//!
//! The chain stores an exchange without its parties, but the node that serves a reader's reads
//! sees what it asks for: the buckets of its pages, then the two identities of each entry it
//! checks, which link that entry to its parties ([`Sdk::fetch_key_exchange_keys`]).
//! Proofs keep the answers honest; they do not hide the questions.
//!
//! The envelope, the routing and the use key are client conventions, new compositions of
//! standard parts, and have not been reviewed by a cryptographer.

use crate::platform::emergency_switches::{EmergencySwitch, EmergencySwitchSnapshot};
use crate::platform::private_document_entries::{
    PrivateDocumentEntries, PrivateDocumentEntriesQuery, PrivateDocumentEntry,
};
use crate::platform::proved_identity::{
    fetch_proved_each, fetch_proved_identity, ProvedAtHeight, ProvedIdentity,
};
use crate::platform::types::identity_with_keys::{IdentityKeysPageQuery, IdentityWithKeysQuery};
use crate::platform::{Fetch, FetchMany, Identifier, ProtocolRequirement};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::key::rand::CryptoRng;
use dpp::data_contract::document_type::IdentityKeyReferenceRequirements;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::contract_bounds::{ContractBounds, DocumentTypeBoundsCheck};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::TimestampMillis;
use dpp::system_data_contracts::key_exchange_contract;
use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
use dpp::util::ml_kem_768_ecdh_p384::MlKem768EcdhP384Error;
use dpp::util::{ecdsa_p384, ml_kem_768_ecdh_p384};
use dpp::version::feature_initial_protocol_versions::KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION;
use drive::drive::document::private_document_store::private_document_store_key;
use drive::drive::RootTree;
use drive::grovedb::Element;
use drive_proof_verifier::types::{
    ContractBoundKeyKind, Elements, IdentityKeySelection, IdentityKeysPage, IdentityWithKeys,
    KeysInPath, SelectedIdentityKeys,
};
use futures::FutureExt;
use platform_encryption::{
    key_exchange_entry_parts, key_exchange_id, key_exchange_recovery, key_exchange_signing_message,
    open_key_exchange_body, open_key_exchange_recovery, seal_key_exchange_entry,
    KeyExchangeEnvelopeError, KeyExchangeHeader, KEY_EXCHANGE_BUCKETS,
    KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_RECOVERY_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
    KEY_EXCHANGE_SIGNATURE_LEN,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use zeroize::Zeroizing;

/// The document type of a key exchange, in the key exchange contract.
pub const KEY_EXCHANGE_DOCUMENT_TYPE_NAME: &str = key_exchange::NAME;

/// The contract bounds both keys an identity holds for key exchanges carry: the key exchange
/// contract's `keyExchange` type, the narrowest bound each may have. The recipient key's
/// purpose, DECRYPTION, may only be bound to a document type that declares
/// `requiresIdentityDecryptionBoundedKey`, as `keyExchange` does; a whole-contract bound is
/// refused for it. The signing key could be bound to the whole contract too, but would then
/// cover any type the contract gains.
pub fn key_exchange_key_bounds() -> ContractBounds {
    ContractBounds::SingleContractDocumentType {
        id: key_exchange_contract::ID,
        document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
    }
}

/// The key `key_id` an exchange is written to, with the public key `data`: an
/// `ML_KEM_768_ECDH_P384` DECRYPTION key of MEDIUM level, bound to the `keyExchange` type
/// ([`key_exchange_key_bounds`]). It meets [`key_exchange_recipient_keys`]'s rule. The one place
/// its role is written down.
pub fn key_exchange_recipient_public_key(key_id: KeyID, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: key_id,
        purpose: Purpose::DECRYPTION,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: Some(key_exchange_key_bounds()),
        key_type: KeyType::ML_KEM_768_ECDH_P384,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// The key `key_id` that signs the exchanges an identity writes, with the public key `data`: an
/// `ECDSA_P384` AUTHENTICATION key of MEDIUM level, the level at which Platform takes a
/// lasting key of that type, bound to the `keyExchange` type
/// ([`key_exchange_key_bounds`]). It meets [`key_exchange_initiator_keys`]'s rule. Bound so, it
/// can sign no state transition: Platform refuses a contract-bound AUTHENTICATION key on any
/// transition but a batch, and a batch naming `keyExchange`, a private type, at all. A client
/// picking a key to sign a transition passes over it for the same reason. The one place its
/// role is written down.
pub fn key_exchange_signing_public_key(key_id: KeyID, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: key_id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: Some(key_exchange_key_bounds()),
        key_type: KeyType::ECDSA_P384,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// How many bucket counts one proved read asks for: four reads cover the 256 buckets, under the
/// query limit of 100 keys, and ask for every bucket, so the service learns no row or column.
pub const KEY_EXCHANGE_COUNTS_PER_READ: usize = 64;

/// Why a key exchange could not be written, opened or checked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyExchangeError {
    /// The key is not one a key exchange uses on that side, or the identity is proved not to
    /// hold it. Reading: final, the entry is refused. Writing: the caller chose another key.
    #[error("key {key_id} of identity {identity} {reason}")]
    UnusableKey {
        identity: Identifier,
        key_id: KeyID,
        reason: String,
    },
    /// The initiator and the recipient are one identity. Reading: final.
    #[error("a key exchange is between two identities")]
    SameIdentity,
    /// The entry is not one of this format, or does not open. Final.
    #[error(transparent)]
    Envelope(#[from] KeyExchangeEnvelopeError),
    /// The recipient's key could not be encapsulated to, or a private key handed over to
    /// decapsulate with is not one. Reading: the caller's own failure, the entry is not judged.
    #[error("key encapsulation failed: {0}")]
    Encapsulation(String),
    /// The signer refused or gave something that is not the initiator key's signature.
    /// Reading: final, the entry's signature does not verify. Writing: the caller's signer.
    #[error("the initiator's signature: {0}")]
    Signature(String),
    /// None of the recipient's keys opens the entry: it is for someone else, or not an
    /// exchange (an entry whose ciphertext is not one included). Final.
    #[error("no key of the recipient opens this entry")]
    NotForRecipient,
    /// The entry was read from one bucket and names another. Final.
    #[error("the entry was read from bucket {read_from} and names bucket {named}")]
    WrongBucket { read_from: u8, named: u8 },
    /// The identities given to check the entry are not the ones it names, or were not
    /// fetched. The caller's own failure: the entry is not judged.
    #[error("the entry names initiator {initiator} and recipient {recipient}")]
    OtherParties {
        initiator: Identifier,
        recipient: Identifier,
    },
    /// The recipient's key that opened the entry is not the one the entry names. Final.
    #[error("key {opened_with} opened the entry, which names key {named}")]
    OtherRecipientKey { opened_with: KeyID, named: KeyID },
    /// An identity the entry names does not exist, as proved at or after the block that
    /// appended the entry. Final.
    #[error("the identity {0} the entry names does not exist")]
    IdentityNotFound(Identifier),
    /// The key the entry names of an identity is not among the keys read of it
    /// ([`ProvedKeys`]), so nothing proves whether the identity holds it. The caller's own
    /// failure: the entry is not judged.
    #[error("key {key_id} of identity {identity} the entry names was not read")]
    KeyNotRead { identity: Identifier, key_id: KeyID },
    /// The row given for the initiator is not one of the 16 of the grid
    /// ([`prepare_key_exchange_in_row_with`]). Writing only: the caller's signer gave it. It is
    /// raised from that argument alone, never from an entry's bytes, so it is the caller's own
    /// failure ([`Self::is_callers_own_failure`]) and no entry can produce it.
    #[error("row {0} is not one of the 16 rows of the key exchange buckets")]
    InvalidRow(u8),
    /// The entry was appended at or after the time the network turned ECDSA P-384 off, from
    /// which a P-384 signature no longer proves who wrote an exchange
    /// ([`KeyExchangeSigningCutOff`]). Final: off is latched, so no later proof says otherwise.
    #[error(
        "the entry was appended at {block_time_ms}, at or after {off_since_ms}, when ECDSA P-384 \
         was turned off"
    )]
    SignedAfterCutOff {
        /// The time of the block that appended the entry.
        block_time_ms: TimestampMillis,
        /// The time of the block that turned ECDSA P-384 off.
        off_since_ms: TimestampMillis,
    },
}

impl KeyExchangeError {
    /// Whether reading an entry failed on the caller's own side (its keys, or the identities
    /// it gave), not on the entry: the entry is not judged, and a bucket's cursor does not move
    /// past it. Every other error of opening or checking an entry is final: the entry is
    /// passed over.
    pub fn is_callers_own_failure(&self) -> bool {
        match self {
            Self::Encapsulation(_)
            | Self::OtherParties { .. }
            | Self::KeyNotRead { .. }
            | Self::InvalidRow(_) => true,
            Self::UnusableKey { .. }
            | Self::SameIdentity
            | Self::Envelope(_)
            | Self::Signature(_)
            | Self::NotForRecipient
            | Self::WrongBucket { .. }
            | Self::OtherRecipientKey { .. }
            | Self::IdentityNotFound(_)
            | Self::SignedAfterCutOff { .. } => false,
        }
    }
}

/// When a P-384 signature stopped proving who wrote a key exchange, as the network proves it:
/// the time the `KeyTypeEcdsaP384` emergency switch went off, if it has, and the height of the
/// block the proof is of ([`Sdk::fetch_key_exchange_signing_cut_off`]).
///
/// An exchange proves its sender with a classical signature, which wallets check and the chain
/// does not. The evonodes turn ECDSA P-384 off with that switch once it can no longer be
/// trusted, and from the block that does, a reader refuses every entry appended at or after
/// that block's time ([`KeyExchangeError::SignedAfterCutOff`]). An entry appended before it
/// stays valid: its block time, which its writer did not choose, proves it was signed while
/// P-384 held. A writer reads the cut-off before it signs, and writes nothing once the switch
/// is off: the chain would still store the entry, and no reader would accept it.
///
/// Off is latched: no vote turns the switch back on and its time never changes. So a switch
/// proved off decides every entry, whatever block the proof is of. A switch proved not off
/// decides only the entries appended up to that block: a later entry is not judged
/// ([`KeyExchangeCheck::SigningCutOffNotYetProvable`]) until a newer proof is read.
///
/// A pause of the switch refuses nothing. The status records when a pause ends and not when it
/// began, so "appended during a pause" cannot be proved, and a pause may end without the switch
/// going off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyExchangeSigningCutOff {
    off_since_ms: Option<TimestampMillis>,
    proved_at_height: u64,
}

impl KeyExchangeSigningCutOff {
    /// The cut-off `snapshot`, a proved read of the switches, gives: the status of its
    /// `KeyTypeEcdsaP384` switch and the height of its block. The one way to build a cut-off,
    /// so that no other switch's status, and no height of another read, can stand in. A
    /// snapshot that does not list the switch is of a block where it does not exist yet, so it
    /// is not off there.
    pub fn from_snapshot(snapshot: &EmergencySwitchSnapshot) -> Self {
        Self {
            off_since_ms: snapshot
                .switches()
                .iter()
                .find(|entry| entry.switch() == EmergencySwitch::KeyTypeEcdsaP384)
                .and_then(|entry| entry.status().off_since_ms()),
            proved_at_height: snapshot.block_height(),
        }
    }

    /// The time of the block that turned ECDSA P-384 off, if it is off.
    pub fn off_since_ms(&self) -> Option<TimestampMillis> {
        self.off_since_ms
    }

    /// The height of the block the proof is of.
    pub fn proved_at_height(&self) -> u64 {
        self.proved_at_height
    }

    /// The height of the latest block whose entries this decides: every height once the switch
    /// is off, and the proof's own height while it is not. A reader that holds an entry of a
    /// later block reads the cut-off again.
    pub fn decides_up_to_height(&self) -> u64 {
        match self.off_since_ms {
            Some(_) => u64::MAX,
            None => self.proved_at_height,
        }
    }
}

/// What checking an opened exchange against its two identities gives
/// ([`UnverifiedKeyExchange::verify`]).
#[derive(Debug)]
pub enum KeyExchangeCheck {
    /// The exchange, checked. Verified.
    Verified(KeyExchange),
    /// An identity was proved at a block before the one that appended the entry, so its keys
    /// may predate a change made in that block: nothing is judged. Fetch it again, later or
    /// from another node, and check again. Not yet: never a refusal of the entry.
    NotYetProvable {
        /// The identity proved too early.
        identity: Identifier,
        /// The height of the block that appended the entry: a proof at or after it is needed.
        entry_height: u64,
        /// The height of the block the proof given is of.
        proved_at_height: u64,
    },
    /// The signing cut-off was proved, with ECDSA P-384 not off, at a block before the one that
    /// appended the entry, so the switch may have gone off in between: nothing is judged. Fetch
    /// the cut-off again ([`Sdk::fetch_key_exchange_signing_cut_off`]), later or from another
    /// node, and check again. Not yet: never a refusal of the entry.
    SigningCutOffNotYetProvable {
        /// The height of the block that appended the entry: a proof at or after it is needed.
        entry_height: u64,
        /// The height of the block the proof given is of.
        proved_at_height: u64,
    },
}

impl From<KeyExchangeError> for Error {
    fn from(error: KeyExchangeError) -> Self {
        Error::Generic(format!("key exchange: {error}"))
    }
}

/// What opening an entry as its recipient gives ([`open_key_exchange_as_recipient`]).
#[derive(Debug)]
pub enum RecipientOpening {
    /// One of the recipient's keys opened it: fetch its two identities and
    /// [`UnverifiedKeyExchange::verify`] it, which decides its class.
    Opened(Box<UnverifiedKeyExchange>),
    /// The recipient was proved at a block before the one that appended the entry, so a key
    /// added in between, which the entry may be written to, is not in the proof: no key was
    /// tried and nothing is judged. Fetch the recipient again, later or from another node, and
    /// open again. Not yet: never a refusal of the entry.
    NotYetProvable {
        /// The height of the block that appended the entry: a proof at or after it is needed.
        entry_height: u64,
        /// The height of the block the proof given is of.
        proved_at_height: u64,
    },
    /// No key handed over opens the entry, and a key that may was unavailable
    /// ([`RecipientPrivateKey::Unavailable`]): nothing is judged. Open it again once the wallet
    /// can hand that key over. Not yet: never a refusal of the entry.
    ///
    /// A bucket is shared, so most of its entries are ones no key of the reader opens, and
    /// without the unavailable key a reader cannot tell its own from the rest: every later
    /// entry would end here too. So stop this pass of the bucket, and read on once the key is
    /// available; nothing is lost. A reader checks its candidate keys are available before it
    /// reads pages at all.
    KeyUnavailable {
        /// The first of the recipient's keys that was unavailable.
        key_id: KeyID,
    },
}

/// What a wallet hands over for one of the recipient's keys when an entry is opened
/// ([`open_key_exchange_as_recipient`]).
pub enum RecipientPrivateKey {
    /// The key's private key: the 64-byte ML-KEM seed, then the 48-byte P-384 scalar.
    Held(Zeroizing<[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE]>),
    /// The wallet does not hold the key: it is another wallet's.
    NotHeld,
    /// The wallet holds the key but cannot hand it over now, while it is locked, say.
    Unavailable,
}

/// What a reader needs of one identity to check entries against it
/// ([`Sdk::fetch_key_exchange_keys`]): a proof at or after the block of the latest entry
/// it checks, and the keys those entries name of it. Only these keys are read, so an
/// identity's other keys, however many it holds, never stand in the way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyExchangeKeysNeeded {
    /// The height of the latest block whose entry it checks: a proof at or after it is needed.
    pub at_least_height: u64,
    /// The ids of the identity's keys the entries name.
    pub key_ids: BTreeSet<KeyID>,
}

/// Some keys of one identity as the network proves them, with the height of the block the
/// proof is of: what an entry is checked against ([`UnverifiedKeyExchange::verify`],
/// [`Sdk::fetch_key_exchange_keys`]). Not an identity: never one to open an entry with, which
/// takes the reader's own identity whole ([`Sdk::fetch_key_exchange_own_identity`]).
///
/// It records which keys the read covered, so a key the read did not name is never taken for
/// one proved absent ([`ProvedKey::NotRead`]). It is built only by its constructors.
#[derive(Clone, Debug, PartialEq)]
pub struct ProvedKeys {
    identity_id: Identifier,
    /// Every key the read covered, and only those: the key, or `None` when the identity is
    /// proved not to hold it. `None` when the identity is proved absent.
    keys: Option<BTreeMap<KeyID, Option<IdentityPublicKey>>>,
    proved_at_height: u64,
}

/// What a read of some keys of an identity proves of one key ([`ProvedKeys::key`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProvedKey<'a> {
    /// The identity holds it.
    Held(&'a IdentityPublicKey),
    /// The read named it, and proves the identity does not hold it.
    Absent,
    /// The read did not name it, or proved the identity absent: it proves nothing of the key.
    NotRead,
}

impl ProvedKeys {
    /// A read of the keys `covered` of the identity `identity_id`, which it proves exists, at
    /// the height `proved_at_height`: those of `covered` it holds are in `held`, and the others
    /// are proved absent. A key of `held` outside `covered` is left out: a read covers only
    /// what it named.
    pub fn new(
        identity_id: Identifier,
        covered: &BTreeSet<KeyID>,
        mut held: BTreeMap<KeyID, IdentityPublicKey>,
        proved_at_height: u64,
    ) -> Self {
        Self {
            identity_id,
            keys: Some(
                covered
                    .iter()
                    .map(|key_id| (*key_id, held.remove(key_id)))
                    .collect(),
            ),
            proved_at_height,
        }
    }

    /// A read that proves the identity `identity_id` absent at the height `proved_at_height`.
    pub fn absent(identity_id: Identifier, proved_at_height: u64) -> Self {
        Self {
            identity_id,
            keys: None,
            proved_at_height,
        }
    }

    /// The identity the keys are of.
    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }

    /// The height of the block the proof is of: the earliest, over several reads.
    pub fn proved_at_height(&self) -> u64 {
        self.proved_at_height
    }

    /// Whether the read proves the identity exists.
    pub fn exists(&self) -> bool {
        self.keys.is_some()
    }

    /// What the read proves of the key `key_id`.
    pub fn key(&self, key_id: KeyID) -> ProvedKey<'_> {
        match self.keys.as_ref().and_then(|keys| keys.get(&key_id)) {
            Some(Some(key)) => ProvedKey::Held(key),
            Some(None) => ProvedKey::Absent,
            None => ProvedKey::NotRead,
        }
    }

    /// The ids of the keys the read covered, in order: none for an identity proved absent.
    pub fn covered(&self) -> impl Iterator<Item = KeyID> + '_ {
        self.keys.iter().flat_map(|keys| keys.keys().copied())
    }
}

impl ProvedAtHeight for ProvedKeys {
    fn proved_at_height(&self) -> u64 {
        self.proved_at_height
    }
}

/// One entry of a bucket of the `keyExchange` type, as a proved page gives it
/// ([`Sdk::fetch_key_exchange_page`]): the bucket the page was proved for, the entry's position
/// there, the height and time of the block that appended it, from Drive's header, and its
/// bytes. An exchange opened from it keeps the bucket, the height and the time, so
/// [`UnverifiedKeyExchange::verify`] judges it by its own record and no other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyExchangeEntry {
    /// The bucket the entry was read from.
    pub bucket: u8,
    /// The entry's position in the bucket, from 0 in append order.
    pub position: u64,
    /// The height of the block that appended the entry.
    pub block_height: u64,
    /// The time in milliseconds of the block that appended the entry.
    pub block_time_ms: TimestampMillis,
    /// The entry: `platform_encryption::KEY_EXCHANGE_ENTRY_LEN` (1,371) bytes when it is an
    /// exchange of this format.
    pub data: Vec<u8>,
}

/// A proved page of one bucket of the `keyExchange` type ([`Sdk::fetch_key_exchange_page`]):
/// the bucket the request named, which the proof was verified for, and the page's entries in
/// position order, each carrying that bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyExchangePage {
    /// The bucket the page was proved for.
    pub bucket: u8,
    /// The page's entries, in position order.
    pub entries: Vec<KeyExchangeEntry>,
}

/// The number of entries in every bucket of the `keyExchange` type, proved
/// ([`Sdk::fetch_key_exchange_counts`]), with the height they were proved at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyExchangeCounts {
    /// The number of entries in each bucket, by bucket.
    pub counts: [u64; KEY_EXCHANGE_BUCKETS],
    /// The lowest height the reads of the counts were proved at: every entry appended at or
    /// below it is counted. A reader whose cursor reached a bucket's count has read every
    /// exchange appended to that bucket up to this height, the height a reader of documents
    /// keyed by exchanges is set to
    /// (`private_document_exchange::ExchangeDocumentReader::set_exchanges_read_to`).
    pub proved_at_height: u64,
    /// The block time in milliseconds of the earliest of the reads' proofs, the one at
    /// [`Self::proved_at_height`] or below: how old the counts are, for a writer that refuses
    /// counts too old to rule out an exchange it has not read.
    pub proved_at_time_ms: u64,
}

impl KeyExchangePage {
    /// `page`, a page proved for bucket `bucket`, each of its entries carrying that bucket.
    pub fn new(bucket: u8, page: PrivateDocumentEntries) -> Self {
        Self {
            bucket,
            entries: page
                .entries
                .into_iter()
                .map(|entry: PrivateDocumentEntry| KeyExchangeEntry {
                    bucket,
                    position: entry.position,
                    block_height: entry.block_height,
                    block_time_ms: entry.block_time_ms,
                    data: entry.data,
                })
                .collect(),
        }
    }
}

/// Whether `bounds` let a key be used for the `keyExchange` type, as DPP's
/// `ContractBounds::check_document_type` judges a client's use of a bound key: none, the key
/// exchange contract, or that type of it. A contract group is never taken: its members cannot
/// be seen from the key alone.
fn bounds_authorize_key_exchange(bounds: Option<&ContractBounds>) -> bool {
    bounds.is_none_or(|bounds| {
        bounds.check_document_type(&key_exchange_contract::ID, KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            == DocumentTypeBoundsCheck::Allowed
    })
}

/// What the recipient's key must meet: a DECRYPTION key bound to the `keyExchange` type, the
/// key `requiresIdentityDecryptionBoundedKey` on that type lets an identity register. DPP judges
/// it (`IdentityKeyReferenceRequirements::first_unmet_by`), as it judges a key reference a
/// contract declares. Consensus never sees the exchange itself, which is paid from the shielded
/// pool and signed inside its entry, so no node applies it at use.
fn recipient_key_requirements() -> IdentityKeyReferenceRequirements {
    IdentityKeyReferenceRequirements {
        purpose: Some(Purpose::DECRYPTION),
        bound_to: Some(KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string()),
    }
}

/// Whether `key` is in force at the block time `time_ms`: not disabled at or before it, and not
/// expired at it. `key` is as the identity holds it now: its `disabled_at` and `expires_at` are
/// its current ones, compared with `time_ms` (see [`UnverifiedKeyExchange::verify`] for what
/// that does not establish).
fn in_force_at(key: &IdentityPublicKey, time_ms: TimestampMillis) -> bool {
    key.disabled_at()
        .is_none_or(|disabled_at| disabled_at > time_ms)
        && !key.is_expired_at(time_ms)
}

/// Why `key` is not a key an exchange is written to, `None` when it is: an
/// `ML_KEM_768_ECDH_P384` DECRYPTION key bound to the key exchange contract's `keyExchange`
/// type. Whether it is in force is checked apart, at the time that matters.
fn why_not_recipient_key(key: &IdentityPublicKey) -> Option<String> {
    if key.key_type() != KeyType::ML_KEM_768_ECDH_P384 {
        return Some(format!(
            "is an {} key, not ML_KEM_768_ECDH_P384",
            key.key_type()
        ));
    }
    let requirements = recipient_key_requirements();
    requirements
        .first_unmet_by(key, key_exchange_contract::ID)
        .map(|unmet| {
            format!(
                "does not meet {} {}: it has {}",
                unmet.field(),
                unmet.required(),
                unmet.actual_of(key)
            )
        })
}

/// Why `key` is not a key that signs an exchange, `None` when it is: an `ECDSA_P384`
/// AUTHENTICATION key at MEDIUM with no expiry, unbound or bound so that it may be used for
/// `keyExchange`. Whether it is in force is checked apart.
///
/// MEDIUM is the level at which Platform takes a lasting `ECDSA_P384` key. Above it the type
/// is a temporary key, one made to be handed out for a few days, and a MEDIUM key may carry
/// an expiry too: an exchange outlasts the key that signed it, so a key that is handed out for
/// a time signs none. A budget alone bounds no time, and an exchange spends nothing.
fn why_not_initiator_key(key: &IdentityPublicKey) -> Option<String> {
    if key.key_type() != KeyType::ECDSA_P384 {
        return Some(format!("is an {} key, not ECDSA_P384", key.key_type()));
    }
    if key.purpose() != Purpose::AUTHENTICATION {
        return Some(format!(
            "has purpose {}, not authentication",
            key.purpose().wire_name()
        ));
    }
    if key.security_level() != SecurityLevel::MEDIUM {
        return Some(format!(
            "has security level {}, not MEDIUM",
            key.security_level()
        ));
    }
    if key.expires_at().is_some() {
        return Some("has an expiry, and an exchange outlasts the key that signs it".to_string());
    }
    (!bounds_authorize_key_exchange(key.contract_bounds()))
        .then(|| "is bound to something other than the key exchange contract".to_string())
}

fn unusable(identity: Identifier, key_id: KeyID, reason: impl Into<String>) -> KeyExchangeError {
    KeyExchangeError::UnusableKey {
        identity,
        key_id,
        reason: reason.into(),
    }
}

/// The key `key_id` of `identity`, as proved to be held (`Some`) or not (`None`), if it is held,
/// `why_not` finds nothing against it, and it is in force at the block time `at_ms`.
fn usable_key(
    identity: Identifier,
    key: Option<&IdentityPublicKey>,
    key_id: KeyID,
    at_ms: TimestampMillis,
    why_not: fn(&IdentityPublicKey) -> Option<String>,
) -> Result<&IdentityPublicKey, KeyExchangeError> {
    let key = key.ok_or_else(|| unusable(identity, key_id, "does not exist"))?;
    if let Some(reason) = why_not(key) {
        return Err(unusable(identity, key_id, reason));
    }
    if !in_force_at(key, at_ms) {
        return Err(unusable(
            identity,
            key_id,
            format!("is not in force at {at_ms}"),
        ));
    }
    Ok(key)
}

/// The key `key_id` as `proved`, a read of some keys of an identity, proves it: held (`Some`)
/// or proved absent (`None`). A key the read did not cover proves nothing, and is the caller's
/// own failure ([`KeyExchangeError::KeyNotRead`]).
fn named_key(
    proved: &ProvedKeys,
    key_id: KeyID,
) -> Result<Option<&IdentityPublicKey>, KeyExchangeError> {
    match proved.key(key_id) {
        ProvedKey::Held(key) => Ok(Some(key)),
        ProvedKey::Absent => Ok(None),
        ProvedKey::NotRead => Err(KeyExchangeError::KeyNotRead {
            identity: proved.identity_id(),
            key_id,
        }),
    }
}

/// The key `key_id` of `identity` if an exchange can be written to it at the block time
/// `at_ms`: [`key_exchange_recipient_keys`]'s rule.
pub fn key_exchange_recipient_key(
    identity: &Identity,
    key_id: KeyID,
    at_ms: TimestampMillis,
) -> Result<&IdentityPublicKey, KeyExchangeError> {
    usable_key(
        identity.id(),
        identity.public_keys().get(&key_id),
        key_id,
        at_ms,
        why_not_recipient_key,
    )
}

/// The keys of `identity` an exchange can be written to at the block time `at_ms`, lowest key
/// id first: `ML_KEM_768_ECDH_P384` DECRYPTION keys bound to `keyExchange`, in force. An
/// identity without one cannot be sent a first exchange.
///
/// They are found by going through every key of the identity, as proved. The contract keys
/// query (`getIdentitiesContractKeys`) is not enough on its own: it gives one key per identity
/// and purpose, the newest bound, so an exchange written to an older key that is still in
/// force would not be found through it.
pub fn key_exchange_recipient_keys(
    identity: &Identity,
    at_ms: TimestampMillis,
) -> impl Iterator<Item = &IdentityPublicKey> + '_ {
    identity
        .public_keys()
        .values()
        .filter(move |key| why_not_recipient_key(key).is_none() && in_force_at(key, at_ms))
}

/// The key `key_id` of `identity` if it can sign an exchange at the block time `at_ms`:
/// [`key_exchange_initiator_keys`]'s rule.
pub fn key_exchange_initiator_key(
    identity: &Identity,
    key_id: KeyID,
    at_ms: TimestampMillis,
) -> Result<&IdentityPublicKey, KeyExchangeError> {
    usable_key(
        identity.id(),
        identity.public_keys().get(&key_id),
        key_id,
        at_ms,
        why_not_initiator_key,
    )
}

/// The keys of `identity` that can sign an exchange at the block time `at_ms`, lowest key id
/// first: `ECDSA_P384` AUTHENTICATION keys at MEDIUM with no expiry, unbound or bound to the
/// key exchange contract or its `keyExchange` type, in force. An identity without
/// one adds one before it starts an exchange; it answers over an exchange written to it without
/// one.
pub fn key_exchange_initiator_keys(
    identity: &Identity,
    at_ms: TimestampMillis,
) -> Vec<&IdentityPublicKey> {
    let mut keys: Vec<&IdentityPublicKey> = identity
        .public_keys()
        .values()
        .filter(|key| why_not_initiator_key(key).is_none() && in_force_at(key, at_ms))
        .collect();
    keys.sort_by_key(|key| key.id());
    keys
}

/// The bucket an exchange from `initiator_id` to `recipient_id` is written to: the initiator's
/// private row, which takes its `recovery_secret`, and the recipient's public column.
pub fn key_exchange_bucket(
    recovery_secret: &[u8; 32],
    initiator_id: &Identifier,
    recipient_id: &Identifier,
) -> u8 {
    platform_encryption::key_exchange_bucket(
        platform_encryption::key_exchange_row(recovery_secret, initiator_id.as_bytes()),
        platform_encryption::key_exchange_column(recipient_id.as_bytes()),
    )
}

/// The buckets an identity reads to find every exchange it is part of, 31 of the 256 in
/// ascending order: its column, where exchanges written to it are, and its row, where those it
/// wrote are. A wallet holding several identities reads the union of theirs once.
pub fn key_exchange_buckets_to_scan(
    recovery_secret: &[u8; 32],
    identity_id: &Identifier,
) -> Vec<u8> {
    key_exchange_buckets_of(
        platform_encryption::key_exchange_row(recovery_secret, identity_id.as_bytes()),
        platform_encryption::key_exchange_column(identity_id.as_bytes()),
    )
}

/// [`key_exchange_buckets_to_scan`] of an identity whose private `row` and `column` are known:
/// for a signer that computes the row from the recovery secret it keeps, and hands out only the
/// row. The 31 buckets in ascending order.
pub fn key_exchange_buckets_of(row: u8, column: u8) -> Vec<u8> {
    let mut buckets: Vec<u8> = (0..16u8)
        .map(|other_row| platform_encryption::key_exchange_bucket(other_row, column))
        .chain(
            (0..16u8)
                .map(|other_column| platform_encryption::key_exchange_bucket(row, other_column)),
        )
        .collect();
    buckets.sort_unstable();
    buckets.dedup();
    buckets
}

/// An exchange ready to be signed: everything but the initiator's signature, which signs
/// [`Self::signing_message`].
pub struct PreparedKeyExchange {
    header: KeyExchangeHeader,
    exchange_id: [u8; 32],
    kem_ciphertext: Box<[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]>,
    recovery: [u8; KEY_EXCHANGE_RECOVERY_LEN],
    shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
    signing_message: [u8; 32],
    initiator_key: IdentityPublicKey,
}

impl fmt::Debug for PreparedKeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedKeyExchange")
            .field("header", &self.header)
            .field("initiator_key", &self.initiator_key.id())
            .finish_non_exhaustive()
    }
}

/// A sealed exchange: the entry to append, where, and what it establishes.
pub struct SealedKeyExchange {
    /// The entry, `platform_encryption::KEY_EXCHANGE_ENTRY_LEN` (1,371) bytes.
    pub entry: Vec<u8>,
    /// The bucket to append it to.
    pub bucket: u8,
    /// The exchange's id, derived from its secret (`platform_encryption::key_exchange_id`) and
    /// not stored in the entry.
    pub exchange_id: [u8; 32],
    /// The secret it establishes.
    pub shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

impl fmt::Debug for SealedKeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The id links every use of the exchange, so it is no more printed than the secret is
        f.debug_struct("SealedKeyExchange")
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

/// Prepares an exchange from `initiator` to `recipient`: checks both keys at the block time
/// `at_ms` (the initiator's `initiator_key_id` must sign exchanges, the recipient's
/// `recipient_key_id` must take them), encapsulates to the recipient's key, seals the secret
/// for the initiator under `recovery_secret`, and computes the bucket and the message to sign.
///
/// `rng` gives the encapsulation's randomness, fresh for every exchange, a retry included: it
/// must be a cryptographic generator seeded by the operating system. The exchange's id is
/// derived from the secret the encapsulation gives (`platform_encryption::key_exchange_id`), so
/// no caller chooses it.
pub fn prepare_key_exchange(
    initiator: &Identity,
    initiator_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    recovery_secret: &[u8; 32],
    at_ms: TimestampMillis,
    rng: &mut impl CryptoRng,
) -> Result<PreparedKeyExchange, KeyExchangeError> {
    let mut randomness = Zeroizing::new([0u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE]);
    rng.fill_bytes(randomness.as_mut_slice());
    prepare_key_exchange_with(
        initiator,
        initiator_key_id,
        recipient,
        recipient_key_id,
        recovery_secret,
        at_ms,
        &randomness,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_key_exchange_with(
    initiator: &Identity,
    initiator_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    recovery_secret: &[u8; 32],
    at_ms: TimestampMillis,
    randomness: &[u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
) -> Result<PreparedKeyExchange, KeyExchangeError> {
    let encapsulated = encapsulate_key_exchange(
        initiator,
        initiator_key_id,
        recipient,
        recipient_key_id,
        at_ms,
        randomness,
    )?;
    let row = platform_encryption::key_exchange_row(recovery_secret, initiator.id().as_bytes());
    let recovery = key_exchange_recovery(
        recovery_secret,
        &encapsulated.kem_ciphertext,
        &encapsulated.shared_secret,
    );
    Ok(encapsulated.prepared(row, recovery))
}

impl PreparedKeyExchange {
    /// The 32 bytes the initiator's key signs, as an identity key signs data.
    pub fn signing_message(&self) -> &[u8; 32] {
        &self.signing_message
    }

    /// The initiator's key that signs.
    pub fn initiator_key(&self) -> &IdentityPublicKey {
        &self.initiator_key
    }

    /// The bucket the entry goes to.
    pub fn bucket(&self) -> u8 {
        self.header.bucket
    }

    /// The entry, with `signature` the initiator key's signature over
    /// [`Self::signing_message`]: checked here, so a signer that signed with
    /// another key or another message is caught before anything is paid for.
    pub fn seal(self, signature: &[u8]) -> Result<SealedKeyExchange, KeyExchangeError> {
        let signature: &[u8; KEY_EXCHANGE_SIGNATURE_LEN] = signature.try_into().map_err(|_| {
            KeyExchangeError::Signature(format!(
                "{} bytes, where an ECDSA_P384 signature is {KEY_EXCHANGE_SIGNATURE_LEN}",
                signature.len()
            ))
        })?;
        ecdsa_p384::verify_data_signature(
            &self.signing_message,
            signature,
            self.initiator_key.data().as_slice(),
        )
        .map_err(|e| KeyExchangeError::Signature(e.to_string()))?;
        let entry = seal_key_exchange_entry(
            &self.header,
            &self.kem_ciphertext,
            &self.recovery,
            &self.shared_secret,
            signature,
        );
        Ok(SealedKeyExchange {
            entry,
            bucket: self.header.bucket,
            exchange_id: self.exchange_id,
            shared_secret: self.shared_secret,
        })
    }

    /// [`Self::seal`] with the signature `signer` makes with the initiator's key.
    pub async fn sign_and_seal<S: Signer<IdentityPublicKey>>(
        self,
        signer: &S,
    ) -> Result<SealedKeyExchange, KeyExchangeError> {
        let signature = signer
            .sign(&self.initiator_key, &self.signing_message)
            .await
            .map_err(|e| KeyExchangeError::Signature(e.to_string()))?;
        self.seal(signature.as_slice())
    }
}

/// An opened exchange whose signature and keys are not checked yet: what its body names, and
/// the bucket, height and time of the entry it was opened from, for the caller to fetch the
/// two identities and [`Self::verify`] it.
pub struct UnverifiedKeyExchange {
    header: KeyExchangeHeader,
    exchange_id: [u8; 32],
    signature: Box<[u8; KEY_EXCHANGE_SIGNATURE_LEN]>,
    kem_ciphertext: Box<[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]>,
    recovery: [u8; KEY_EXCHANGE_RECOVERY_LEN],
    shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
    opened_with_key: Option<KeyID>,
    read_from_bucket: u8,
    block_height: u64,
    block_time_ms: TimestampMillis,
}

impl fmt::Debug for UnverifiedKeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnverifiedKeyExchange")
            .field("header", &self.header)
            .field("opened_with_key", &self.opened_with_key)
            .field("read_from_bucket", &self.read_from_bucket)
            .field("block_height", &self.block_height)
            .field("block_time_ms", &self.block_time_ms)
            .finish_non_exhaustive()
    }
}

/// An exchange whose signature and keys are checked.
pub struct KeyExchange {
    /// The exchange's id, derived from its secret. A wallet identifies an exchange by its
    /// initiator and this id; no two exchanges share one.
    pub exchange_id: [u8; 32],
    /// The identity that wrote it.
    pub initiator_id: Identifier,
    /// The identity it is for.
    pub recipient_id: Identifier,
    /// The initiator's key that signed it.
    pub initiator_key_id: KeyID,
    /// The recipient's key it was encapsulated to.
    pub recipient_key_id: KeyID,
    /// The bucket it is in.
    pub bucket: u8,
    /// The secret it establishes.
    pub shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

impl fmt::Debug for KeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The id links every use of the exchange, so it is no more printed than the secret is
        f.debug_struct("KeyExchange")
            .field("initiator_id", &self.initiator_id)
            .field("recipient_id", &self.recipient_id)
            .field("initiator_key_id", &self.initiator_key_id)
            .field("recipient_key_id", &self.recipient_key_id)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

impl KeyExchange {
    /// Whether the exchange is between `one` and `other`, whichever of the two wrote it.
    pub fn is_between(&self, one: &Identifier, other: &Identifier) -> bool {
        (self.initiator_id == *one && self.recipient_id == *other)
            || (self.initiator_id == *other && self.recipient_id == *one)
    }

    /// The key of the documents of `document_type_name` of the contract `contract_id` that
    /// `writer_id`, one of the two parties, writes keyed by this exchange. Every use has its
    /// own key, and both parties compute every one.
    pub fn use_key(
        &self,
        contract_id: &Identifier,
        document_type_name: &str,
        writer_id: &Identifier,
    ) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(platform_encryption::key_exchange_use_key(
            &self.shared_secret,
            &self.exchange_id,
            contract_id.as_bytes(),
            document_type_name,
            writer_id.as_bytes(),
        ))
    }
}

/// Opens `entry` with the secret it establishes, as either party may hold it. `opened_with_key`
/// is the recipient's key whose decapsulation gave the secret, when that is how it was got: the
/// entry must then name that key. An error says the entry is not one this secret reads: pass
/// it over.
pub fn open_key_exchange_with_secret(
    entry: &KeyExchangeEntry,
    shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
    opened_with_key: Option<KeyID>,
) -> Result<UnverifiedKeyExchange, KeyExchangeError> {
    let parts = key_exchange_entry_parts(&entry.data)?;
    let kem_ciphertext = Box::new(*parts.kem_ciphertext);
    let recovery = *parts.recovery;
    let body = open_key_exchange_body(&entry.data, &shared_secret)?;
    Ok(UnverifiedKeyExchange {
        header: body.header,
        exchange_id: body.exchange_id,
        signature: body.signature,
        kem_ciphertext,
        recovery,
        shared_secret,
        opened_with_key,
        read_from_bucket: entry.bucket,
        block_height: entry.block_height,
        block_time_ms: entry.block_time_ms,
    })
}

/// Opens an exchange this wallet wrote, with its recovery secret alone. An entry another wallet
/// wrote does not open. Every error is the entry's, never the caller's: one another wallet
/// wrote, or one of a format this build does not read. Pass it over.
pub fn open_key_exchange_as_initiator(
    entry: &KeyExchangeEntry,
    recovery_secret: &[u8; 32],
) -> Result<UnverifiedKeyExchange, KeyExchangeError> {
    let shared_secret = Zeroizing::new(open_key_exchange_recovery(&entry.data, recovery_secret)?);
    open_key_exchange_with_secret(entry, shared_secret, None)
}

/// The keys of `recipient` to try an entry appended at the block time `block_time_ms` with, in
/// the order to try them: the keys an exchange could have been written to then, the cheapest
/// check first. `recipient` is the identity as proved, every key of it gone through
/// ([`key_exchange_recipient_keys`]), not the one key the contract keys query names. What the key's metadata rules out costs nothing; each key left costs one
/// decapsulation (ML-KEM-768 and ECDH on P-384) and one AEAD check of 3,934 bytes, so an
/// identity holding `n` such keys pays `n` of each for an entry that is not for it. An identity
/// keeps one, and disables a replaced one once its exchanges are read.
pub fn recipient_keys_to_try(
    recipient: &Identity,
    block_time_ms: TimestampMillis,
) -> impl Iterator<Item = &IdentityPublicKey> + '_ {
    key_exchange_recipient_keys(recipient, block_time_ms)
}

/// What decapsulating an entry's ciphertext with one of the recipient's keys gives
/// ([`open_key_exchange_as_recipient_with`]).
pub enum RecipientDecapsulation {
    /// The secret the key's private key gives for the ciphertext.
    Secret(Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>),
    /// The reader does not hold the key: it is another wallet's.
    NotHeld,
    /// The reader holds the key but cannot use it now, while it is locked, say.
    Unavailable,
    /// The ciphertext is not one, which no key changes: the entry's own fault.
    InvalidCiphertext,
}

/// Opens `entry`, written to `recipient`, trying the keys [`recipient_keys_to_try`] gives at
/// the entry's block time with what `private_key` hands over for each
/// ([`RecipientPrivateKey`]): [`open_key_exchange_as_recipient_with`], decapsulating here. A
/// reader whose private keys stay in a signer decapsulates itself through that function.
///
/// The rules and outcomes are [`open_key_exchange_as_recipient_with`]'s.
/// [`KeyExchangeError::Encapsulation`] is this caller's own failure, a private key handed over
/// that is not one.
pub fn open_key_exchange_as_recipient(
    entry: &KeyExchangeEntry,
    recipient: &ProvedIdentity,
    mut private_key: impl FnMut(&IdentityPublicKey) -> RecipientPrivateKey,
) -> Result<RecipientOpening, KeyExchangeError> {
    let opening = open_key_exchange_as_recipient_with(entry, recipient, |key, kem_ciphertext| {
        let decapsulation = match private_key(key) {
            RecipientPrivateKey::Held(private_key) => {
                match ml_kem_768_ecdh_p384::decapsulate(kem_ciphertext, &private_key) {
                    Ok(shared_secret) => Ok(RecipientDecapsulation::Secret(shared_secret)),
                    Err(
                        MlKem768EcdhP384Error::InvalidCiphertextPoint
                        | MlKem768EcdhP384Error::InvalidCiphertextSize(_),
                    ) => Ok(RecipientDecapsulation::InvalidCiphertext),
                    Err(e) => Err(KeyExchangeError::Encapsulation(e.to_string())),
                }
            }
            RecipientPrivateKey::NotHeld => Ok(RecipientDecapsulation::NotHeld),
            RecipientPrivateKey::Unavailable => Ok(RecipientDecapsulation::Unavailable),
        };
        std::future::ready(decapsulation)
    })
    // Every decapsulation here is ready at once, so the opening completes in one poll
    .now_or_never();
    match opening {
        Some(Ok(opening)) => opening,
        Some(Err(failure)) => Err(failure),
        None => Err(KeyExchangeError::Encapsulation(
            "a decapsulation was not ready".to_string(),
        )),
    }
}

/// Opens `entry`, written to `recipient`, trying the keys [`recipient_keys_to_try`] gives at
/// the entry's block time with what `decapsulate` gives for each ([`RecipientDecapsulation`]),
/// for a reader whose private keys stay in a signer: the one place the recipient's opening
/// rules live.
///
/// A key the reader holds but cannot use now is skipped, and the others are tried. When none
/// of them opens the entry, the result is [`RecipientOpening::KeyUnavailable`], never
/// [`KeyExchangeError::NotForRecipient`]: the unavailable key may be the one it was written
/// to. Stop the pass of the bucket there ([`RecipientOpening::KeyUnavailable`]).
///
/// `recipient` is the reader's own identity, whole, as proved
/// ([`Sdk::fetch_key_exchange_own_identity`]): the key an entry was written to is named only
/// inside it, so every key is tried. Never one [`Sdk::fetch_key_exchange_keys`] read,
/// which holds only the keys asked for. Proved at a block before the one that appended the
/// entry, it may lack the key the entry was written to, so no key is tried and the result is
/// [`RecipientOpening::NotYetProvable`], never [`KeyExchangeError::NotForRecipient`].
///
/// The outer error is `decapsulate`'s own failure, the caller's: nothing is judged. The inner
/// result fails only one way: [`KeyExchangeError::NotForRecipient`] covers every entry the
/// recipient cannot read, whose bytes anyone can append: one written to someone else (another
/// identity holding the same key included), one whose ciphertext is not one, one of a format
/// this build does not read: pass it over.
pub async fn open_key_exchange_as_recipient_with<E, F, Fut>(
    entry: &KeyExchangeEntry,
    recipient: &ProvedIdentity,
    mut decapsulate: F,
) -> Result<Result<RecipientOpening, KeyExchangeError>, E>
where
    F: FnMut(&IdentityPublicKey, &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]) -> Fut,
    Fut: std::future::Future<Output = Result<RecipientDecapsulation, E>>,
{
    if recipient.proved_at_height < entry.block_height {
        return Ok(Ok(RecipientOpening::NotYetProvable {
            entry_height: entry.block_height,
            proved_at_height: recipient.proved_at_height,
        }));
    }
    let Some(recipient) = recipient.identity.as_ref() else {
        return Ok(Err(KeyExchangeError::NotForRecipient));
    };
    // An entry of another size or format version is not one this build reads
    let Ok(parts) = key_exchange_entry_parts(&entry.data) else {
        return Ok(Err(KeyExchangeError::NotForRecipient));
    };
    let mut unavailable = None;
    for key in recipient_keys_to_try(recipient, entry.block_time_ms) {
        let shared_secret = match decapsulate(key, parts.kem_ciphertext).await? {
            RecipientDecapsulation::Secret(shared_secret) => shared_secret,
            RecipientDecapsulation::NotHeld => continue,
            RecipientDecapsulation::Unavailable => {
                unavailable.get_or_insert(key.id());
                continue;
            }
            // The entry's ciphertext is not one, for every key: anyone can append such an
            // entry, so it is passed over like any other entry that is not an exchange
            RecipientDecapsulation::InvalidCiphertext => {
                return Ok(Err(KeyExchangeError::NotForRecipient))
            }
        };
        match open_key_exchange_with_secret(entry, shared_secret, Some(key.id())) {
            // Another identity may hold the same key: the entry is for the one it names
            Ok(opened) if opened.recipient_id() == recipient.id() => {
                return Ok(Ok(RecipientOpening::Opened(Box::new(opened))))
            }
            Ok(_) => return Ok(Err(KeyExchangeError::NotForRecipient)),
            // Encapsulated to another of the recipient's keys, or to someone else
            Err(KeyExchangeError::Envelope(KeyExchangeEnvelopeError::BodyDoesNotOpen)) => {}
            // Opened, but not an exchange of this format
            Err(_) => return Ok(Err(KeyExchangeError::NotForRecipient)),
        }
    }
    Ok(match unavailable {
        Some(key_id) => Ok(RecipientOpening::KeyUnavailable { key_id }),
        None => Err(KeyExchangeError::NotForRecipient),
    })
}

impl UnverifiedKeyExchange {
    /// The exchange's id, derived from the secret that opened the entry.
    pub fn exchange_id(&self) -> &[u8; 32] {
        &self.exchange_id
    }

    /// The initiator the entry names, to fetch before [`Self::verify`].
    pub fn initiator_id(&self) -> Identifier {
        Identifier::new(self.header.initiator_id)
    }

    /// The recipient the entry names, to fetch before [`Self::verify`].
    pub fn recipient_id(&self) -> Identifier {
        Identifier::new(self.header.recipient_id)
    }

    /// The height of the block that appended the entry it was opened from: both identities are
    /// fetched proved at or after it ([`Sdk::fetch_key_exchange_keys`]).
    pub fn block_height(&self) -> u64 {
        self.block_height
    }

    /// Adds what checking this exchange needs to `needed`: each of its two identities proved at
    /// or after the entry's block, with the key the entry names of it (the initiator's signing
    /// key, the recipient's key). Entries of a batch add to one map, and
    /// [`Sdk::fetch_key_exchange_keys`] reads each identity once.
    pub fn add_needed(&self, needed: &mut BTreeMap<Identifier, KeyExchangeKeysNeeded>) {
        for (party, key_id) in [
            (self.initiator_id(), self.header.initiator_key_id),
            (self.recipient_id(), self.header.recipient_key_id),
        ] {
            let party = needed.entry(party).or_default();
            party.at_least_height = party.at_least_height.max(self.block_height);
            party.key_ids.insert(key_id);
        }
    }

    /// What the signing cut-off alone settles of this entry, which needs neither identity:
    ///
    /// - `Err(`[`KeyExchangeError::SignedAfterCutOff`]`)`, final, when the entry was appended
    ///   at or after the time ECDSA P-384 was turned off;
    /// - `Ok(Some(`[`KeyExchangeCheck::SigningCutOffNotYetProvable`]`))` when `cut_off` is not
    ///   off and was proved at a block before the one that appended the entry: read it again;
    /// - `Ok(None)` when the cut-off refuses nothing and the identities decide.
    ///
    /// [`Self::verify`] and [`Self::verify_fetched`] judge this first. A reader calls it before
    /// it fetches the identities, so that an entry the cut-off already settles costs no
    /// identity read and cannot be held up by one that fails.
    pub fn check_signing_cut_off(
        &self,
        cut_off: &KeyExchangeSigningCutOff,
    ) -> Result<Option<KeyExchangeCheck>, KeyExchangeError> {
        if let Some(off_since_ms) = cut_off.off_since_ms() {
            if self.block_time_ms >= off_since_ms {
                return Err(KeyExchangeError::SignedAfterCutOff {
                    block_time_ms: self.block_time_ms,
                    off_since_ms,
                });
            }
        }
        if cut_off.decides_up_to_height() < self.block_height {
            return Ok(Some(KeyExchangeCheck::SigningCutOffNotYetProvable {
                entry_height: self.block_height,
                proved_at_height: cut_off.proved_at_height(),
            }));
        }
        Ok(None)
    }

    /// [`Self::verify`] against the identities [`Sdk::fetch_key_exchange_keys`] fetched and
    /// the cut-off [`Sdk::fetch_key_exchange_signing_cut_off`] fetched.
    /// An identity the entry names that was not fetched is the caller's own failure
    /// ([`KeyExchangeError::OtherParties`]), unless the cut-off already settles the entry
    /// ([`Self::check_signing_cut_off`]), which is judged first.
    pub fn verify_fetched(
        &self,
        keys: &BTreeMap<Identifier, ProvedKeys>,
        cut_off: &KeyExchangeSigningCutOff,
    ) -> Result<KeyExchangeCheck, KeyExchangeError> {
        if let Some(settled) = self.check_signing_cut_off(cut_off)? {
            return Ok(settled);
        }
        let proved = |id: Identifier| {
            keys.get(&id).ok_or(KeyExchangeError::OtherParties {
                initiator: self.initiator_id(),
                recipient: self.recipient_id(),
            })
        };
        self.verify(
            proved(self.initiator_id())?,
            proved(self.recipient_id())?,
            cut_off,
        )
    }

    /// Checks the entry against its two identities as the network proves them (`initiator` and
    /// `recipient`, [`Sdk::fetch_key_exchange_keys`]), against the signing cut-off as the
    /// network proves it (`cut_off`, [`Sdk::fetch_key_exchange_signing_cut_off`]), and against
    /// the record it was
    /// opened from ([`KeyExchangeEntry`]): the bucket it was read from, and the height and time
    /// of the block that appended it, which Drive's 16-byte header gives. Never the time of the
    /// response, the reader's clock or a time the entry's own bytes give.
    ///
    /// - The entry was appended before ECDSA P-384 was turned off. This is judged first, as it
    ///   needs neither identity: an entry appended at or after the time the switch went off is
    ///   refused ([`KeyExchangeError::SignedAfterCutOff`]), and one appended after the block a
    ///   cut-off that is not off was proved at is not judged
    ///   ([`KeyExchangeCheck::SigningCutOffNotYetProvable`]).
    /// - Each identity must be proved at or after the block that appended the entry. A node may
    ///   serve a snapshot from the block before (the SDK's default height tolerance), whose keys
    ///   predate a key disabled in that block: for such a proof nothing is judged, and the
    ///   result is [`KeyExchangeCheck::NotYetProvable`], to check again with a newer proof.
    /// - The entry names the bucket it was read from, and the two identities given, which exist.
    /// - The recipient's key that opened it, when one did, is the one it names.
    /// - The initiator's key it names signs exchanges, its signature verifies, and
    ///   the recipient's key it names takes exchanges.
    /// - Each of the two keys was in force at the append time: its `disabled_at`, and for the
    ///   recipient's key its `expires_at`, as the identity holds them now, are after the
    ///   entry's block time. A key disabled or expired later leaves the entry readable; one
    ///   disabled or expired at or before it refuses it. The initiator's key has no expiry: one
    ///   that has is refused whenever it expires.
    ///
    /// This does not establish that the keys were eligible when the entry was appended. Only
    /// their current state is proved: their type, purpose, security level and bounds are their
    /// current ones, and Platform records when a key was disabled, not when it was added, so a
    /// key added after the entry is judged as if it had been there. Adding a key takes the
    /// identity's master key, so a key added later still speaks for the identity's owner. The
    /// recipient key's expiry is the limit it carries now: an identity that extends an expired
    /// recipient key's expiry revives it, so an entry refused against a proof read before the
    /// extension reads against one read after it, once the new expiry is past the entry's
    /// block time. The initiator's key has no such case: Platform gives no expiry to a key
    /// registered without one.
    pub fn verify(
        &self,
        initiator: &ProvedKeys,
        recipient: &ProvedKeys,
        cut_off: &KeyExchangeSigningCutOff,
    ) -> Result<KeyExchangeCheck, KeyExchangeError> {
        if let Some(settled) = self.check_signing_cut_off(cut_off)? {
            return Ok(settled);
        }
        for (named, proved) in [
            (self.initiator_id(), initiator),
            (self.recipient_id(), recipient),
        ] {
            if proved.proved_at_height < self.block_height {
                return Ok(KeyExchangeCheck::NotYetProvable {
                    identity: named,
                    entry_height: self.block_height,
                    proved_at_height: proved.proved_at_height,
                });
            }
        }
        let block_time_ms = self.block_time_ms;
        for (named, proved) in [
            (self.initiator_id(), initiator),
            (self.recipient_id(), recipient),
        ] {
            if !proved.exists() {
                return Err(KeyExchangeError::IdentityNotFound(named));
            }
        }
        if self.header.bucket != self.read_from_bucket {
            return Err(KeyExchangeError::WrongBucket {
                read_from: self.read_from_bucket,
                named: self.header.bucket,
            });
        }
        if initiator.identity_id != self.initiator_id()
            || recipient.identity_id != self.recipient_id()
        {
            return Err(KeyExchangeError::OtherParties {
                initiator: self.initiator_id(),
                recipient: self.recipient_id(),
            });
        }
        if self.header.initiator_id == self.header.recipient_id {
            return Err(KeyExchangeError::SameIdentity);
        }
        if let Some(opened_with) = self.opened_with_key {
            if opened_with != self.header.recipient_key_id {
                return Err(KeyExchangeError::OtherRecipientKey {
                    opened_with,
                    named: self.header.recipient_key_id,
                });
            }
        }
        // A key only a read naming it proves held or not: one not read refuses nothing
        let recipient_key = named_key(recipient, self.header.recipient_key_id)?;
        let initiator_key = named_key(initiator, self.header.initiator_key_id)?;
        usable_key(
            recipient.identity_id,
            recipient_key,
            self.header.recipient_key_id,
            block_time_ms,
            why_not_recipient_key,
        )?;
        let initiator_key = usable_key(
            initiator.identity_id,
            initiator_key,
            self.header.initiator_key_id,
            block_time_ms,
            why_not_initiator_key,
        )?;
        let message = key_exchange_signing_message(
            &key_exchange_contract::ID_BYTES,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
            &self.exchange_id,
            &self.header,
            &self.kem_ciphertext,
            &self.recovery,
        );
        ecdsa_p384::verify_data_signature(
            &message,
            self.signature.as_slice(),
            initiator_key.data().as_slice(),
        )
        .map_err(|e| KeyExchangeError::Signature(e.to_string()))?;
        Ok(KeyExchangeCheck::Verified(KeyExchange {
            exchange_id: self.exchange_id,
            initiator_id: self.initiator_id(),
            recipient_id: self.recipient_id(),
            initiator_key_id: self.header.initiator_key_id,
            recipient_key_id: self.header.recipient_key_id,
            bucket: self.header.bucket,
            shared_secret: Zeroizing::new(*self.shared_secret),
        }))
    }
}

/// The path of the `keyExchange` type's stores: one store per bucket, keyed by its one-byte
/// number. Drive's helper for a document type's path is internal to it; the count API the
/// bindings need (#6887) is where a shared one belongs.
fn key_exchange_stores_path() -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::DataContractDocuments as u8],
        key_exchange_contract::ID_BYTES.to_vec(),
        vec![1],
        KEY_EXCHANGE_DOCUMENT_TYPE_NAME.as_bytes().to_vec(),
    ]
}

/// The four proved reads that give the count of every bucket, 64 buckets each. Each bucket's
/// key is the one Drive keeps its store at (`private_document_store_key`).
pub fn key_exchange_count_queries() -> Result<Vec<KeysInPath>, Error> {
    (0..KEY_EXCHANGE_BUCKETS as u16)
        .collect::<Vec<u16>>()
        .chunks(KEY_EXCHANGE_COUNTS_PER_READ)
        .map(|buckets| {
            Ok(KeysInPath {
                path: key_exchange_stores_path(),
                keys: buckets
                    .iter()
                    .map(|bucket| private_document_store_key(*bucket).map(|key| vec![key]))
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect()
}

/// The counts the reads of [`key_exchange_count_queries`] give, each read the elements of its
/// buckets with its response's metadata: proved as of the lowest height and the earliest block
/// time among the reads, whichever read they come from.
fn key_exchange_counts_of(
    reads: impl IntoIterator<Item = (Elements, ResponseMetadata)>,
) -> Result<KeyExchangeCounts, Error> {
    let mut counts = [0u64; KEY_EXCHANGE_BUCKETS];
    let mut proved_at_height = u64::MAX;
    let mut proved_at_time_ms = u64::MAX;
    for (elements, metadata) in reads {
        proved_at_height = proved_at_height.min(metadata.height);
        proved_at_time_ms = proved_at_time_ms.min(metadata.time_ms);
        for (key, element) in elements {
            let [bucket] = key.as_slice() else {
                return Err(Error::Generic(format!(
                    "a key exchange bucket count under the key {}, which is not one byte",
                    hex::encode(&key)
                )));
            };
            match element {
                Some(Element::PrivateDocumentStore(count, ..)) => counts[*bucket as usize] = count,
                Some(other) => {
                    return Err(Error::Generic(format!(
                        "bucket {bucket} of the key exchanges is not a private document \
                             store: {other:?}"
                    )))
                }
                None => {
                    return Err(Error::Generic(format!(
                        "bucket {bucket} of the key exchanges does not exist"
                    )))
                }
            }
        }
    }
    Ok(KeyExchangeCounts {
        counts,
        proved_at_height,
        proved_at_time_ms,
    })
}

/// Where a reader is in each bucket: the position of the next entry to read. A bucket's cursor
/// moves only once a verified page of it has been processed ([`Self::advance`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyExchangeCursors {
    next: Vec<u64>,
}

impl Default for KeyExchangeCursors {
    fn default() -> Self {
        Self {
            next: vec![0; KEY_EXCHANGE_BUCKETS],
        }
    }
}

impl KeyExchangeCursors {
    /// Cursors at the start of every bucket: a restore without a verified starting point.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cursors from saved positions, one per bucket.
    pub fn from_positions(positions: [u64; KEY_EXCHANGE_BUCKETS]) -> Self {
        Self {
            next: positions.to_vec(),
        }
    }

    /// The saved positions, one per bucket.
    pub fn positions(&self) -> [u64; KEY_EXCHANGE_BUCKETS] {
        self.next.clone().try_into().expect("one cursor per bucket")
    }

    /// The position of the next entry to read in `bucket`.
    pub fn next_position(&self, bucket: u8) -> u64 {
        self.next[bucket as usize]
    }

    /// The buckets among `buckets` whose verified count, in `counts`, is past the cursor: the
    /// ones with entries not read yet.
    pub fn buckets_to_read(
        &self,
        counts: &[u64; KEY_EXCHANGE_BUCKETS],
        buckets: impl IntoIterator<Item = u8>,
    ) -> Vec<u8> {
        buckets
            .into_iter()
            .filter(|bucket| counts[*bucket as usize] > self.next[*bucket as usize])
            .collect()
    }

    /// Moves the cursor of the bucket `page` was proved for past it, a verified page the caller
    /// has processed: call it only when every entry of the page ended verified or final (see
    /// the module's classes). An entry not yet read, or a failure of the caller's own, keeps
    /// the cursor where it is, so the page is read again. A page starting elsewhere than the
    /// cursor moves nothing: it does not prove the entries between them were read.
    pub fn advance(&mut self, page: &KeyExchangePage) {
        let cursor = &mut self.next[page.bucket as usize];
        if page.entries.first().map(|entry| entry.position) != Some(*cursor) {
            return;
        }
        if let Some(last) = page.entries.last() {
            *cursor = last.position + 1;
        }
    }
}

/// [`Sdk::fetch_key_exchange_keys`] with `fetch` reading the named keys of one identity:
/// each identity `needed` lists proved at or after its height, batched as every reader's
/// identities are (`fetch_proved_each`). Any failed read fails the batch.
async fn key_exchange_keys<F, Fut>(
    needed: &BTreeMap<Identifier, KeyExchangeKeysNeeded>,
    fetch: F,
) -> Result<BTreeMap<Identifier, ProvedKeys>, Error>
where
    F: Fn(Identifier, BTreeSet<KeyID>) -> Fut + Sync,
    Fut: std::future::Future<Output = Result<ProvedKeys, Error>> + Send,
{
    let needed = needed
        .iter()
        .map(|(identity_id, needed)| (*identity_id, needed.at_least_height, needed.key_ids.clone()))
        .collect();
    fetch_proved_each(needed, |identity_id, key_ids: &BTreeSet<KeyID>| {
        fetch(identity_id, key_ids.clone())
    })
    .await
}

/// The keys `key_ids` of the identity `identity_id`, proved: `IdentityWithKeys` reads naming
/// them, at most as many as one answer holds each (`max_returned_elements`). A proof of the
/// identity's absence in any read makes it absent. Otherwise the keys are put together, with
/// the height of the earliest read: reads of several blocks are sound, as each key is judged by
/// its own proof, taken at or after the entry's block, and the earliest height is the one held
/// to the entry's.
async fn fetch_identity_keys(
    sdk: &Sdk,
    identity_id: Identifier,
    key_ids: BTreeSet<KeyID>,
) -> Result<ProvedKeys, Error> {
    let per_read = (sdk.version().drive_abci.query.max_returned_elements as usize).max(1);
    let key_ids: Vec<KeyID> = key_ids.into_iter().collect();
    let chunks: Vec<&[KeyID]> = if key_ids.is_empty() {
        vec![&[]]
    } else {
        key_ids.chunks(per_read).collect()
    };
    // Every key asked for is covered: held, or proved absent by the read that named it
    let mut covered = BTreeSet::new();
    let mut held = BTreeMap::new();
    let mut proved_at_height = u64::MAX;
    for chunk in chunks {
        let query = IdentityWithKeysQuery::by_id(identity_id).with_keys(
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                key_ids: chunk.iter().copied().collect(),
                ..Default::default()
            }),
        );
        let (read, metadata) = IdentityWithKeys::fetch_with_metadata(sdk, query, None).await?;
        let Some(read) = read else {
            return Ok(ProvedKeys::absent(identity_id, metadata.height));
        };
        proved_at_height = proved_at_height.min(metadata.height);
        covered.extend(chunk.iter().copied());
        held.extend(read.public_keys);
    }
    Ok(ProvedKeys::new(
        identity_id,
        &covered,
        held,
        proved_at_height,
    ))
}

/// The gRPC method the bucket counts are read with.
const GET_PATH_ELEMENTS_METHOD: &str = "get_path_elements";

/// The gRPC method a page of a bucket is read with.
const GET_PRIVATE_DOCUMENT_ENTRIES_METHOD: &str = "get_private_document_entries";

/// The gRPC method the signing cut-off is read with.
const GET_EMERGENCY_SWITCHES_METHOD: &str = "get_emergency_switches";

/// What reading the key exchanges with `method` needs: protocol version 16, which installs the
/// key exchange contract and its 256 stores. Before it a count reads stores that do not exist,
/// and a page of bucket 0, which request V0 reads, is asked of a contract that does not exist.
fn key_exchange_requirement(method: &'static str) -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION,
        method,
        feature: Some("key exchanges"),
    }
}

impl Sdk {
    /// The number of entries in every bucket of the `keyExchange` type, proved: four reads of
    /// 64 bucket counts each, so the node is asked for every bucket and learns none a wallet
    /// reads. A wallet then reads pages only of the buckets whose count passed its cursor
    /// ([`KeyExchangeCursors::buckets_to_read`]). The counts carry the lowest height and the
    /// earliest block time the four reads were proved at
    /// ([`KeyExchangeCounts::proved_at_height`], [`KeyExchangeCounts::proved_at_time_ms`]).
    ///
    /// Below protocol version 16, where the contract and its stores do not exist yet, the call
    /// is refused with [`Error::ProtocolVersionNotActive`] before any store is read: the SDK
    /// may first ask the network which version it runs.
    pub async fn fetch_key_exchange_counts(&self) -> Result<KeyExchangeCounts, Error> {
        self.establish_protocol_requirement(
            key_exchange_requirement(GET_PATH_ELEMENTS_METHOD),
            None,
        )
        .await?;
        let mut reads = Vec::new();
        for query in key_exchange_count_queries()? {
            reads.push(Element::fetch_many_with_metadata(self, query, None).await?);
        }
        key_exchange_counts_of(reads)
    }

    /// The identities `needed` lists, each with only the keys it names of it, proved at or
    /// after the height listed ([`UnverifiedKeyExchange::add_needed`]): fetched a few at a
    /// time, and once more when a node served a proof from an earlier block (the SDK's height
    /// tolerance). A proof still earlier the second time fails the fetch with the retryable
    /// `Error::StaleNode(StaleNodeError::Height)`. Every failed read fails the fetch, to read
    /// again later: none of them refuses an entry.
    ///
    /// Each identity is read as an `IdentityWithKeys` naming its keys, so its answer is small
    /// however many keys it holds, and a key it does not hold is proved absent: an entry naming
    /// one is refused ([`KeyExchangeError::UnusableKey`], final). What it gives is
    /// [`ProvedKeys`], for [`UnverifiedKeyExchange::verify_fetched`], never an identity: an
    /// entry is opened as its recipient with the reader's own identity whole
    /// ([`Self::fetch_key_exchange_own_identity`]). The private
    /// contact request reader proves its identities against an entry's height the same way.
    ///
    /// The node that serves these fetches learns which identities, and which of their keys, are
    /// asked for. Fetched to check an entry of a page it served, they let it link that entry to
    /// its two parties, which the chain does not record. Proofs keep the answers honest; they
    /// do not hide the questions.
    pub async fn fetch_key_exchange_keys(
        &self,
        needed: &BTreeMap<Identifier, KeyExchangeKeysNeeded>,
    ) -> Result<BTreeMap<Identifier, ProvedKeys>, Error> {
        key_exchange_keys(needed, |identity_id, key_ids| {
            fetch_identity_keys(self, identity_id, key_ids)
        })
        .await
    }

    /// The reader's own identity `identity_id`, whole, as the network proves it, read once,
    /// which a node may serve from the block before the latest: what
    /// [`open_key_exchange_as_recipient`] tries every key of. The reader controls its keys, so
    /// it is read whole; a failed read is an error, to read again later.
    pub async fn fetch_key_exchange_own_identity(
        &self,
        identity_id: Identifier,
    ) -> Result<ProvedIdentity, Error> {
        fetch_proved_identity(self, identity_id, None).await
    }

    /// The keys `key_ids` of the identity `identity_id`, proved, read once, which a node may
    /// serve from the block before the latest: for a reader that fetches the identities itself
    /// and checks each proof's height against the entry's. A key the identity does not hold is
    /// proved absent; any failed read is an error, to read again later.
    pub async fn fetch_key_exchange_identity_keys(
        &self,
        identity_id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, Error> {
        fetch_identity_keys(self, identity_id, key_ids.clone()).await
    }

    /// When a P-384 signature stopped proving who wrote a key exchange, as the network proves
    /// it now: one proved read of where the emergency switches stand
    /// ([`Sdk::emergency_switch_snapshot`]), which a node may serve from the block before the
    /// latest. A reader checks every entry against it ([`UnverifiedKeyExchange::verify`]), and
    /// reads it again for an entry of a later block while the switch is not off
    /// ([`KeyExchangeSigningCutOff::decides_up_to_height`]). A failed read is an error, to
    /// read again later: it refuses no entry.
    ///
    /// The answer never goes back: it is of the latest block this SDK, or a clone of it, has
    /// read the switches at, this read included. So a read served from an older block cannot
    /// undo a switch this SDK has already seen off, and a writer that read its buckets with
    /// this SDK signs on evidence at least as new as its reader's.
    ///
    /// Below protocol version 16 the call is refused with [`Error::ProtocolVersionNotActive`]
    /// before anything is read: the SDK may first ask the network which version it runs.
    pub async fn fetch_key_exchange_signing_cut_off(
        &self,
    ) -> Result<KeyExchangeSigningCutOff, Error> {
        self.establish_protocol_requirement(
            key_exchange_requirement(GET_EMERGENCY_SWITCHES_METHOD),
            None,
        )
        .await?;
        let snapshot = self.latest_emergency_switch_snapshot().await?;
        Ok(KeyExchangeSigningCutOff::from_snapshot(&snapshot))
    }

    /// A proved page of bucket `bucket` of the `keyExchange` type, from `start_position`.
    /// Each entry carries the bucket and the height and time of the block that appended it,
    /// which [`UnverifiedKeyExchange::verify`] judges the keys at.
    ///
    /// The page is verified against the key exchange contract the context provider holds; a
    /// provider that holds none is given it first ([`Sdk::fetch_private_document_contract`]).
    /// Below protocol version 16 the call is refused with [`Error::ProtocolVersionNotActive`]
    /// before any store is read: the SDK may first ask the network which version it runs.
    ///
    /// The request names the bucket, so the node that serves it learns which buckets a reader
    /// reads: over time, its row and its column.
    pub async fn fetch_key_exchange_page(
        &self,
        bucket: u8,
        start_position: u64,
    ) -> Result<KeyExchangePage, Error> {
        self.establish_protocol_requirement(
            key_exchange_requirement(GET_PRIVATE_DOCUMENT_ENTRIES_METHOD),
            None,
        )
        .await?;
        self.fetch_private_document_contract(
            key_exchange_contract::ID,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
        )
        .await?;
        let query = PrivateDocumentEntriesQuery::new(
            key_exchange_contract::ID,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
            start_position,
        )
        .in_bucket(u16::from(bucket));
        let page = PrivateDocumentEntries::fetch(self, query)
            .await?
            .ok_or_else(|| {
                Error::Generic(format!(
                    "no page of bucket {bucket} of the key exchanges from position {start_position}"
                ))
            })?;
        Ok(KeyExchangePage::new(bucket, page))
    }
}

// -------------------------------------------------------------------------
// Writing an exchange from a wallet whose secrets stay in a signer: the
// recipient's key read with a bound, and an exchange prepared without the
// sender recovery secret.
// -------------------------------------------------------------------------

/// How many pages of a recipient's keys [`Sdk::fetch_key_exchange_recipient_key`] reads, at
/// most, when the key the contract names as its current one cannot be written to. A page holds
/// as many keys as one answer does (`max_returned_elements`). A writer reads another identity
/// here, which may hold any number of keys, so it never reads them all: past the bound the
/// read says it cannot tell ([`KeyExchangeRecipientKeyRead::Unsettled`]).
pub const KEY_EXCHANGE_RECIPIENT_KEY_PAGES: usize = 2;

/// The block a proved read is of: its height and its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyExchangeProvedAt {
    /// The height of the block the proof is of.
    pub height: u64,
    /// The time in milliseconds of the block the proof is of.
    pub time_ms: TimestampMillis,
}

/// What a writer's read of the key to write an exchange to gives
/// ([`Sdk::fetch_key_exchange_recipient_key`]). The first three are proved, at the block they
/// name; the last proves nothing.
///
/// | Class | What the writer does | Outcomes |
/// | --- | --- | --- |
/// | A key | writes to it | [`Self::Key`] |
/// | Final at that block | does not write | [`Self::IdentityNotFound`], [`Self::NoUsableKey`] |
/// | Cannot tell | does not write, may read again | [`Self::Unsettled`], and every failed read (the error) |
///
/// A read that fails, one a node served stale, and one that stopped at the bound never say the
/// recipient has no key: only a proof of every key it holds does.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyExchangeRecipientKeyRead {
    /// A key of the recipient an exchange can be written to, as proved.
    Key {
        /// The key.
        key: IdentityPublicKey,
        /// The block the read that holds it is of.
        proved_at: KeyExchangeProvedAt,
    },
    /// The recipient is proved not to exist.
    IdentityNotFound {
        /// The block the proof is of.
        proved_at: KeyExchangeProvedAt,
    },
    /// Every key of the recipient was read, at one block, and none is one an exchange can be
    /// written to: it adds one before anybody can write to it.
    NoUsableKey {
        /// The block the keys were read at.
        proved_at: KeyExchangeProvedAt,
    },
    /// No key was found, and the keys read do not prove there is none: the recipient holds
    /// more keys than [`KEY_EXCHANGE_RECIPIENT_KEY_PAGES`] pages (`more_keys`), its pages
    /// were of different blocks, or a page was proved before the first read, which it could
    /// contradict. Nothing is proved about the keys not read. Such pages may read at one block
    /// the next time; a recipient past the bound reads the same.
    Unsettled {
        /// How many keys were read.
        keys_read: usize,
        /// Whether keys were left unread at the bound.
        more_keys: bool,
    },
}

/// What preparing an exchange needs once both keys are checked and the secret is encapsulated,
/// before anything of the initiator's seed is used: the row and the recovery block.
struct EncapsulatedKeyExchange {
    initiator_id: Identifier,
    recipient_id: Identifier,
    initiator_key: IdentityPublicKey,
    recipient_key_id: KeyID,
    kem_ciphertext: Box<[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]>,
    shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

/// Checks both keys at the block time `at_ms` and encapsulates to the recipient's with
/// `randomness`: the part of preparing an exchange every writer shares.
fn encapsulate_key_exchange(
    initiator: &Identity,
    initiator_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    at_ms: TimestampMillis,
    randomness: &[u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
) -> Result<EncapsulatedKeyExchange, KeyExchangeError> {
    if initiator.id() == recipient.id() {
        return Err(KeyExchangeError::SameIdentity);
    }
    let initiator_key = key_exchange_initiator_key(initiator, initiator_key_id, at_ms)?.clone();
    let recipient_key = key_exchange_recipient_key(recipient, recipient_key_id, at_ms)?;
    let (kem_ciphertext, shared_secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
        recipient_key.data().as_slice(),
        randomness,
    )
    .map_err(|e| KeyExchangeError::Encapsulation(e.to_string()))?;
    let kem_ciphertext: Box<[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]> = kem_ciphertext
        .into_boxed_slice()
        .try_into()
        .map_err(|_| KeyExchangeError::Encapsulation("a ciphertext of another size".to_string()))?;
    Ok(EncapsulatedKeyExchange {
        initiator_id: initiator.id(),
        recipient_id: recipient.id(),
        initiator_key,
        recipient_key_id,
        kem_ciphertext,
        shared_secret,
    })
}

impl EncapsulatedKeyExchange {
    /// The exchange ready to be signed, in the bucket of the initiator's `row` and the
    /// recipient's column, carrying `recovery`, the secret sealed for the initiator.
    fn prepared(self, row: u8, recovery: [u8; KEY_EXCHANGE_RECOVERY_LEN]) -> PreparedKeyExchange {
        let exchange_id = key_exchange_id(&self.shared_secret);
        let header = KeyExchangeHeader {
            initiator_id: self.initiator_id.to_buffer(),
            recipient_id: self.recipient_id.to_buffer(),
            initiator_key_id: self.initiator_key.id(),
            recipient_key_id: self.recipient_key_id,
            bucket: platform_encryption::key_exchange_bucket(
                row,
                platform_encryption::key_exchange_column(self.recipient_id.as_bytes()),
            ),
        };
        let signing_message = key_exchange_signing_message(
            &key_exchange_contract::ID_BYTES,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
            &exchange_id,
            &header,
            &self.kem_ciphertext,
            &recovery,
        );
        PreparedKeyExchange {
            header,
            exchange_id,
            kem_ciphertext: self.kem_ciphertext,
            recovery,
            shared_secret: self.shared_secret,
            signing_message,
            initiator_key: self.initiator_key,
        }
    }
}

/// [`prepare_key_exchange`] for a writer whose sender recovery secret stays in a signer: the
/// initiator's private `row` is given (`platform_encryption::key_exchange_row`, which the
/// signer computes), and the recovery block comes from `seal_recovery`, called once with the
/// ciphertext and the secret the encapsulation gave
/// (`platform_encryption::key_exchange_recovery` under the sender recovery secret). The one
/// place a writer's preparing rules live: the same key checks, the same bucket and the same
/// message to sign as [`prepare_key_exchange`], which holds the secret itself.
///
/// `at_ms` and `rng` are [`prepare_key_exchange`]'s. The randomness is drawn before anything
/// is awaited.
///
/// The outer error is `seal_recovery`'s own failure, the caller's: nothing was prepared. The
/// inner result is [`prepare_key_exchange`]'s, and [`KeyExchangeError::InvalidRow`] for a `row`
/// that is not one of the 16.
///
/// Nothing here can check the recovery block, which only the sender recovery secret opens. A
/// writer has its signer open the sealed entry again before it pays for it
/// (`platform_encryption::open_key_exchange_recovery`): an entry whose recovery block does not
/// give its secret back is one the seed alone would never recover.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_key_exchange_in_row_with<E, F, Fut>(
    initiator: &Identity,
    initiator_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    row: u8,
    at_ms: TimestampMillis,
    rng: &mut (impl CryptoRng + Send),
    seal_recovery: F,
) -> Result<Result<PreparedKeyExchange, KeyExchangeError>, E>
where
    F: FnOnce(&[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN], &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]) -> Fut,
    Fut: std::future::Future<Output = Result<[u8; KEY_EXCHANGE_RECOVERY_LEN], E>>,
{
    let mut randomness = Zeroizing::new([0u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE]);
    rng.fill_bytes(randomness.as_mut_slice());
    prepare_key_exchange_in_row_from(
        initiator,
        initiator_key_id,
        recipient,
        recipient_key_id,
        row,
        at_ms,
        &randomness,
        seal_recovery,
    )
    .await
}

/// [`prepare_key_exchange_in_row_with`] with the encapsulation's `randomness` given.
#[allow(clippy::too_many_arguments)]
async fn prepare_key_exchange_in_row_from<E, F, Fut>(
    initiator: &Identity,
    initiator_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    row: u8,
    at_ms: TimestampMillis,
    randomness: &[u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
    seal_recovery: F,
) -> Result<Result<PreparedKeyExchange, KeyExchangeError>, E>
where
    F: FnOnce(&[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN], &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]) -> Fut,
    Fut: std::future::Future<Output = Result<[u8; KEY_EXCHANGE_RECOVERY_LEN], E>>,
{
    if row >= KEY_EXCHANGE_ROWS {
        return Ok(Err(KeyExchangeError::InvalidRow(row)));
    }
    let encapsulated = match encapsulate_key_exchange(
        initiator,
        initiator_key_id,
        recipient,
        recipient_key_id,
        at_ms,
        randomness,
    ) {
        Ok(encapsulated) => encapsulated,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let recovery = seal_recovery(&encapsulated.kem_ciphertext, &encapsulated.shared_secret).await?;
    Ok(Ok(encapsulated.prepared(row, recovery)))
}

/// The rows of the grid of key exchange buckets: 16, of 16 columns each.
const KEY_EXCHANGE_ROWS: u8 = 16;

/// The key of `keys`, some keys of an identity as one proved read holds them, to write an
/// exchange to at the block time `at_ms`: [`key_exchange_recipient_keys`]'s rule, and of
/// several the one with the highest key id, the one added last by an identity that numbers its
/// keys in order.
fn recipient_key_to_write_to(
    keys: impl IntoIterator<Item = IdentityPublicKey>,
    at_ms: TimestampMillis,
) -> Option<IdentityPublicKey> {
    keys.into_iter()
        .filter(|key| why_not_recipient_key(key).is_none() && in_force_at(key, at_ms))
        .max_by_key(|key| key.id())
}

impl Sdk {
    /// The key of the identity `recipient_id` to write an exchange to, proved, without reading
    /// the identity whole: what a writer needs of an identity that is not its own.
    ///
    /// 1. One small read names the key the key exchange contract keeps as the recipient's
    ///    current one: the DECRYPTION key bound to `keyExchange` it registered last
    ///    (`requiresIdentityDecryptionBoundedKey`). When an exchange can be written to it
    ///    ([`key_exchange_recipient_keys`]'s rule), it is the answer.
    /// 2. That reference stays on a key that was disabled since, while an older key may still
    ///    be in force. So when the first read gives no such key, the recipient's keys are read
    ///    page by page, keys only, at most [`KEY_EXCHANGE_RECIPIENT_KEY_PAGES`] pages, and the
    ///    answer is the key with the highest id among those an exchange can be written to.
    ///
    /// Each key is judged at the later of `at_ms`, the writer's clock, and the time of the
    /// block its read is of. A key found is proved by its own read, whatever the other pages
    /// hold. "None" is proved only by every page, read at one block: pages of different blocks,
    /// and a recipient with more keys than the bound, give
    /// [`KeyExchangeRecipientKeyRead::Unsettled`], never
    /// [`KeyExchangeRecipientKeyRead::NoUsableKey`]. A failed read is the error, to read again:
    /// it says nothing of the recipient.
    ///
    /// No page contradicts the first read. A node may serve a page from the block before it
    /// (the SDK's height tolerance), where a key the first read proved disabled still reads as
    /// in force, or where the identity does not exist yet. So a page proved before the first
    /// read is read once more, and when it is still older, or says the identity is absent, the
    /// answer is [`KeyExchangeRecipientKeyRead::Unsettled`]: neither a key nor a verdict.
    ///
    /// The proof is of the block [`KeyExchangeProvedAt`] names, which a node that is behind
    /// may serve from the past. The writer decides how old a read it writes from.
    ///
    /// The node that serves this read learns which identity the writer is about to write to;
    /// an append to that identity's column soon after lets it link the two.
    pub async fn fetch_key_exchange_recipient_key(
        &self,
        recipient_id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, Error> {
        let current = IdentityWithKeysQuery::by_id(recipient_id).with_keys(
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                current_contract_bound: BTreeSet::from([ContractBoundKeyKind {
                    contract_id: key_exchange_contract::ID_BYTES,
                    document_type_name: Some(KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string()),
                    purpose: Purpose::DECRYPTION,
                }]),
                ..Default::default()
            }),
        );
        let (read, metadata) = IdentityWithKeys::fetch_with_metadata(self, current, None).await?;
        let proved_at = KeyExchangeProvedAt {
            height: metadata.height,
            time_ms: metadata.time_ms,
        };
        let Some(read) = read else {
            return Ok(KeyExchangeRecipientKeyRead::IdentityNotFound { proved_at });
        };
        if let Some(key) =
            recipient_key_to_write_to(read.public_keys.into_values(), at_ms.max(proved_at.time_ms))
        {
            return Ok(KeyExchangeRecipientKeyRead::Key { key, proved_at });
        }

        let mut found: Option<(IdentityPublicKey, KeyExchangeProvedAt)> = None;
        let mut pages_at: Option<KeyExchangeProvedAt> = None;
        let mut of_one_block = true;
        let mut every_key_read = false;
        let mut keys_read = 0usize;
        let mut start_after = None;
        // The first read proved the identity exists and what its current key is: a page proved
        // before it could show a key since disabled as in force, or no identity at all
        let first_read_at = proved_at.height;
        for _ in 0..KEY_EXCHANGE_RECIPIENT_KEY_PAGES {
            let query = IdentityKeysPageQuery {
                identity_id: recipient_id,
                start_after,
            };
            let (mut page, mut metadata) =
                IdentityKeysPage::fetch_with_metadata(self, query, None).await?;
            if metadata.height < first_read_at {
                (page, metadata) = IdentityKeysPage::fetch_with_metadata(self, query, None).await?;
            }
            let proved_at = KeyExchangeProvedAt {
                height: metadata.height,
                time_ms: metadata.time_ms,
            };
            let Some(page) = page.filter(|_| proved_at.height >= first_read_at) else {
                return Ok(KeyExchangeRecipientKeyRead::Unsettled {
                    keys_read,
                    more_keys: false,
                });
            };
            of_one_block &= pages_at.get_or_insert(proved_at).height == proved_at.height;
            keys_read += page.public_keys.len();
            let next_start_after = page.next_start_after;
            if let Some(key) = recipient_key_to_write_to(
                page.public_keys.into_values(),
                at_ms.max(proved_at.time_ms),
            ) {
                if found
                    .as_ref()
                    .is_none_or(|(highest, _)| highest.id() < key.id())
                {
                    found = Some((key, proved_at));
                }
            }
            match next_start_after {
                Some(next) => start_after = Some(next),
                None => {
                    every_key_read = true;
                    break;
                }
            }
        }
        Ok(match (found, pages_at) {
            (Some((key, proved_at)), _) => KeyExchangeRecipientKeyRead::Key { key, proved_at },
            (None, Some(proved_at)) if every_key_read && of_one_block => {
                KeyExchangeRecipientKeyRead::NoUsableKey { proved_at }
            }
            (None, _) => KeyExchangeRecipientKeyRead::Unsettled {
                keys_read,
                more_keys: !every_key_read,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::emergency_switches::{EmergencySwitchStatus, EmergencySwitchStatuses};
    use dpp::dashcore::hashes::sha256;
    use dpp::dashcore::key::rand::rngs::StdRng;
    use dpp::dashcore::key::rand::SeedableRng;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
    use dpp::identity::v0::IdentityV0;
    use dpp::platform_value::BinaryData;
    use dpp::util::ml_dsa_65_ecdsa_p384;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use platform_encryption::KEY_EXCHANGE_ENTRY_LEN;

    const RECOVERY_SECRET: [u8; 32] = [0x11; 32];
    const INITIATOR_ID: [u8; 32] = [0x22; 32];
    const RECIPIENT_ID: [u8; 32] = [0x33; 32];
    const RECIPIENT_PRIVATE_KEY: [u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] =
        [0x44; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
    const INITIATOR_PRIVATE_KEY: [u8; ecdsa_p384::PRIVATE_KEY_SIZE] =
        [0x55; ecdsa_p384::PRIVATE_KEY_SIZE];
    const RANDOMNESS: [u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE] =
        [0x77; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE];
    const INITIATOR_KEY_ID: KeyID = 2;
    const RECIPIENT_KEY_ID: KeyID = 3;
    const APPENDED_AT: TimestampMillis = 1_800_000_000_000;
    /// The height of the block that appended the test entries.
    const APPENDED_AT_HEIGHT: u64 = 500;

    /// Every key of `identity`, as proved at `height`.
    fn keys_at(identity: &Identity, height: u64) -> ProvedKeys {
        ProvedKeys::new(
            identity.id(),
            &identity.public_keys().keys().copied().collect(),
            identity.public_keys().clone(),
            height,
        )
    }

    /// The counts are each read's buckets, proved as of the lowest height and the earliest block
    /// time among the four reads, whichever read they come from: here the second read has the
    /// lowest height and the third the earliest time, and the last has neither.
    #[test]
    fn should_give_the_counts_as_of_the_lowest_height_and_earliest_time_of_the_reads() {
        let read = |first: u16, height: u64, time_ms: u64| {
            let elements: Elements = (first..first + 64)
                .map(|bucket| {
                    (
                        vec![bucket as u8],
                        Some(Element::PrivateDocumentStore(
                            u64::from(bucket) * 3,
                            1,
                            4,
                            None,
                        )),
                    )
                })
                .collect();
            let metadata = ResponseMetadata {
                height,
                time_ms,
                ..Default::default()
            };
            (elements, metadata)
        };

        let counts = key_exchange_counts_of([
            read(0, 900, 9_000),
            read(64, 700, 8_000),
            read(128, 800, 6_000),
            read(192, 1_000, 10_000),
        ])
        .expect("counts");
        assert_eq!(counts.proved_at_height, 700);
        assert_eq!(counts.proved_at_time_ms, 6_000);
        assert_eq!(
            counts.counts,
            std::array::from_fn(|bucket| bucket as u64 * 3)
        );
    }

    /// `identity` as proved at `height`.
    fn proved_at(identity: &Identity, height: u64) -> ProvedIdentity {
        ProvedIdentity {
            identity: Some(identity.clone()),
            proved_at_height: height,
        }
    }

    /// The proved page entry of `data` read from bucket `bucket`: appended at
    /// [`APPENDED_AT_HEIGHT`] and [`APPENDED_AT`].
    fn appended(data: &[u8], bucket: u8) -> KeyExchangeEntry {
        KeyExchangeEntry {
            bucket,
            position: 0,
            block_height: APPENDED_AT_HEIGHT,
            block_time_ms: APPENDED_AT,
            data: data.to_vec(),
        }
    }

    /// The signing cut-off proved at `height` with ECDSA P-384 not off: it refuses nothing.
    fn not_off_at(height: u64) -> KeyExchangeSigningCutOff {
        cut_off_of(EmergencySwitchStatus::default(), height)
    }

    /// The signing cut-off of a snapshot proved at `height` in which the `KeyTypeEcdsaP384`
    /// switch stands at `status`.
    fn cut_off_of(status: EmergencySwitchStatus, height: u64) -> KeyExchangeSigningCutOff {
        cut_off_of_switch(EmergencySwitch::KeyTypeEcdsaP384, status, height)
    }

    /// The signing cut-off of a snapshot proved at `height` in which `switch` stands at
    /// `status` and no other switch has one.
    fn cut_off_of_switch(
        switch: EmergencySwitch,
        status: EmergencySwitchStatus,
        height: u64,
    ) -> KeyExchangeSigningCutOff {
        let metadata = ResponseMetadata {
            height,
            protocol_version: PlatformVersion::latest().protocol_version,
            ..Default::default()
        };
        let snapshot = EmergencySwitchSnapshot::new(
            Some(EmergencySwitchStatuses([(switch, status)].into())),
            &metadata,
        )
        .expect("a snapshot");
        KeyExchangeSigningCutOff::from_snapshot(&snapshot)
    }

    /// `sealed` as read back from the bucket it was written to.
    fn read(sealed: &SealedKeyExchange) -> KeyExchangeEntry {
        appended(&sealed.entry, sealed.bucket)
    }

    /// [`open_key_exchange_as_recipient`] with `recipient` proved at the entry's height, the
    /// private keys `keys` hands over.
    fn open_as_recipient(
        entry: &KeyExchangeEntry,
        recipient: &Identity,
        keys: impl FnMut(&IdentityPublicKey) -> RecipientPrivateKey,
    ) -> Result<UnverifiedKeyExchange, KeyExchangeError> {
        match open_key_exchange_as_recipient(
            entry,
            &proved_at(recipient, APPENDED_AT_HEIGHT),
            keys,
        )? {
            RecipientOpening::Opened(opened) => Ok(*opened),
            other => panic!("proved at the entry's height, yet {other:?}"),
        }
    }

    impl UnverifiedKeyExchange {
        /// [`Self::verify`] with both identities proved at the entry's height, as checked.
        fn verify_proved(
            &self,
            initiator: &Identity,
            recipient: &Identity,
        ) -> Result<KeyExchange, KeyExchangeError> {
            match self.verify(
                &keys_at(initiator, APPENDED_AT_HEIGHT),
                &keys_at(recipient, APPENDED_AT_HEIGHT),
                &not_off_at(APPENDED_AT_HEIGHT),
            )? {
                KeyExchangeCheck::Verified(exchange) => Ok(exchange),
                other => panic!("proved at the entry's height, yet {other:?}"),
            }
        }
    }

    /// Signs with the one P-384 key it holds, as a wallet's signer signs with an identity key.
    #[derive(Debug)]
    struct P384Signer([u8; ecdsa_p384::PRIVATE_KEY_SIZE]);

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for P384Signer {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            ecdsa_p384::sign(data, &self.0)
                .map(BinaryData::new)
                .map_err(|e| ProtocolError::Generic(e.to_string()))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic("no witnesses".to_string()))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    fn bound_to_key_exchange() -> Option<ContractBounds> {
        Some(ContractBounds::SingleContractDocumentType {
            id: key_exchange_contract::ID,
            document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
        })
    }

    fn key_v0(
        id: KeyID,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        contract_bounds: Option<ContractBounds>,
        data: Vec<u8>,
        disabled_at: Option<TimestampMillis>,
    ) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            contract_bounds,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at,
        })
    }

    fn recipient_key(
        id: KeyID,
        private_key: &[u8; 112],
        disabled_at: Option<TimestampMillis>,
    ) -> IdentityPublicKey {
        key_v0(
            id,
            KeyType::ML_KEM_768_ECDH_P384,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
            bound_to_key_exchange(),
            ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
                .expect("an encapsulation key"),
            disabled_at,
        )
    }

    fn initiator_key(disabled_at: Option<TimestampMillis>) -> IdentityPublicKey {
        key_v0(
            INITIATOR_KEY_ID,
            KeyType::ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            None,
            ecdsa_p384::public_key_from_private_key(&INITIATOR_PRIVATE_KEY).expect("a public key"),
            disabled_at,
        )
    }

    /// The keys a new identity registers for key exchanges, as the role functions define them,
    /// are the keys the rules take: key 4 is the one an exchange is written to, key 5 the one
    /// that signs. The composite MASTER key (the new identity's key 0) never signs an exchange,
    /// though it is in force and holds a P-384 half: the rule takes an `ECDSA_P384` key only.
    #[test]
    fn should_take_the_defined_key_exchange_keys_and_never_the_composite_master_key() {
        let master = key_v0(
            0,
            KeyType::ML_DSA_65_ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            None,
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&[0x55; 80]).expect("a public key"),
            None,
        );
        let recipient = key_exchange_recipient_public_key(
            4,
            ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&[7u8; 112])
                .expect("an encapsulation key"),
        );
        let signing = key_exchange_signing_public_key(
            5,
            ecdsa_p384::public_key_from_private_key(&INITIATOR_PRIVATE_KEY).expect("a public key"),
        );
        assert_eq!(
            recipient.contract_bounds(),
            Some(&key_exchange_key_bounds())
        );
        assert_eq!(signing.contract_bounds(), Some(&key_exchange_key_bounds()));
        let identity = identity([3; 32], vec![master, recipient, signing]);

        assert_eq!(
            key_exchange_recipient_keys(&identity, 1)
                .map(|key| key.id())
                .collect::<Vec<_>>(),
            vec![4]
        );
        assert_eq!(
            key_exchange_initiator_keys(&identity, 1)
                .iter()
                .map(|key| key.id())
                .collect::<Vec<_>>(),
            vec![5]
        );
        assert!(matches!(
            key_exchange_initiator_key(&identity, 0, 1),
            Err(KeyExchangeError::UnusableKey { key_id: 0, .. })
        ));
        // Signing an ordinary transition is a different rule: a contract-bound
        // AUTHENTICATION key signs nothing but a batch inside its bounds.
        assert!(!identity
            .public_keys()
            .get(&5)
            .expect("key 5")
            .can_sign_non_batch());
    }

    fn identity(id: [u8; 32], keys: Vec<IdentityPublicKey>) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::new(id),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 0,
        })
    }

    fn initiator() -> Identity {
        identity(INITIATOR_ID, vec![initiator_key(None)])
    }

    fn recipient() -> Identity {
        identity(
            RECIPIENT_ID,
            vec![recipient_key(
                RECIPIENT_KEY_ID,
                &RECIPIENT_PRIVATE_KEY,
                None,
            )],
        )
    }

    /// The guide's vector: every input fixed, so the entry is fixed byte for byte.
    fn guide_entry() -> SealedKeyExchange {
        let prepared = prepare_key_exchange_with(
            &initiator(),
            INITIATOR_KEY_ID,
            &recipient(),
            RECIPIENT_KEY_ID,
            &RECOVERY_SECRET,
            APPENDED_AT,
            &RANDOMNESS,
        )
        .expect("prepared");
        let signature =
            ecdsa_p384::sign(prepared.signing_message(), &INITIATOR_PRIVATE_KEY).expect("signed");
        prepared.seal(&signature).expect("sealed")
    }

    fn private_key_of(key: &IdentityPublicKey) -> RecipientPrivateKey {
        let expected =
            ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&RECIPIENT_PRIVATE_KEY)
                .expect("an encapsulation key");
        if key.data().as_slice() == expected.as_slice() {
            RecipientPrivateKey::Held(Zeroizing::new(RECIPIENT_PRIVATE_KEY))
        } else {
            RecipientPrivateKey::NotHeld
        }
    }

    /// The guide's vector, byte for byte: the entry `key_exchange_entry_v1.hex` holds, in
    /// bucket 108, opening as the recipient and as the initiator to the same exchange.
    #[test]
    fn should_reproduce_the_guide_vector() {
        let sealed = guide_entry();
        assert_eq!(sealed.bucket, 108);
        assert_eq!(sealed.entry.len(), KEY_EXCHANGE_ENTRY_LEN);
        // The entry the SDK seals is the size the contract's type declares: the layout is
        // `platform_encryption`'s and the size the contract's, and an append of another size
        // is refused
        assert_eq!(sealed.entry.len(), key_exchange::ENTRY_SIZE as usize);
        let expected = include_str!("key_exchange_entry_v1.hex").trim();
        assert_eq!(hex::encode(&sealed.entry), expected, "the entry");
        assert_eq!(
            hex::encode(sha256::Hash::hash(&sealed.entry).to_byte_array()),
            GUIDE_ENTRY_SHA256,
            "the entry's SHA-256"
        );
        assert_eq!(
            hex::encode(sealed.shared_secret.as_slice()),
            GUIDE_SHARED_SECRET,
            "the secret"
        );
        assert_eq!(
            hex::encode(sealed.exchange_id),
            GUIDE_EXCHANGE_ID,
            "the exchange id"
        );

        let as_recipient = open_as_recipient(&read(&sealed), &recipient(), private_key_of)
            .expect("the recipient opens it")
            .verify_proved(&initiator(), &recipient())
            .expect("it verifies");
        let as_initiator = open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET)
            .expect("the initiator opens it")
            .verify_proved(&initiator(), &recipient())
            .expect("it verifies");
        for opened in [&as_recipient, &as_initiator] {
            assert_eq!(opened.exchange_id, key_exchange_id(&sealed.shared_secret));
            assert_eq!(opened.exchange_id, sealed.exchange_id);
            assert_eq!(opened.initiator_id, Identifier::new(INITIATOR_ID));
            assert_eq!(opened.recipient_id, Identifier::new(RECIPIENT_ID));
            assert_eq!(
                (
                    opened.initiator_key_id,
                    opened.recipient_key_id,
                    opened.bucket
                ),
                (INITIATOR_KEY_ID, RECIPIENT_KEY_ID, 108)
            );
            assert_eq!(*opened.shared_secret, *sealed.shared_secret);
        }
        let use_key = as_initiator.use_key(
            &key_exchange_contract::ID,
            KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
            &Identifier::new(INITIATOR_ID),
        );
        assert_eq!(hex::encode(use_key.as_slice()), GUIDE_USE_KEY, "a use key");
    }

    /// An exchange's id is derived from its secret: two exchanges to the same recipient key,
    /// each with fresh encapsulation randomness, get different secrets and so different ids, and
    /// the id either party reads back is the derived one.
    #[test]
    fn should_give_each_exchange_the_id_of_its_own_secret() {
        let sealed = |randomness: u8| {
            let prepared = prepare_key_exchange_with(
                &initiator(),
                INITIATOR_KEY_ID,
                &recipient(),
                RECIPIENT_KEY_ID,
                &RECOVERY_SECRET,
                APPENDED_AT,
                &[randomness; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
            )
            .expect("prepared");
            let signature = ecdsa_p384::sign(prepared.signing_message(), &INITIATOR_PRIVATE_KEY)
                .expect("signed");
            prepared.seal(&signature).expect("sealed")
        };
        let first = sealed(0x77);
        let second = sealed(0x78);
        assert_ne!(first.exchange_id, second.exchange_id);
        for exchange in [&first, &second] {
            assert_eq!(
                exchange.exchange_id,
                key_exchange_id(&exchange.shared_secret)
            );
            let opened = open_key_exchange_as_initiator(&read(exchange), &RECOVERY_SECRET)
                .expect("the initiator opens it");
            assert_eq!(*opened.exchange_id(), exchange.exchange_id);
        }
    }

    const GUIDE_ENTRY_SHA256: &str =
        "792868c7a8c42002db23fe127ffa5520b8376a22e2d8f96f726b6e2900f93c31";
    const GUIDE_SHARED_SECRET: &str =
        "df890bcc4bf27de883432d92c362298276f458ce4780a33321e1fc743237450f";
    const GUIDE_EXCHANGE_ID: &str =
        "6a0691df6d5ffb49d4faa87885ffe1479bf01802848030b213112808f93fd17c";
    const GUIDE_USE_KEY: &str = "d332263f2af89f9cef08047edf1b6e1fbd2a94fcee802b4fdf543b8ff7dd7514";

    /// The routing vector of the guide, and the 31 buckets an identity scans: its column and
    /// its row, the row's crossing with the column read once.
    #[test]
    fn should_route_and_scan_as_the_guide_says() {
        let initiator = Identifier::new(INITIATOR_ID);
        let recipient = Identifier::new(RECIPIENT_ID);
        assert_eq!(
            key_exchange_bucket(&RECOVERY_SECRET, &initiator, &recipient),
            108
        );
        let scanned = key_exchange_buckets_to_scan(&RECOVERY_SECRET, &initiator);
        assert_eq!(scanned.len(), 31);
        let row = platform_encryption::key_exchange_row(&RECOVERY_SECRET, &INITIATOR_ID);
        let column = platform_encryption::key_exchange_column(&INITIATOR_ID);
        assert!(scanned.contains(&platform_encryption::key_exchange_bucket(row, 0)));
        assert!(scanned.contains(&platform_encryption::key_exchange_bucket(0, column)));
        let queries = key_exchange_count_queries().expect("the count queries");
        assert_eq!(queries.len(), 4);
        assert!(queries.iter().all(|query| query.keys.len() == 64));
        assert_eq!(queries[3].keys.last(), Some(&vec![255u8]));
    }

    /// A recipient holding two keys bound to `keyExchange` opens an entry written to either;
    /// a key of another type, purpose or bound is never tried; an entry for someone else
    /// opens with neither.
    #[test]
    fn should_open_with_whichever_of_two_recipient_keys_it_was_written_to() {
        let other_private_key = [0x45; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
        let two_keys = identity(
            RECIPIENT_ID,
            vec![
                recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None),
                recipient_key(7, &other_private_key, None),
            ],
        );
        let to_second = prepare_key_exchange_with(
            &initiator(),
            INITIATOR_KEY_ID,
            &two_keys,
            7,
            &RECOVERY_SECRET,
            APPENDED_AT,
            &RANDOMNESS,
        )
        .expect("prepared");
        let signature =
            ecdsa_p384::sign(to_second.signing_message(), &INITIATOR_PRIVATE_KEY).expect("signed");
        let sealed = to_second.seal(&signature).expect("sealed");
        let keys = |key: &IdentityPublicKey| {
            let of = |private_key: &[u8; 112]| {
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
                    .expect("a key")
            };
            if key.data().as_slice() == of(&RECIPIENT_PRIVATE_KEY).as_slice() {
                RecipientPrivateKey::Held(Zeroizing::new(RECIPIENT_PRIVATE_KEY))
            } else if key.data().as_slice() == of(&other_private_key).as_slice() {
                RecipientPrivateKey::Held(Zeroizing::new(other_private_key))
            } else {
                RecipientPrivateKey::NotHeld
            }
        };
        let opened = open_as_recipient(&read(&sealed), &two_keys, keys)
            .expect("the second key opens it")
            .verify_proved(&initiator(), &two_keys)
            .expect("it verifies");
        assert_eq!(opened.recipient_key_id, 7);

        // An entry written to the older key, while a newer one is held too: the contract keys
        // query would name only the newer, so the keys are found by going through the proved
        // identity's keys, and the older one opens it
        let to_first = prepare_key_exchange_with(
            &initiator(),
            INITIATOR_KEY_ID,
            &two_keys,
            RECIPIENT_KEY_ID,
            &RECOVERY_SECRET,
            APPENDED_AT,
            &RANDOMNESS,
        )
        .expect("prepared");
        let signature =
            ecdsa_p384::sign(to_first.signing_message(), &INITIATOR_PRIVATE_KEY).expect("signed");
        let sealed_to_first = to_first.seal(&signature).expect("sealed");
        let opened = open_as_recipient(&read(&sealed_to_first), &two_keys, keys)
            .expect("the older key opens it")
            .verify_proved(&initiator(), &two_keys)
            .expect("it verifies");
        assert_eq!(opened.recipient_key_id, RECIPIENT_KEY_ID);

        let stranger = identity([0x34; 32], vec![recipient_key(1, &[0x46; 112], None)]);
        assert_eq!(
            open_as_recipient(&read(&sealed), &stranger, |_| RecipientPrivateKey::Held(
                Zeroizing::new([0x46; 112])
            ))
            .map(|_| ()),
            Err(KeyExchangeError::NotForRecipient)
        );
    }

    /// An identity proved at a block before the one that appended the entry is not judged: the
    /// check says to prove it again, for either party, whatever its keys show. Proved at the
    /// entry's block or after, it is judged; an identity that does not exist then refuses it.
    #[test]
    fn should_defer_until_both_identities_are_proved_at_the_entry_height() {
        let sealed = guide_entry();
        let opened =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let before = APPENDED_AT_HEIGHT - 1;
        for (initiator_at, recipient_at, too_early) in [
            (before, APPENDED_AT_HEIGHT, INITIATOR_ID),
            (APPENDED_AT_HEIGHT, before, RECIPIENT_ID),
        ] {
            match opened.verify(
                &keys_at(&initiator(), initiator_at),
                &keys_at(&recipient(), recipient_at),
                &not_off_at(APPENDED_AT_HEIGHT),
            ) {
                Ok(KeyExchangeCheck::NotYetProvable {
                    identity,
                    entry_height,
                    proved_at_height,
                }) => {
                    assert_eq!(identity, Identifier::new(too_early));
                    assert_eq!(
                        (entry_height, proved_at_height),
                        (APPENDED_AT_HEIGHT, before)
                    );
                }
                other => panic!("expected a deferral, got {other:?}"),
            }
        }
        // A proof too early is not judged even where its keys would refuse the entry
        let disabled = identity(INITIATOR_ID, vec![initiator_key(Some(APPENDED_AT - 1))]);
        assert!(matches!(
            opened.verify(
                &keys_at(&disabled, before),
                &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                &not_off_at(APPENDED_AT_HEIGHT),
            ),
            Ok(KeyExchangeCheck::NotYetProvable { .. })
        ));
        for at in [APPENDED_AT_HEIGHT, APPENDED_AT_HEIGHT + 5] {
            assert!(
                matches!(
                    opened.verify(
                        &keys_at(&initiator(), at),
                        &keys_at(&recipient(), at),
                        &not_off_at(APPENDED_AT_HEIGHT),
                    ),
                    Ok(KeyExchangeCheck::Verified(_))
                ),
                "proved at {at}"
            );
        }
        let missing = ProvedKeys::absent(Identifier::new(INITIATOR_ID), APPENDED_AT_HEIGHT);
        assert!(matches!(
            opened.verify(
                &missing,
                &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                &not_off_at(APPENDED_AT_HEIGHT),
            ),
            Err(KeyExchangeError::IdentityNotFound(id)) if id == Identifier::new(INITIATOR_ID)
        ));
    }

    /// The status of the `KeyTypeEcdsaP384` switch that three quarters of the evonodes turned
    /// off in a block of time `off_since_ms`.
    fn off_since(off_since_ms: TimestampMillis) -> EmergencySwitchStatus {
        let off = EmergencySwitchStatus::default()
            .advance(3, 4, off_since_ms, PlatformVersion::latest())
            .expect("advances");
        assert_eq!(off.off_since_ms(), Some(off_since_ms));
        off
    }

    /// An entry appended at or after the time ECDSA P-384 was turned off is refused, for good,
    /// whatever block the switch was proved at and whatever its keys and signature show. One
    /// appended before that time stays verified: its block time proves it was signed while
    /// P-384 held.
    #[test]
    fn should_refuse_an_entry_appended_once_ecdsa_p384_is_off() {
        let sealed = guide_entry();
        let opened =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let check = |off_since_ms: TimestampMillis, proved_at_height: u64| {
            opened.verify(
                &keys_at(&initiator(), APPENDED_AT_HEIGHT),
                &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                &cut_off_of(off_since(off_since_ms), proved_at_height),
            )
        };
        // Off in the entry's own block, or in an earlier one. A proof of a block before the
        // entry's decides it too: off is latched.
        for off_since_ms in [APPENDED_AT, APPENDED_AT - 1] {
            for proved_at_height in [APPENDED_AT_HEIGHT - 1, APPENDED_AT_HEIGHT + 7] {
                let refused = check(off_since_ms, proved_at_height)
                    .map(|_| ())
                    .expect_err("appended once P-384 was off");
                assert_eq!(
                    refused,
                    KeyExchangeError::SignedAfterCutOff {
                        block_time_ms: APPENDED_AT,
                        off_since_ms,
                    }
                );
                assert!(!refused.is_callers_own_failure(), "final");
            }
        }
        // Off in a later block: the entry was appended while P-384 held.
        assert!(matches!(
            check(APPENDED_AT + 1, APPENDED_AT_HEIGHT + 7),
            Ok(KeyExchangeCheck::Verified(_))
        ));

        // The cut-off refuses before either identity is looked at, so it needs neither proved.
        let missing = ProvedKeys::absent(Identifier::new(INITIATOR_ID), APPENDED_AT_HEIGHT - 1);
        assert!(matches!(
            opened.verify(
                &missing,
                &keys_at(&recipient(), APPENDED_AT_HEIGHT - 1),
                &cut_off_of(off_since(APPENDED_AT), APPENDED_AT_HEIGHT),
            ),
            Err(KeyExchangeError::SignedAfterCutOff { .. })
        ));
    }

    /// A cut-off proved, with P-384 not off, at a block before the one that appended the entry
    /// says nothing of that block: the entry is not judged, even where its keys would refuse
    /// it. Proved at the entry's block or after, it is judged.
    #[test]
    fn should_defer_until_the_cut_off_is_proved_at_the_entry_height() {
        let sealed = guide_entry();
        let opened =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let before = APPENDED_AT_HEIGHT - 1;
        let disabled = identity(INITIATOR_ID, vec![initiator_key(Some(APPENDED_AT - 1))]);
        for initiator in [initiator(), disabled] {
            match opened.verify(
                &keys_at(&initiator, APPENDED_AT_HEIGHT),
                &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                &not_off_at(before),
            ) {
                Ok(KeyExchangeCheck::SigningCutOffNotYetProvable {
                    entry_height,
                    proved_at_height,
                }) => assert_eq!(
                    (entry_height, proved_at_height),
                    (APPENDED_AT_HEIGHT, before)
                ),
                other => panic!("expected a deferral, got {other:?}"),
            }
        }
        for at in [APPENDED_AT_HEIGHT, APPENDED_AT_HEIGHT + 5] {
            assert!(
                matches!(
                    opened.verify(
                        &keys_at(&initiator(), APPENDED_AT_HEIGHT),
                        &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                        &not_off_at(at),
                    ),
                    Ok(KeyExchangeCheck::Verified(_))
                ),
                "proved at {at}"
            );
        }
        assert_eq!(not_off_at(before).decides_up_to_height(), before);
        assert_eq!(
            cut_off_of(off_since(APPENDED_AT), before).decides_up_to_height(),
            u64::MAX
        );
    }

    /// The cut-off settles an entry before its identities are looked up: with none fetched,
    /// an entry appended once P-384 was off is refused and one past a cut-off that is not off
    /// is deferred, where an entry the cut-off does not settle is the caller's own failure.
    #[test]
    fn should_judge_the_cut_off_before_the_fetched_identities() {
        let sealed = guide_entry();
        let opened =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let none_fetched = BTreeMap::new();

        let off = cut_off_of(off_since(APPENDED_AT), APPENDED_AT_HEIGHT);
        assert!(matches!(
            opened.verify_fetched(&none_fetched, &off),
            Err(KeyExchangeError::SignedAfterCutOff { .. })
        ));
        assert!(matches!(
            opened.check_signing_cut_off(&off),
            Err(KeyExchangeError::SignedAfterCutOff { .. })
        ));

        let behind = not_off_at(APPENDED_AT_HEIGHT - 1);
        assert!(matches!(
            opened.verify_fetched(&none_fetched, &behind),
            Ok(KeyExchangeCheck::SigningCutOffNotYetProvable { .. })
        ));
        assert!(matches!(
            opened.check_signing_cut_off(&behind),
            Ok(Some(KeyExchangeCheck::SigningCutOffNotYetProvable { .. }))
        ));

        let current = not_off_at(APPENDED_AT_HEIGHT);
        assert!(matches!(opened.check_signing_cut_off(&current), Ok(None)));
        let missing = opened
            .verify_fetched(&none_fetched, &current)
            .map(|_| ())
            .expect_err("no identity was fetched");
        assert!(missing.is_callers_own_failure(), "{missing:?}");
    }

    /// Only the `KeyTypeEcdsaP384` switch of a snapshot sets the cut-off: another switch that
    /// is off leaves it not off.
    #[test]
    fn should_take_the_cut_off_from_the_ecdsa_p384_switch_alone() {
        let other = cut_off_of_switch(
            EmergencySwitch::KeyTypeMlDsa65,
            off_since(APPENDED_AT),
            APPENDED_AT_HEIGHT,
        );
        assert_eq!(other.off_since_ms(), None);
        assert_eq!(other.proved_at_height(), APPENDED_AT_HEIGHT);
        let own = cut_off_of(off_since(APPENDED_AT), APPENDED_AT_HEIGHT);
        assert_eq!(own.off_since_ms(), Some(APPENDED_AT));
    }

    /// A pause of the switch refuses nothing: an entry appended while it runs is verified.
    #[test]
    fn should_keep_an_entry_appended_during_a_pause_of_ecdsa_p384() {
        let sealed = guide_entry();
        let opened =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let paused = EmergencySwitchStatus::default()
            .advance(1, 4, APPENDED_AT - 1, PlatformVersion::latest())
            .expect("advances");
        assert!(paused.is_paused_at(APPENDED_AT));
        assert!(!paused.is_off());
        assert!(matches!(
            opened.verify(
                &keys_at(&initiator(), APPENDED_AT_HEIGHT),
                &keys_at(&recipient(), APPENDED_AT_HEIGHT),
                &cut_off_of(paused, APPENDED_AT_HEIGHT),
            ),
            Ok(KeyExchangeCheck::Verified(_))
        ));
    }

    /// The cut-off is read from the `KeyTypeEcdsaP384` switch of a proved read of the switches,
    /// with the height of the block that answered: off when that switch is, whatever another
    /// switch shows, and not off when it has no stored status.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_the_cut_off_from_the_ecdsa_p384_switch() {
        use crate::platform::emergency_switches::EmergencySwitchStatusesQuery;

        for (statuses, off_since_ms) in [
            (
                vec![(EmergencySwitch::KeyTypeEcdsaP384, off_since(APPENDED_AT))],
                Some(APPENDED_AT),
            ),
            (
                vec![(EmergencySwitch::KeyTypeMlDsa65, off_since(APPENDED_AT))],
                None,
            ),
            (vec![], None),
        ] {
            let mut sdk: Sdk = crate::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .expect("a mock sdk");
            sdk.mock()
                .set_response_protocol_version(PlatformVersion::latest().protocol_version)
                .set_response_height(APPENDED_AT_HEIGHT + 3)
                .set_response_time_ms(APPENDED_AT + 9);
            sdk.mock()
                .expect_fetch(
                    EmergencySwitchStatusesQuery,
                    Some(EmergencySwitchStatuses(statuses.into_iter().collect())),
                )
                .await
                .expect("the expectation is set");
            let cut_off = sdk
                .fetch_key_exchange_signing_cut_off()
                .await
                .expect("the switches are read");
            assert_eq!(cut_off.off_since_ms(), off_since_ms);
            assert_eq!(cut_off.proved_at_height(), APPENDED_AT_HEIGHT + 3);
            assert_eq!(sdk.last_seen_height(), APPENDED_AT_HEIGHT + 3);
        }

        // A later read served from an older block, where the switch was not off yet, does not
        // undo what this SDK has seen: the cut-off stays off, at the later block.
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        let off: EmergencySwitchStatuses = EmergencySwitchStatuses(
            [(EmergencySwitch::KeyTypeEcdsaP384, off_since(APPENDED_AT))].into(),
        );
        for (height, statuses, expected) in [
            (APPENDED_AT_HEIGHT, Some(off), Some(APPENDED_AT)),
            (APPENDED_AT_HEIGHT - 1, None, Some(APPENDED_AT)),
        ] {
            sdk.mock()
                .set_response_protocol_version(PlatformVersion::latest().protocol_version)
                .set_response_height(height)
                .set_response_time_ms(APPENDED_AT);
            sdk.mock()
                .remove_fetch_expectation::<EmergencySwitchStatuses, _>(
                    EmergencySwitchStatusesQuery,
                )
                .await;
            sdk.mock()
                .expect_fetch(EmergencySwitchStatusesQuery, statuses)
                .await
                .expect("the expectation is set");
            let cut_off = sdk
                .fetch_key_exchange_signing_cut_off()
                .await
                .expect("the switches are read");
            assert_eq!(cut_off.off_since_ms(), expected, "read at {height}");
            assert_eq!(cut_off.proved_at_height(), APPENDED_AT_HEIGHT);
        }

        // Below protocol version 16 nothing is read
        let before: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).expect("protocol version 15"))
            .build()
            .expect("a mock sdk");
        let refused = before.fetch_key_exchange_signing_cut_off().await;
        assert!(
            matches!(
                refused,
                Err(Error::ProtocolVersionNotActive { required: 16, .. })
            ),
            "{refused:?}"
        );
    }

    /// The initiator reads back an exchange it wrote with its recovery secret alone; another
    /// wallet's secret does not open it.
    #[test]
    fn should_let_the_initiator_open_its_own_entry() {
        let sealed = guide_entry();
        assert!(open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).is_ok());
        assert!(matches!(
            open_key_exchange_as_initiator(&read(&sealed), &[0x12; 32]),
            Err(KeyExchangeError::Envelope(
                KeyExchangeEnvelopeError::RecoveryDoesNotOpen
            ))
        ));
    }

    /// Keys are judged at the entry's append time, by their current state: a key the identity
    /// now shows disabled after it leaves the entry readable, one disabled at or before it
    /// refuses it, for either side, and an expiry alike.
    #[test]
    fn should_judge_both_keys_at_the_append_time() {
        let sealed = guide_entry();
        let verify = |initiator: &Identity, recipient: &Identity| {
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET)
                .expect("it opens")
                .verify_proved(initiator, recipient)
                .map(|_| ())
        };
        let later = identity(INITIATOR_ID, vec![initiator_key(Some(APPENDED_AT + 1))]);
        assert!(verify(&later, &recipient()).is_ok(), "disabled after");
        for disabled_at in [APPENDED_AT, APPENDED_AT - 1] {
            let disabled_initiator = identity(INITIATOR_ID, vec![initiator_key(Some(disabled_at))]);
            assert!(
                matches!(
                    verify(&disabled_initiator, &recipient()),
                    Err(KeyExchangeError::UnusableKey { .. })
                ),
                "initiator key disabled at {disabled_at}"
            );
            let disabled_recipient = identity(
                RECIPIENT_ID,
                vec![recipient_key(
                    RECIPIENT_KEY_ID,
                    &RECIPIENT_PRIVATE_KEY,
                    Some(disabled_at),
                )],
            );
            assert!(
                matches!(
                    verify(&initiator(), &disabled_recipient),
                    Err(KeyExchangeError::UnusableKey { .. })
                ),
                "recipient key disabled at {disabled_at}"
            );
        }
        let IdentityPublicKey::V0(v0) = initiator_key(None) else {
            panic!("a v0 key");
        };
        let expiring = |expires_at| {
            identity(
                INITIATOR_ID,
                vec![IdentityPublicKey::V1(IdentityPublicKeyV1 {
                    id: v0.id,
                    purpose: v0.purpose,
                    security_level: v0.security_level,
                    contract_bounds: v0.contract_bounds.clone(),
                    key_type: v0.key_type,
                    read_only: v0.read_only,
                    data: v0.data.clone(),
                    disabled_at: None,
                    total_budget: None,
                    expires_at: Some(expires_at),
                })],
            )
        };
        // A signing key with an expiry signs no exchange, in force at the append time or not:
        // an exchange outlasts the key that signed it
        for expires_at in [APPENDED_AT, APPENDED_AT + 1, u64::MAX] {
            assert!(
                matches!(
                    verify(&expiring(expires_at), &recipient()),
                    Err(KeyExchangeError::UnusableKey { .. })
                ),
                "expires at {expires_at}"
            );
            assert!(
                key_exchange_initiator_keys(&expiring(expires_at), APPENDED_AT - 1).is_empty(),
                "expires at {expires_at}"
            );
        }
    }

    /// The entry must name the bucket it was read from, the identities given, and the key that
    /// opened it; a signature by another key, or an entry with a byte changed, is refused.
    #[test]
    fn should_refuse_what_the_entry_does_not_say_or_sign() {
        let sealed = guide_entry();
        let opened =
            || open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        assert_eq!(
            open_key_exchange_as_initiator(&appended(&sealed.entry, 109), &RECOVERY_SECRET)
                .expect("it opens")
                .verify_proved(&initiator(), &recipient())
                .map(|_| ()),
            Err(KeyExchangeError::WrongBucket {
                read_from: 109,
                named: 108
            })
        );
        let stranger = identity(
            [0x34; 32],
            vec![recipient_key(
                RECIPIENT_KEY_ID,
                &RECIPIENT_PRIVATE_KEY,
                None,
            )],
        );
        assert!(matches!(
            opened().verify_proved(&initiator(), &stranger),
            Err(KeyExchangeError::OtherParties { .. })
        ));
        let wrongly_opened = open_key_exchange_with_secret(
            &read(&sealed),
            Zeroizing::new(*sealed.shared_secret),
            Some(RECIPIENT_KEY_ID + 1),
        )
        .expect("it opens");
        assert!(matches!(
            wrongly_opened.verify_proved(&initiator(), &recipient()),
            Err(KeyExchangeError::OtherRecipientKey { .. })
        ));

        // The same entry under another P-384 key of the initiator: the signature is checked
        // against the key the entry names
        let other_key = key_v0(
            INITIATOR_KEY_ID,
            KeyType::ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            None,
            ecdsa_p384::public_key_from_private_key(&[0x56; 48]).expect("a key"),
            None,
        );
        assert!(matches!(
            opened().verify_proved(&identity(INITIATOR_ID, vec![other_key]), &recipient()),
            Err(KeyExchangeError::Signature(_))
        ));

        for at in [0usize, 1, 1137, 1138, 1185, 1186, 1370] {
            let mut tampered = sealed.entry.clone();
            tampered[at] ^= 1;
            let tampered = appended(&tampered, 108);
            assert!(
                open_key_exchange_as_initiator(&tampered, &RECOVERY_SECRET).is_err()
                    || open_key_exchange_as_initiator(&tampered, &RECOVERY_SECRET)
                        .and_then(|opened| opened.verify_proved(&initiator(), &recipient()))
                        .is_err(),
                "byte {at}"
            );
        }
        let mut versioned = sealed.entry.clone();
        versioned[0] = 2;
        assert!(matches!(
            open_key_exchange_as_initiator(&appended(&versioned, 108), &RECOVERY_SECRET),
            Err(KeyExchangeError::Envelope(
                KeyExchangeEnvelopeError::UnknownFormatVersion(2)
            ))
        ));
    }

    /// Writing checks both keys: a classical or ML-DSA-only key, a MASTER or MEDIUM key, or a
    /// key bound elsewhere or to a contract group does not sign; a recipient key of another
    /// type, purpose or bound (the whole contract included), or disabled, does not take an
    /// exchange; and the two parties differ.
    #[test]
    fn should_write_only_with_keys_the_rules_allow() {
        let prepare = |initiator: &Identity, recipient: &Identity| {
            prepare_key_exchange_with(
                initiator,
                INITIATOR_KEY_ID,
                recipient,
                RECIPIENT_KEY_ID,
                &RECOVERY_SECRET,
                APPENDED_AT,
                &RANDOMNESS,
            )
            .map(|_| ())
        };
        assert!(prepare(&initiator(), &recipient()).is_ok());
        let p384 = ecdsa_p384::public_key_from_private_key(&INITIATOR_PRIVATE_KEY).expect("a key");
        let composite =
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&[0x55; 80]).expect("a key");
        let signer_with =
            |key_type, purpose, level, bounds: Option<ContractBounds>, data: Vec<u8>| {
                identity(
                    INITIATOR_ID,
                    vec![key_v0(
                        INITIATOR_KEY_ID,
                        key_type,
                        purpose,
                        level,
                        bounds,
                        data,
                        None,
                    )],
                )
            };
        for (initiator, what) in [
            (
                signer_with(
                    KeyType::ECDSA_SECP256K1,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MEDIUM,
                    None,
                    vec![2; 33],
                ),
                "a key on another curve",
            ),
            (
                signer_with(
                    KeyType::ML_DSA_65_ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH,
                    None,
                    composite,
                ),
                "a composite key, whose signature the entry has no room for",
            ),
            (
                signer_with(
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH,
                    None,
                    p384.clone(),
                ),
                "a HIGH key, which Platform takes only as a temporary key",
            ),
            (
                signer_with(
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::CRITICAL,
                    None,
                    p384.clone(),
                ),
                "a CRITICAL key, which Platform takes only as a temporary key",
            ),
            (
                signer_with(
                    KeyType::ECDSA_P384,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    None,
                    p384.clone(),
                ),
                "a key that is not an AUTHENTICATION key",
            ),
            (
                signer_with(
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MEDIUM,
                    Some(ContractBounds::SingleContract {
                        id: Identifier::new([9; 32]),
                    }),
                    p384.clone(),
                ),
                "a key bound to another contract",
            ),
            (
                signer_with(
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MEDIUM,
                    Some(ContractBounds::ContractGroup {
                        id: Identifier::new([9; 32]),
                    }),
                    p384.clone(),
                ),
                "a key bound to a contract group",
            ),
        ] {
            assert!(
                matches!(
                    prepare(&initiator, &recipient()),
                    Err(KeyExchangeError::UnusableKey { .. })
                ),
                "{what}"
            );
        }
        let bound_to_contract = signer_with(
            KeyType::ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            Some(ContractBounds::SingleContract {
                id: key_exchange_contract::ID,
            }),
            p384,
        );
        assert!(
            prepare(&bound_to_contract, &recipient()).is_ok(),
            "bound to the contract"
        );

        let unbound_recipient = identity(
            RECIPIENT_ID,
            vec![key_v0(
                RECIPIENT_KEY_ID,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                None,
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&RECIPIENT_PRIVATE_KEY)
                    .expect("a key"),
                None,
            )],
        );
        assert!(matches!(
            prepare(&initiator(), &unbound_recipient),
            Err(KeyExchangeError::UnusableKey { .. })
        ));
        // Bound to the whole contract, not to `keyExchange`: not the key the type asks for
        let contract_bound_recipient = identity(
            RECIPIENT_ID,
            vec![key_v0(
                RECIPIENT_KEY_ID,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                Some(ContractBounds::SingleContract {
                    id: key_exchange_contract::ID,
                }),
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&RECIPIENT_PRIVATE_KEY)
                    .expect("a key"),
                None,
            )],
        );
        assert!(matches!(
            prepare(&initiator(), &contract_bound_recipient),
            Err(KeyExchangeError::UnusableKey { .. })
        ));
        let disabled_recipient = identity(
            RECIPIENT_ID,
            vec![recipient_key(
                RECIPIENT_KEY_ID,
                &RECIPIENT_PRIVATE_KEY,
                Some(APPENDED_AT - 5),
            )],
        );
        assert!(matches!(
            prepare(&initiator(), &disabled_recipient),
            Err(KeyExchangeError::UnusableKey { .. })
        ));
        let myself = identity(
            INITIATOR_ID,
            vec![
                initiator_key(None),
                recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None),
            ],
        );
        assert_eq!(
            prepare(&myself, &myself),
            Err(KeyExchangeError::SameIdentity)
        );
    }

    /// The signer's signature is checked before the entry is sealed: one made with another key
    /// is refused; one from the right key seals.
    #[tokio::test]
    async fn should_sign_with_the_signer_and_refuse_another_key_s_signature() {
        let prepare = || {
            prepare_key_exchange(
                &initiator(),
                INITIATOR_KEY_ID,
                &recipient(),
                RECIPIENT_KEY_ID,
                &RECOVERY_SECRET,
                APPENDED_AT,
                &mut StdRng::seed_from_u64(1),
            )
            .expect("prepared")
        };
        let sealed = prepare()
            .sign_and_seal(&P384Signer(INITIATOR_PRIVATE_KEY))
            .await
            .expect("sealed");
        assert_eq!(sealed.bucket, 108);
        assert!(matches!(
            prepare().sign_and_seal(&P384Signer([0x56; 48])).await,
            Err(KeyExchangeError::Signature(_))
        ));
    }

    /// A cursor moves past a processed page that starts at it, and not past one that starts
    /// elsewhere; a page moves only the cursor of the bucket it was proved for, each of its
    /// entries carrying that bucket; only buckets whose count passed their cursor are read.
    #[test]
    fn should_move_cursors_only_past_processed_pages() {
        let page = |bucket: u8, from: u64, count: u64| {
            KeyExchangePage::new(
                bucket,
                PrivateDocumentEntries {
                    entries: (from..from + count)
                        .map(|position| PrivateDocumentEntry {
                            position,
                            block_height: 1,
                            block_time_ms: APPENDED_AT,
                            data: vec![],
                        })
                        .collect(),
                    total_count: from + count,
                    chunk_power: None,
                },
            )
        };
        let mut cursors = KeyExchangeCursors::new();
        cursors.advance(&page(5, 3, 2));
        assert_eq!(cursors.next_position(5), 0, "a page past the cursor");
        cursors.advance(&page(5, 0, 4));
        assert_eq!(cursors.next_position(5), 4);
        // Buckets 6 and 7 are both at 0: a page of 6 moves 6 alone
        cursors.advance(&page(6, 0, 1));
        assert_eq!(
            (
                cursors.next_position(5),
                cursors.next_position(6),
                cursors.next_position(7)
            ),
            (4, 1, 0)
        );
        assert!(page(6, 0, 3).entries.iter().all(|entry| entry.bucket == 6));
        let mut counts = [0u64; KEY_EXCHANGE_BUCKETS];
        counts[5] = 4;
        counts[6] = 2;
        assert_eq!(cursors.buckets_to_read(&counts, [5, 6, 7]), vec![6]);
        let saved = KeyExchangeCursors::from_positions(cursors.positions());
        assert_eq!(saved, cursors);
    }

    /// An exchange is judged by the record it was opened from: the same bytes appended after
    /// the initiator's key was disabled are refused, and appended before it, read. No other
    /// record's block can be given to the check.
    #[test]
    fn should_judge_an_exchange_by_the_record_it_was_opened_from() {
        let sealed = guide_entry();
        let disabled = identity(INITIATOR_ID, vec![initiator_key(Some(APPENDED_AT + 5))]);
        let before = read(&sealed);
        let after = KeyExchangeEntry {
            position: 1,
            block_height: APPENDED_AT_HEIGHT + 1,
            block_time_ms: APPENDED_AT + 10,
            ..read(&sealed)
        };
        let verified = |entry: &KeyExchangeEntry| {
            let opened = open_key_exchange_as_initiator(entry, &RECOVERY_SECRET).expect("it opens");
            assert_eq!(opened.block_height(), entry.block_height);
            opened
                .verify(
                    &keys_at(&disabled, entry.block_height),
                    &keys_at(&recipient(), entry.block_height),
                    &not_off_at(entry.block_height),
                )
                .map(|check| matches!(check, KeyExchangeCheck::Verified(_)))
        };
        assert_eq!(
            verified(&before),
            Ok(true),
            "appended before the key was disabled"
        );
        assert!(
            matches!(verified(&after), Err(KeyExchangeError::UnusableKey { .. })),
            "appended after the key was disabled"
        );
    }

    /// The recipient opens an entry only against a proof at or after the block that appended
    /// it: one from before may lack the key the entry was written to, so no key is tried and
    /// the entry is left to open again, not passed over as someone else's.
    #[test]
    fn should_defer_opening_until_the_recipient_is_proved_at_the_entry_height() {
        let entry = read(&guide_entry());
        // The key the entry is written to was added in the entry's own block
        let before_the_key = identity(RECIPIENT_ID, vec![]);
        let mut tried = 0;
        let opening = open_key_exchange_as_recipient(
            &entry,
            &proved_at(&before_the_key, APPENDED_AT_HEIGHT - 1),
            |key| {
                tried += 1;
                private_key_of(key)
            },
        );
        assert!(
            matches!(
                opening,
                Ok(RecipientOpening::NotYetProvable {
                    entry_height: APPENDED_AT_HEIGHT,
                    proved_at_height,
                }) if proved_at_height == APPENDED_AT_HEIGHT - 1
            ),
            "{opening:?}"
        );
        assert_eq!(tried, 0, "no key is tried");
        assert!(matches!(
            open_key_exchange_as_recipient(
                &entry,
                &proved_at(&recipient(), APPENDED_AT_HEIGHT - 1),
                private_key_of
            ),
            Ok(RecipientOpening::NotYetProvable { .. })
        ));
        assert!(matches!(
            open_key_exchange_as_recipient(
                &entry,
                &proved_at(&recipient(), APPENDED_AT_HEIGHT),
                private_key_of
            ),
            Ok(RecipientOpening::Opened(_))
        ));
        // Proved at the entry's block, an identity without the key, or none, is not the one
        // the entry is written to
        assert!(matches!(
            open_key_exchange_as_recipient(
                &entry,
                &proved_at(&before_the_key, APPENDED_AT_HEIGHT),
                private_key_of
            ),
            Err(KeyExchangeError::NotForRecipient)
        ));
        let missing = ProvedIdentity {
            identity: None,
            proved_at_height: APPENDED_AT_HEIGHT,
        };
        assert!(matches!(
            open_key_exchange_as_recipient(&entry, &missing, private_key_of),
            Err(KeyExchangeError::NotForRecipient)
        ));
    }

    /// Any entry the recipient cannot read, whose bytes anyone can append, is passed over as
    /// not for it: a ciphertext that is not one, an unknown format version, another size. A
    /// private key handed over that is not one is the caller's own failure. The initiator's
    /// opening fails only with the entry's own errors.
    #[test]
    fn should_pass_over_any_entry_the_recipient_cannot_read() {
        let sealed = guide_entry();
        // The ciphertext starts at byte 1, its P-384 half after the 1,088 bytes of
        // ML-KEM-768, with the byte of a compressed point, 2 or 3
        let mut not_a_point = sealed.entry.clone();
        not_a_point[1 + 1_088] = 0x05;
        assert_eq!(
            ml_kem_768_ecdh_p384::decapsulate(
                &not_a_point[1..1 + KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
                &RECIPIENT_PRIVATE_KEY
            )
            .map(|_| ()),
            Err(MlKem768EcdhP384Error::InvalidCiphertextPoint)
        );
        let mut unknown_version = sealed.entry.clone();
        unknown_version[0] = 2;
        let short = sealed.entry[..KEY_EXCHANGE_ENTRY_LEN - 1].to_vec();
        for (unreadable, what) in [
            (&not_a_point, "a ciphertext that is not one"),
            (&unknown_version, "an unknown format version"),
            (&short, "another size"),
        ] {
            let entry = appended(unreadable, 108);
            assert_eq!(
                open_as_recipient(&entry, &recipient(), private_key_of).map(|_| ()),
                Err(KeyExchangeError::NotForRecipient),
                "{what}"
            );
            assert!(
                matches!(
                    open_key_exchange_as_initiator(&entry, &RECOVERY_SECRET),
                    Err(KeyExchangeError::Envelope(_))
                ),
                "{what}"
            );
        }
        // A scalar of zero is not a P-384 private key
        let mut not_a_key = RECIPIENT_PRIVATE_KEY;
        not_a_key[64..].fill(0);
        assert!(matches!(
            open_as_recipient(&read(&sealed), &recipient(), |_| RecipientPrivateKey::Held(
                Zeroizing::new(not_a_key)
            )),
            Err(KeyExchangeError::Encapsulation(_))
        ));
    }

    /// Below protocol version 16 the key exchange contract and its stores do not exist: an SDK
    /// pinned there refuses the counts and every page with the structured activation error,
    /// before any store is read, which the mock, expecting nothing, would fail otherwise. (A
    /// pinned SDK asks nothing; an unpinned one may first ask the network's version.)
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_key_exchange_reads_below_protocol_version_16() {
        let sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(15).expect("protocol version 15"))
            .build()
            .expect("a mock sdk");
        let refused = sdk.fetch_key_exchange_counts().await.map(|_| ());
        assert!(
            matches!(
                refused,
                Err(Error::ProtocolVersionNotActive {
                    required: 16,
                    pinned: true,
                    ..
                })
            ),
            "{refused:?}"
        );
        for bucket in [0, 108] {
            let refused = sdk.fetch_key_exchange_page(bucket, 0).await.map(|_| ());
            assert!(
                matches!(
                    refused,
                    Err(Error::ProtocolVersionNotActive {
                        required: 16,
                        pinned: true,
                        ..
                    })
                ),
                "bucket {bucket}: {refused:?}"
            );
        }
    }

    /// A context provider that holds no key exchange contract is given it before the first
    /// page, whose proof is verified against it. The page carries the bucket it was read from,
    /// as each of its entries does.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_give_an_empty_provider_the_contract_before_the_first_page() {
        use crate::platform::private_document_entries::held_contract_provider::HeldContractProvider;
        use dash_context_provider::ContextProvider;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

        let contract =
            load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
                .expect("the key exchange contract");
        let provider = HeldContractProvider::new(None, true);
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider.clone())
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .expect_fetch(key_exchange_contract::ID, Some(contract))
            .await
            .expect("the contract fetch is expected");
        let sealed = guide_entry();
        sdk.mock()
            .expect_fetch(
                PrivateDocumentEntriesQuery::new(
                    key_exchange_contract::ID,
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    0,
                )
                .in_bucket(108),
                Some(PrivateDocumentEntries {
                    entries: vec![PrivateDocumentEntry {
                        position: 0,
                        block_height: APPENDED_AT_HEIGHT,
                        block_time_ms: APPENDED_AT,
                        data: sealed.entry.clone(),
                    }],
                    total_count: 1,
                    chunk_power: None,
                }),
            )
            .await
            .expect("the page fetch is expected");

        let page = sdk.fetch_key_exchange_page(108, 0).await.expect("the page");

        assert_eq!(page.bucket, 108);
        assert_eq!(page.entries, vec![read(&sealed)]);
        let held = provider
            .get_data_contract(&key_exchange_contract::ID, PlatformVersion::latest())
            .expect("the provider answers")
            .expect("the provider holds the contract");
        assert_eq!(held.id(), key_exchange_contract::ID);
    }

    /// Neither the secret nor the exchange id, which links every use of the exchange, is
    /// printed, for the sealed exchange or the checked one.
    #[test]
    fn should_not_show_the_secret_or_the_id_when_debug_printed() {
        let prepared = prepare_key_exchange_with(
            &initiator(),
            INITIATOR_KEY_ID,
            &recipient(),
            RECIPIENT_KEY_ID,
            &RECOVERY_SECRET,
            APPENDED_AT,
            &RANDOMNESS,
        )
        .expect("prepared");
        let header = prepared.header;
        let printed_prepared = format!("{prepared:?}");
        let sealed = guide_entry();
        let unverified =
            open_key_exchange_as_initiator(&read(&sealed), &RECOVERY_SECRET).expect("it opens");
        let printed_unverified = format!("{unverified:?}");
        let checked = unverified
            .verify_proved(&initiator(), &recipient())
            .expect("it verifies");

        // Each formatter prints exactly these fields, so no other can show up
        assert_eq!(
            printed_prepared,
            format!("PreparedKeyExchange {{ header: {header:?}, initiator_key: 2, .. }}")
        );
        assert_eq!(
            format!("{sealed:?}"),
            "SealedKeyExchange { bucket: 108, .. }"
        );
        assert_eq!(
            printed_unverified,
            format!(
                "UnverifiedKeyExchange {{ header: {header:?}, opened_with_key: None, \
                 read_from_bucket: 108, block_height: {APPENDED_AT_HEIGHT}, \
                 block_time_ms: {APPENDED_AT}, .. }}"
            )
        );
        assert_eq!(
            format!("{checked:?}"),
            format!(
                "KeyExchange {{ initiator_id: {:?}, recipient_id: {:?}, initiator_key_id: 2, \
                 recipient_key_id: 3, bucket: 108, .. }}",
                Identifier::new(INITIATOR_ID),
                Identifier::new(RECIPIENT_ID)
            )
        );
    }

    /// A key the wallet holds but cannot hand over now is skipped, and the others are tried:
    /// when none opens the entry it is left to open again, never passed over as someone
    /// else's. A key the wallet does not hold is passed over.
    #[test]
    fn should_defer_opening_while_a_key_is_unavailable() {
        let entry = read(&guide_entry());
        assert!(matches!(
            open_key_exchange_as_recipient(
                &entry,
                &proved_at(&recipient(), APPENDED_AT_HEIGHT),
                |_| RecipientPrivateKey::Unavailable
            ),
            Ok(RecipientOpening::KeyUnavailable {
                key_id: RECIPIENT_KEY_ID
            })
        ));
        assert_eq!(
            open_as_recipient(&entry, &recipient(), |_| RecipientPrivateKey::NotHeld).map(|_| ()),
            Err(KeyExchangeError::NotForRecipient)
        );
        // Another key unavailable, the one the entry is written to held: it opens
        let two_keys = identity(
            RECIPIENT_ID,
            vec![
                recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None),
                recipient_key(7, &[0x45; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE], None),
            ],
        );
        assert!(matches!(
            open_key_exchange_as_recipient(
                &entry,
                &proved_at(&two_keys, APPENDED_AT_HEIGHT),
                |key| if key.id() == 7 {
                    RecipientPrivateKey::Unavailable
                } else {
                    private_key_of(key)
                }
            ),
            Ok(RecipientOpening::Opened(_))
        ));
    }

    /// The answer an `IdentityWithKeys` read naming `key_ids` gets: `identity` with only those
    /// of its keys it holds.
    fn holding(identity: &Identity, key_ids: &[KeyID]) -> IdentityWithKeys {
        IdentityWithKeys {
            id: identity.id(),
            balance: Some(identity.balance()),
            revision: identity.revision(),
            public_keys: identity
                .public_keys()
                .iter()
                .filter(|(key_id, _)| key_ids.contains(key_id))
                .map(|(key_id, key)| (*key_id, key.clone()))
                .collect(),
            next_start_after: None,
        }
    }

    /// The read of the keys `key_ids` of `identity_id`.
    fn keys_query(identity_id: [u8; 32], key_ids: &[KeyID]) -> IdentityWithKeysQuery {
        IdentityWithKeysQuery::by_id(Identifier::new(identity_id)).with_keys(
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                key_ids: key_ids.iter().copied().collect(),
                ..Default::default()
            }),
        )
    }

    /// An entry is checked against only the keys it names, each identity read as an
    /// `IdentityWithKeys` naming them: an identity holding far more keys than the SDK reads a
    /// whole identity with is checked the same way, and no whole identity is read (the mock,
    /// answering none, would fail such a read). A named key proved absent refuses the entry, as
    /// final.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_check_an_entry_against_only_the_keys_it_names() {
        let opened = open_key_exchange_as_initiator(&read(&guide_entry()), &RECOVERY_SECRET)
            .expect("it opens");
        let mut needed = BTreeMap::new();
        opened.add_needed(&mut needed);
        assert_eq!(
            needed,
            BTreeMap::from([
                (
                    Identifier::new(INITIATOR_ID),
                    KeyExchangeKeysNeeded {
                        at_least_height: APPENDED_AT_HEIGHT,
                        key_ids: BTreeSet::from([INITIATOR_KEY_ID]),
                    }
                ),
                (
                    Identifier::new(RECIPIENT_ID),
                    KeyExchangeKeysNeeded {
                        at_least_height: APPENDED_AT_HEIGHT,
                        key_ids: BTreeSet::from([RECIPIENT_KEY_ID]),
                    }
                ),
            ])
        );
        let sdk_answering = |initiator: IdentityWithKeys| async move {
            let mut sdk: Sdk = crate::SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .build()
                .expect("a mock sdk");
            sdk.mock().set_response_height(APPENDED_AT_HEIGHT);
            sdk.mock()
                .expect_fetch(
                    keys_query(INITIATOR_ID, &[INITIATOR_KEY_ID]),
                    Some(initiator),
                )
                .await
                .expect("the initiator's key read is expected");
            sdk.mock()
                .expect_fetch(
                    keys_query(RECIPIENT_ID, &[RECIPIENT_KEY_ID]),
                    Some(holding(&recipient(), &[RECIPIENT_KEY_ID])),
                )
                .await
                .expect("the recipient's key read is expected");
            sdk
        };

        let sdk = sdk_answering(holding(&initiator(), &[INITIATOR_KEY_ID])).await;
        let fetched = sdk
            .fetch_key_exchange_keys(&needed)
            .await
            .expect("the named keys are read");
        assert!(matches!(
            opened.verify_fetched(&fetched, &not_off_at(APPENDED_AT_HEIGHT)),
            Ok(KeyExchangeCheck::Verified(_))
        ));

        // The initiator proved not to hold the key the entry names: refused, final
        let sdk = sdk_answering(holding(&initiator(), &[])).await;
        let fetched = sdk
            .fetch_key_exchange_keys(&needed)
            .await
            .expect("the named keys are read");
        let refused = opened
            .verify_fetched(&fetched, &not_off_at(APPENDED_AT_HEIGHT))
            .map(|_| ())
            .expect_err("the key is proved absent");
        assert!(
            matches!(refused, KeyExchangeError::UnusableKey { .. }),
            "{refused:?}"
        );
        assert!(!refused.is_callers_own_failure(), "final: passed over");
    }

    /// More named keys of one identity than one answer holds are read in several reads, and
    /// put together: every key asked for is covered, held or proved absent, whichever read
    /// named it.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_more_named_keys_than_one_answer_holds_in_several_reads() {
        let per_read = PlatformVersion::latest()
            .drive_abci
            .query
            .max_returned_elements as KeyID;
        let key_ids: Vec<KeyID> = (0..=per_read).collect();
        // It holds every key asked for but 7, in the first read, and 100, in the second
        let many = identity(
            INITIATOR_ID,
            key_ids
                .iter()
                .filter(|key_id| ![7, per_read].contains(*key_id))
                .map(|key_id| {
                    key_v0(
                        *key_id,
                        KeyType::ECDSA_SECP256K1,
                        Purpose::AUTHENTICATION,
                        SecurityLevel::HIGH,
                        None,
                        vec![2; 33],
                        None,
                    )
                })
                .collect(),
        );
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        sdk.mock().set_response_height(APPENDED_AT_HEIGHT);
        let (first, rest) = key_ids.split_at(per_read as usize);
        for chunk in [first, rest] {
            sdk.mock()
                .expect_fetch(keys_query(INITIATOR_ID, chunk), Some(holding(&many, chunk)))
                .await
                .expect("each read is expected");
        }
        let proved = sdk
            .fetch_key_exchange_identity_keys(
                Identifier::new(INITIATOR_ID),
                &key_ids.iter().copied().collect(),
            )
            .await
            .expect("read in two reads");
        assert_eq!(proved.proved_at_height, APPENDED_AT_HEIGHT);
        assert!(proved.exists());
        assert_eq!(
            proved.covered().collect::<Vec<_>>(),
            key_ids,
            "every key asked for is covered"
        );
        assert_eq!(
            proved.key(7),
            ProvedKey::Absent,
            "proved absent by the first read"
        );
        assert_eq!(
            proved.key(per_read),
            ProvedKey::Absent,
            "proved absent by the second read"
        );
        assert!(matches!(proved.key(0), ProvedKey::Held(_)));
        assert_eq!(proved.key(per_read + 1), ProvedKey::NotRead);
    }

    /// A read of some keys is no proof about a key it did not name: checked against a read of
    /// A/{7}, an entry naming A/2 is the caller's own failure, never refused. A read naming
    /// A/2 that proves it absent refuses the entry, as final.
    #[test]
    fn should_judge_a_named_key_only_by_a_read_that_covered_it() {
        let opened = open_key_exchange_as_initiator(&read(&guide_entry()), &RECOVERY_SECRET)
            .expect("it opens");
        let recipient_keys = keys_at(&recipient(), APPENDED_AT_HEIGHT);
        let initiator_read = |keys: Vec<(KeyID, Option<IdentityPublicKey>)>| {
            ProvedKeys::new(
                Identifier::new(INITIATOR_ID),
                &keys.iter().map(|(key_id, _)| *key_id).collect(),
                keys.into_iter()
                    .filter_map(|(key_id, key)| key.map(|key| (key_id, key)))
                    .collect(),
                APPENDED_AT_HEIGHT,
            )
        };

        let not_read = opened
            .verify(
                &initiator_read(vec![(7, Some(initiator_key(None)))]),
                &recipient_keys,
                &not_off_at(APPENDED_AT_HEIGHT),
            )
            .map(|_| ())
            .expect_err("key 2 was not read");
        assert_eq!(
            not_read,
            KeyExchangeError::KeyNotRead {
                identity: Identifier::new(INITIATOR_ID),
                key_id: INITIATOR_KEY_ID,
            }
        );
        assert!(not_read.is_callers_own_failure(), "not judged");

        let absent = opened
            .verify(
                &initiator_read(vec![(INITIATOR_KEY_ID, None)]),
                &recipient_keys,
                &not_off_at(APPENDED_AT_HEIGHT),
            )
            .map(|_| ())
            .expect_err("key 2 is proved absent");
        assert!(
            matches!(absent, KeyExchangeError::UnusableKey { .. }),
            "{absent:?}"
        );
        assert!(!absent.is_callers_own_failure(), "final");

        assert!(matches!(
            opened.verify(
                &initiator_read(vec![(INITIATOR_KEY_ID, Some(initiator_key(None)))]),
                &recipient_keys,
                &not_off_at(APPENDED_AT_HEIGHT),
            ),
            Ok(KeyExchangeCheck::Verified(_))
        ));

        // A key handed to the constructor outside what the read covered is left out: coverage
        // is what the read named, never what happens to be held
        let covering_7 = ProvedKeys::new(
            Identifier::new(INITIATOR_ID),
            &BTreeSet::from([7]),
            BTreeMap::from([(INITIATOR_KEY_ID, initiator_key(None))]),
            APPENDED_AT_HEIGHT,
        );
        assert_eq!(covering_7.key(INITIATOR_KEY_ID), ProvedKey::NotRead);
        assert_eq!(covering_7.key(7), ProvedKey::Absent);
        assert!(matches!(
            opened.verify(
                &covering_7,
                &recipient_keys,
                &not_off_at(APPENDED_AT_HEIGHT)
            ),
            Err(KeyExchangeError::KeyNotRead { .. })
        ));
    }

    /// Every failed read fails the batch, a transport error and a node behind twice included,
    /// so nothing is judged and no entry is passed over; an identity the entry names that was
    /// not fetched is the caller's own failure.
    #[tokio::test]
    async fn should_leave_every_entry_unjudged_when_a_read_fails() {
        let opened = open_key_exchange_as_initiator(&read(&guide_entry()), &RECOVERY_SECRET)
            .expect("it opens");
        let mut needed = BTreeMap::new();
        opened.add_needed(&mut needed);
        let initiator_id = Identifier::new(INITIATOR_ID);
        for failure in ["unreachable", "behind"] {
            let read = key_exchange_keys(&needed, |id, _| {
                let read = match (id == initiator_id, failure) {
                    (true, "unreachable") => Err(Error::Generic("unreachable".to_string())),
                    (true, _) => Ok(keys_at(&initiator(), APPENDED_AT_HEIGHT - 1)),
                    (false, _) => Ok(keys_at(&recipient(), APPENDED_AT_HEIGHT)),
                };
                async move { read }
            })
            .await;
            assert!(read.is_err(), "{failure}");
        }
        let only_recipient = BTreeMap::from([(
            Identifier::new(RECIPIENT_ID),
            keys_at(&recipient(), APPENDED_AT_HEIGHT),
        )]);
        let missing = opened
            .verify_fetched(&only_recipient, &not_off_at(APPENDED_AT_HEIGHT))
            .map(|_| ())
            .expect_err("the initiator was not fetched");
        assert!(matches!(missing, KeyExchangeError::OtherParties { .. }));
        assert!(missing.is_callers_own_failure());
    }

    /// The batch fetch of a reader's identities is `Send`, so a host can spawn it.
    #[cfg(feature = "mocks")]
    #[test]
    fn should_give_an_identity_fetch_a_host_can_spawn() {
        fn spawnable<T: Send>(_: T) {}
        let sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        let needed = BTreeMap::new();
        spawnable(sdk.fetch_key_exchange_keys(&needed));
        let key_ids = BTreeSet::new();
        spawnable(sdk.fetch_key_exchange_identity_keys(Identifier::new(INITIATOR_ID), &key_ids));
        spawnable(sdk.fetch_key_exchange_own_identity(Identifier::new(RECIPIENT_ID)));
    }

    /// A reader whose keys stay in a signer opens through a decapsulation callback, by the same
    /// rules: a secret opens the entry, a key not held passes it over, an unavailable one
    /// defers it, a ciphertext that is not one passes it over, and the callback's own failure
    /// is returned as it is, judging nothing.
    #[tokio::test]
    async fn should_open_through_a_decapsulation_callback() {
        let entry = read(&guide_entry());
        let me = proved_at(&recipient(), APPENDED_AT_HEIGHT);
        let decapsulating =
            |_: &IdentityPublicKey, kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]| {
                let secret =
                    ml_kem_768_ecdh_p384::decapsulate(kem_ciphertext, &RECIPIENT_PRIVATE_KEY)
                        .expect("it decapsulates");
                std::future::ready(Ok::<_, String>(RecipientDecapsulation::Secret(secret)))
            };
        assert!(matches!(
            open_key_exchange_as_recipient_with(&entry, &me, decapsulating).await,
            Ok(Ok(RecipientOpening::Opened(_)))
        ));
        let answering = |answer: fn() -> RecipientDecapsulation| {
            move |_: &IdentityPublicKey, _: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]| {
                std::future::ready(Ok::<_, String>(answer()))
            }
        };
        assert!(matches!(
            open_key_exchange_as_recipient_with(
                &entry,
                &me,
                answering(|| RecipientDecapsulation::NotHeld)
            )
            .await,
            Ok(Err(KeyExchangeError::NotForRecipient))
        ));
        assert!(matches!(
            open_key_exchange_as_recipient_with(
                &entry,
                &me,
                answering(|| RecipientDecapsulation::Unavailable)
            )
            .await,
            Ok(Ok(RecipientOpening::KeyUnavailable {
                key_id: RECIPIENT_KEY_ID
            }))
        ));
        assert!(matches!(
            open_key_exchange_as_recipient_with(
                &entry,
                &me,
                answering(|| RecipientDecapsulation::InvalidCiphertext)
            )
            .await,
            Ok(Err(KeyExchangeError::NotForRecipient))
        ));
        let failing = |_: &IdentityPublicKey, _: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]| {
            std::future::ready(Err::<RecipientDecapsulation, _>(
                "the signer is gone".to_string(),
            ))
        };
        assert_eq!(
            open_key_exchange_as_recipient_with(&entry, &me, failing)
                .await
                .map(|_| ()),
            Err("the signer is gone".to_string())
        );
    }

    /// Two identities can hold the same key: an entry the key opens is opened only as the
    /// identity it names.
    #[test]
    fn should_open_an_entry_only_as_the_identity_it_names() {
        let entry = read(&guide_entry());
        let same_key = identity(
            [0x34; 32],
            vec![recipient_key(
                RECIPIENT_KEY_ID,
                &RECIPIENT_PRIVATE_KEY,
                None,
            )],
        );
        assert_eq!(
            open_as_recipient(&entry, &same_key, private_key_of).map(|_| ()),
            Err(KeyExchangeError::NotForRecipient)
        );
        assert!(open_as_recipient(&entry, &recipient(), private_key_of).is_ok());
    }

    // ---------------------------------------------------------------------
    // Writing from a wallet whose secrets stay in a signer
    // ---------------------------------------------------------------------

    /// [`prepare_key_exchange_in_row_from`] with the guide's inputs, the recovery block sealed
    /// by `seal_recovery`, which counts its calls in `sealed`.
    async fn prepare_in_row(
        initiator: &Identity,
        recipient: &Identity,
        row: u8,
        sealed: &std::cell::Cell<u32>,
    ) -> Result<Result<PreparedKeyExchange, KeyExchangeError>, String> {
        prepare_key_exchange_in_row_from(
            initiator,
            INITIATOR_KEY_ID,
            recipient,
            RECIPIENT_KEY_ID,
            row,
            APPENDED_AT,
            &RANDOMNESS,
            |kem_ciphertext, shared_secret| {
                sealed.set(sealed.get() + 1);
                std::future::ready(Ok(key_exchange_recovery(
                    &RECOVERY_SECRET,
                    kem_ciphertext,
                    shared_secret,
                )))
            },
        )
        .await
    }

    /// A writer whose recovery secret stays in its signer prepares, from the row and the
    /// recovery block the signer gives, the entry a writer holding the secret prepares: the
    /// guide's vector, byte for byte. A row that is not one of the 16 and a key the rules
    /// refuse are refused before the signer is asked for anything, and the signer's own
    /// failure is the caller's, with nothing prepared.
    #[tokio::test]
    async fn should_prepare_in_a_given_row_the_entry_the_recovery_secret_prepares() {
        let row = platform_encryption::key_exchange_row(&RECOVERY_SECRET, &INITIATOR_ID);
        assert_eq!(row, 6, "the guide's row");
        let sealed = std::cell::Cell::new(0);
        let prepared = prepare_in_row(&initiator(), &recipient(), row, &sealed)
            .await
            .expect("the signer sealed")
            .expect("prepared");
        assert_eq!(sealed.get(), 1);
        assert_eq!(prepared.bucket(), 108);
        let signature =
            ecdsa_p384::sign(prepared.signing_message(), &INITIATOR_PRIVATE_KEY).expect("signed");
        let entry = prepared.seal(&signature).expect("sealed").entry;
        assert_eq!(
            hex::encode(sha256::Hash::hash(&entry).to_byte_array()),
            GUIDE_ENTRY_SHA256
        );
        assert_eq!(entry, guide_entry().entry);

        // Another row: another bucket of the recipient's column, the same entry otherwise
        let elsewhere = prepare_in_row(&initiator(), &recipient(), 15, &sealed)
            .await
            .expect("the signer sealed")
            .expect("prepared");
        assert_eq!(elsewhere.bucket(), 0xFC);

        let sealed = std::cell::Cell::new(0);
        let out_of_grid = prepare_in_row(&initiator(), &recipient(), 16, &sealed)
            .await
            .expect("the signer is not asked")
            .expect_err("row 16 is not one of the 16");
        assert!(matches!(out_of_grid, KeyExchangeError::InvalidRow(16)));
        // The row is the caller's argument, checked before anything is encapsulated or read:
        // the caller's own failure, which judges no entry
        assert!(out_of_grid.is_callers_own_failure());
        assert_eq!(
            sealed.get(),
            0,
            "nothing was sealed for a row out of the grid"
        );
        let disabled = identity(
            RECIPIENT_ID,
            vec![recipient_key(
                RECIPIENT_KEY_ID,
                &RECIPIENT_PRIVATE_KEY,
                Some(APPENDED_AT),
            )],
        );
        assert!(matches!(
            prepare_in_row(&initiator(), &disabled, row, &sealed).await,
            Ok(Err(KeyExchangeError::UnusableKey { .. }))
        ));
        assert!(matches!(
            prepare_in_row(&initiator(), &initiator(), row, &sealed).await,
            Ok(Err(KeyExchangeError::SameIdentity))
        ));
        assert_eq!(sealed.get(), 0, "the signer was asked for nothing");

        let failed = prepare_key_exchange_in_row_from(
            &initiator(),
            INITIATOR_KEY_ID,
            &recipient(),
            RECIPIENT_KEY_ID,
            row,
            APPENDED_AT,
            &RANDOMNESS,
            |_, _| std::future::ready(Err("the signer is gone".to_string())),
        )
        .await;
        assert_eq!(failed.map(|_| ()), Err("the signer is gone".to_string()));

        // The public entry point draws its own randomness: two exchanges, two secrets
        let mut rng = StdRng::seed_from_u64(7);
        let mut fresh = Vec::new();
        for _ in 0..2 {
            let prepared = prepare_key_exchange_in_row_with(
                &initiator(),
                INITIATOR_KEY_ID,
                &recipient(),
                RECIPIENT_KEY_ID,
                row,
                APPENDED_AT,
                &mut rng,
                |kem_ciphertext, shared_secret| {
                    std::future::ready(Ok::<_, String>(key_exchange_recovery(
                        &RECOVERY_SECRET,
                        kem_ciphertext,
                        shared_secret,
                    )))
                },
            )
            .await
            .expect("the signer sealed")
            .expect("prepared");
            fresh.push(prepared.exchange_id);
        }
        assert_ne!(fresh[0], fresh[1]);
    }

    /// The read naming the key the key exchange contract keeps as the recipient's current one.
    #[cfg(feature = "mocks")]
    fn current_key_query() -> IdentityWithKeysQuery {
        IdentityWithKeysQuery::by_id(Identifier::new(RECIPIENT_ID)).with_keys(
            IdentityKeySelection::Selected(SelectedIdentityKeys {
                current_contract_bound: BTreeSet::from([ContractBoundKeyKind {
                    contract_id: key_exchange_contract::ID_BYTES,
                    document_type_name: Some(KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string()),
                    purpose: Purpose::DECRYPTION,
                }]),
                ..Default::default()
            }),
        )
    }

    /// The page of the recipient's keys after `start_after`.
    #[cfg(feature = "mocks")]
    fn keys_page_query(start_after: Option<KeyID>) -> IdentityKeysPageQuery {
        IdentityKeysPageQuery {
            identity_id: Identifier::new(RECIPIENT_ID),
            start_after,
        }
    }

    /// A page holding `keys` of the recipient, with `next_start_after`.
    #[cfg(feature = "mocks")]
    fn keys_page(
        keys: Vec<IdentityPublicKey>,
        next_start_after: Option<KeyID>,
    ) -> IdentityKeysPage {
        IdentityKeysPage {
            identity_id: Identifier::new(RECIPIENT_ID),
            revision: 0,
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            next_start_after,
        }
    }

    /// A mock SDK whose answers are proved at [`APPENDED_AT_HEIGHT`] and [`APPENDED_AT`], and
    /// whose read of the recipient's current key gives `current`.
    #[cfg(feature = "mocks")]
    async fn sdk_with_current_key(current: Option<Vec<IdentityPublicKey>>) -> Sdk {
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .set_response_height(APPENDED_AT_HEIGHT)
            .set_response_time_ms(APPENDED_AT);
        let answer = current.map(|keys| IdentityWithKeys {
            id: Identifier::new(RECIPIENT_ID),
            balance: Some(0),
            revision: 0,
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            next_start_after: None,
        });
        sdk.mock()
            .expect_fetch(current_key_query(), answer)
            .await
            .expect("the current key read is expected");
        sdk
    }

    #[cfg(feature = "mocks")]
    const PROVED_AT: KeyExchangeProvedAt = KeyExchangeProvedAt {
        height: APPENDED_AT_HEIGHT,
        time_ms: APPENDED_AT,
    };

    /// A writer reads the key the contract names as the recipient's current one, in one small
    /// read, and writes to it when the rule takes it. No page of the recipient's keys is read
    /// (the mock, expecting none, would fail it). A recipient proved absent is final.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_the_recipient_s_current_key_in_one_read() {
        let current = recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None);
        let sdk = sdk_with_current_key(Some(vec![current.clone()])).await;
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Key {
                key: current,
                proved_at: PROVED_AT
            }
        );

        let sdk = sdk_with_current_key(None).await;
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::IdentityNotFound {
                proved_at: PROVED_AT
            }
        );
    }

    /// The contract's reference stays on the key registered last, disabled or not. When that
    /// key takes no exchange, the recipient's keys are read page by page, keys only, and the
    /// answer is the key in force with the highest id. A key is judged at the later of the
    /// writer's clock and its proof's block time: one disabled between the two is not taken.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_fall_back_to_an_older_key_still_in_force() {
        let disabled = recipient_key(9, &[0x46; 112], Some(APPENDED_AT - 1));
        let older = recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None);
        let oldest = recipient_key(1, &[0x45; 112], None);
        let other = initiator_key(None);
        let mut sdk = sdk_with_current_key(Some(vec![disabled.clone()])).await;
        sdk.mock()
            .expect_fetch(
                keys_page_query(None),
                Some(keys_page(
                    vec![oldest, other.clone(), older.clone(), disabled.clone()],
                    None,
                )),
            )
            .await
            .expect("the page is expected");
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Key {
                key: older,
                proved_at: PROVED_AT
            }
        );

        // Every key read, at one block, and none takes an exchange: final
        let mut sdk = sdk_with_current_key(Some(vec![])).await;
        sdk.mock()
            .expect_fetch(
                keys_page_query(None),
                Some(keys_page(vec![other, disabled.clone()], None)),
            )
            .await
            .expect("the page is expected");
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::NoUsableKey {
                proved_at: PROVED_AT
            }
        );

        // In force by the writer's clock, disabled by the block its proof is of
        let disabled_since = recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, Some(100));
        let mut sdk = sdk_with_current_key(Some(vec![disabled_since.clone()])).await;
        sdk.mock()
            .expect_fetch(
                keys_page_query(None),
                Some(keys_page(vec![disabled_since], None)),
            )
            .await
            .expect("the page is expected");
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::NoUsableKey {
                proved_at: PROVED_AT
            }
        );
    }

    /// A writer never reads all the keys of another identity: at most
    /// [`KEY_EXCHANGE_RECIPIENT_KEY_PAGES`] pages. A recipient with more keys and none found is
    /// "cannot tell", never "no key", and no further page is read (the mock, expecting none,
    /// would fail it). Pages of different blocks prove nothing together either. A key found is
    /// proved by its own page, whatever the others hold.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_stop_at_the_bound_and_never_take_unread_keys_for_none() {
        assert_eq!(KEY_EXCHANGE_RECIPIENT_KEY_PAGES, 2);
        let other = |key_id: KeyID| {
            key_v0(
                key_id,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
                vec![2; 33],
                None,
            )
        };
        let full_page =
            |from: KeyID| keys_page((from..from + 100).map(other).collect(), Some(from + 99));

        // Two full pages, no key: past the bound
        let mut sdk = sdk_with_current_key(Some(vec![])).await;
        for (start_after, from) in [(None, 0), (Some(99), 100)] {
            sdk.mock()
                .expect_fetch(keys_page_query(start_after), Some(full_page(from)))
                .await
                .expect("the page is expected");
        }
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Unsettled {
                keys_read: 200,
                more_keys: true
            }
        );

        // Every key read, in pages of two blocks, no key: nothing proves there is none
        let last_page = keys_page(vec![other(100)], None);
        let mut sdk = sdk_with_current_key(Some(vec![])).await;
        sdk.mock()
            .expect_fetch(keys_page_query(None), Some(full_page(0)))
            .await
            .expect("the page is expected");
        sdk.mock()
            .expect_fetch(keys_page_query(Some(99)), Some(last_page))
            .await
            .expect("the page is expected");
        sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
            keys_page_query(Some(99)),
            APPENDED_AT_HEIGHT + 1,
        );
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Unsettled {
                keys_read: 101,
                more_keys: false
            }
        );

        // A key in the second page, of another block: proved by its own page
        let key = recipient_key(150, &RECIPIENT_PRIVATE_KEY, None);
        let mut second: Vec<IdentityPublicKey> = (100..150).map(other).collect();
        second.push(key.clone());
        let mut sdk = sdk_with_current_key(Some(vec![])).await;
        sdk.mock()
            .expect_fetch(keys_page_query(None), Some(full_page(0)))
            .await
            .expect("the page is expected");
        sdk.mock()
            .expect_fetch(
                keys_page_query(Some(99)),
                Some(keys_page(second, Some(150))),
            )
            .await
            .expect("the page is expected");
        sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
            keys_page_query(Some(99)),
            APPENDED_AT_HEIGHT + 1,
        );
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Key {
                key,
                proved_at: KeyExchangeProvedAt {
                    height: APPENDED_AT_HEIGHT + 1,
                    time_ms: APPENDED_AT
                }
            }
        );
    }

    /// A page proved before the first read cannot overrule it. The first read, at height H,
    /// shows the current key disabled. A node one block behind still serves that key as in
    /// force, and a node from before the identity existed serves no identity at all: neither
    /// is taken, as a key or as a verdict, and the answer is "cannot tell", to read again.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_not_let_an_older_page_overrule_the_first_read() {
        let disabled = recipient_key(9, &[0x46; 112], Some(APPENDED_AT - 1));
        let still_enabled = recipient_key(9, &[0x46; 112], None);

        // The page, at H - 1, holds key 9 as in force
        let mut sdk = sdk_with_current_key(Some(vec![disabled.clone()])).await;
        sdk.mock()
            .expect_fetch(
                keys_page_query(None),
                Some(keys_page(vec![still_enabled], None)),
            )
            .await
            .expect("the page is expected");
        sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
            keys_page_query(None),
            APPENDED_AT_HEIGHT - 1,
        );
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Unsettled {
                keys_read: 0,
                more_keys: false
            }
        );

        // The page, at H - 1, proves no identity, which the first read proved exists
        let mut sdk = sdk_with_current_key(Some(vec![disabled.clone()])).await;
        sdk.mock()
            .expect_fetch(keys_page_query(None), None::<IdentityKeysPage>)
            .await
            .expect("the page is expected");
        sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
            keys_page_query(None),
            APPENDED_AT_HEIGHT - 1,
        );
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Unsettled {
                keys_read: 0,
                more_keys: false
            }
        );

        // A page at the first read's height or after it is taken as before
        let older = recipient_key(RECIPIENT_KEY_ID, &RECIPIENT_PRIVATE_KEY, None);
        let mut sdk = sdk_with_current_key(Some(vec![disabled.clone()])).await;
        sdk.mock()
            .expect_fetch(
                keys_page_query(None),
                Some(keys_page(vec![older.clone(), disabled], None)),
            )
            .await
            .expect("the page is expected");
        sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
            keys_page_query(None),
            APPENDED_AT_HEIGHT + 1,
        );
        assert_eq!(
            sdk.fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
                .await
                .expect("read"),
            KeyExchangeRecipientKeyRead::Key {
                key: older,
                proved_at: KeyExchangeProvedAt {
                    height: APPENDED_AT_HEIGHT + 1,
                    time_ms: APPENDED_AT
                }
            }
        );
    }

    /// The bucket counts, read through the SDK, come with the block they are proved at: the
    /// earliest of the four reads, since every count is at least what it was then.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_give_the_bucket_counts_with_the_earliest_block_they_are_proved_at() {
        use drive_proof_verifier::types::Elements;

        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .set_response_height(APPENDED_AT_HEIGHT)
            .set_response_time_ms(APPENDED_AT);
        let queries = key_exchange_count_queries().expect("the count queries");
        for query in &queries {
            // Bucket `b` holds `b` entries
            let counts: Elements = query
                .keys
                .iter()
                .map(|key| {
                    (
                        key.clone(),
                        Some(Element::PrivateDocumentStore(
                            u64::from(key[0]),
                            5_120,
                            0,
                            None,
                        )),
                    )
                })
                .collect();
            sdk.mock()
                .expect_fetch_many(query.clone(), Some(counts))
                .await
                .expect("the count read is expected");
        }
        // The third read is served from the block before
        sdk.mock()
            .set_response_height_for_many::<Vec<u8>, Element, _, Elements>(
                queries[2].clone(),
                APPENDED_AT_HEIGHT - 1,
            );

        let counted = sdk.fetch_key_exchange_counts().await.expect("counted");
        assert_eq!(
            (counted.proved_at_height, counted.proved_at_time_ms),
            (APPENDED_AT_HEIGHT - 1, APPENDED_AT)
        );
        assert!(counted
            .counts
            .iter()
            .enumerate()
            .all(|(bucket, count)| *count == bucket as u64));
    }

    /// A read that fails is the error, to read again: it says nothing of the recipient.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_fail_a_recipient_key_read_that_is_not_answered() {
        let sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        assert!(sdk
            .fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
            .await
            .is_err());
        // The current key read answered, the page not
        let sdk = sdk_with_current_key(Some(vec![])).await;
        assert!(sdk
            .fetch_key_exchange_recipient_key(Identifier::new(RECIPIENT_ID), 1)
            .await
            .is_err());
    }
}
