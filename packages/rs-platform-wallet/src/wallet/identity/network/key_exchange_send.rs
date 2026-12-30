//! Writing a private key exchange (protocol version 16) from one of the wallet's identities:
//! everything up to the sealed entry, and what the wallet knows of it once it is paid for.
//!
//! `dash_sdk::platform::key_exchange` owns the format and the rules: which keys an exchange
//! uses, where it is written, how it is prepared, signed and sealed. The wallet's part is the
//! order of a send and what stops one before anything is paid
//! (`PlatformWallet::send_key_exchange` pays for the entry and runs these in order):
//!
//! 1. **No second exchange for a pair.** See below.
//! 2. **Proved keys.** The writer's identity is read whole, proved, and folded into the
//!    wallet's copy of it; its signing key is chosen by the SDK's rule. The recipient's key is
//!    read with a bound, keys only (`Sdk::fetch_key_exchange_recipient_key`): the wallet never
//!    reads another identity whole. Both proofs must be recent
//!    ([`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`]).
//! 3. **Sealing.** The SDK prepares the exchange in the row the signer gives, with the recovery
//!    block the signer seals; the signer signs it; the SDK checks the signature and seals
//!    the entry. The signer then opens the entry's recovery block again: an entry
//!    that does not give its secret back is never paid for.
//! 4. **Hand-over.** The wallet proves the signing key again and checks both keys before
//!    handing the entry to the payment step.
//!
//! The sender recovery secret and the private keys stay in the signer
//! ([`KeyExchangeWriterCryptoProvider`]). The wallet wipes the sealed and recovered copies of
//! the exchange secret before it reads the signing key again: a document that goes with the
//! exchange in one payment is sealed before that too. The exchange enters the book the way
//! every exchange does, read back from its bucket and checked against both identities as the
//! network proves them at its block
//! ([`IdentityWallet::key_exchange_send_outcome`]). That read is also what proves it appended:
//! the payment's own result proves only that its notes were spent.
//!
//! # A second exchange for a pair
//!
//! A second exchange between two identities is a wasted fee and a redundant exchange. It is
//! not a failure of correctness or of safety: both exchanges are valid, both parties keep
//! both, a document names its exchange inside its own ciphertext, and both parties pick the
//! same one for a new document (the newest that still takes one,
//! [`IdentityWallet::find_key_exchange`]) once both have read their buckets. What follows keeps
//! that cost rare. None of it is needed for an exchange to be right.
//!
//! - **One send at a time on a wallet**, so two calls for a pair cannot both find no earlier
//!   one.
//! - **Saved spends** ([`IdentityWallet::refuse_pending_key_exchange`]). A payment is saved
//!   before it is broadcast and kept until its result is proved, across restarts. A send is
//!   refused while one carries an exchange between the two identities, whichever wrote it.
//!   Saved spends that cannot be read refuse the send too.
//! - **The wallet's own reading of its buckets**
//!   ([`IdentityWallet::established_key_exchange`]). The wallet reads its buckets, its
//!   own row among them, and refuses when it keeps an exchange with the other identity that
//!   still takes new documents. This is how a wallet that lost its saved spends (restored from
//!   its seed, or cleared) finds an exchange that was appended.
//! - **That reading is held to proved counts.** It is trusted only when the reader was served
//!   every entry it counted in the writer's buckets, and every one of those buckets is read
//!   up to a count the send proves itself, at a block no older than the latest one a payment
//!   of the wallet's was proved settled at. A node that is behind, or a page that came back
//!   short, refuses the send instead of letting it through.
//!
//! The block a payment settled in comes from two places. A send keeps the block its own
//! payment settled in, in memory. The shielded store keeps, across restarts, the block of the
//! latest scan that marked notes spent, which is what settles a payment a send did not see
//! settle. The send only reads the store's.
//!
//! That height moves with every shielded scan that reads actions, so a send can be refused
//! with [`PlatformWalletError::KeyExchangeScanBehind`] whenever the node serving its counts is
//! behind the wallet's shielded scan. It is retryable, and a host must be ready to retry it.
//!
//! What remains, each costing one more fee and one redundant, valid exchange:
//!
//! - A wallet restarted right after a send's payment settled, before its shielded scan has
//!   read that block, has neither a saved spend nor a floor.
//! - A send refused as behind is retried, and every read of the retry (the reader's counts and
//!   pages, and the send's own counts) is served by a node that has not reached the block of
//!   the entry. Those reads agree with each other and show no entry, and nothing remembers
//!   that an earlier read counted one.
//! - A payment still waiting in a mempool when the wallet is restored from its seed on another
//!   device, or after its shielded store was cleared, shows nowhere.
//!
//! The first two close only with a durable record of the wallet's own key exchange payments
//! (the block each settled in, and the bucket counts already seen), which this module does
//! not keep: dashpay/platform#7030.

use dpp::identity::IdentityPublicKey;
use platform_encryption::{
    KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_RECOVERY_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
};

use super::key_exchanges::{KeyExchangeCryptoProvider, KeyExchangeSent};
use crate::error::PlatformWalletError;
// What the steps of a send use. `PlatformWallet::send_key_exchange`, their one caller, pays
// from shielded notes, so they are built with the `shielded` feature only.
#[cfg(feature = "shielded")]
use {
    super::key_exchanges::{identity_buckets, KeyExchangeSource},
    super::loading::FoldStoreFailure,
    super::{ContactCryptoProvider, IdentityWallet},
    crate::broadcaster::TransactionBroadcaster,
    crate::wallet::identity::{BookIncarnation, StoredKeyExchange},
    crate::BlockTime,
    dash_sdk::platform::key_exchange::{
        key_exchange_initiator_key, key_exchange_initiator_keys, key_exchange_recipient_key,
        open_key_exchange_with_secret, prepare_key_exchange_in_row_with, KeyExchangeEntry,
        KeyExchangeError, KeyExchangeProvedAt, KeyExchangeRecipientKeyRead,
        KeyExchangeSigningCutOff, ProvedKey,
    },
    dash_sdk::platform::types::identity_with_keys::fetch_large_identity,
    dash_sdk::platform::{FetchMany, IdentityKeysQuery},
    dpp::dashcore::key::rand::rngs::StdRng,
    dpp::dashcore::key::rand::SeedableRng,
    dpp::identity::accessors::IdentityGettersV0,
    dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0,
    dpp::identity::v0::IdentityV0,
    dpp::identity::{Identity, KeyID},
    dpp::prelude::{Identifier, TimestampMillis},
    platform_encryption::{key_exchange_column, KEY_EXCHANGE_BUCKETS},
    std::collections::BTreeSet,
    zeroize::{Zeroize, Zeroizing},
};

/// How far from the device clock, in either direction, the block time of a proved read may be
/// for the wallet to write an exchange from it: ten minutes. Platform makes a block at least
/// every three minutes, so a proof further off comes from a node that is behind, or the device
/// clock is wrong. A key disabled since that block would make an exchange both readers refuse,
/// paid for all the same.
///
/// The clock is read when each proof is checked, and all proofs are checked again once the
/// signing key is read back, right before payment: a send that stalled while
/// it read or signed does not go on from proofs that have aged past the bound.
///
/// The bound narrows that window and cannot close it: a key disabled between the read and the
/// block that appends the entry still refuses it. The wallet then never reads the exchange as
/// proved ([`KeyExchangeSendOutcome::NotYetProved`]), and nothing is written under it.
pub const KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS: u64 = 10 * 60 * 1000;

/// The device clock, in milliseconds, read each time a send judges a proof by it.
#[cfg(feature = "shielded")]
pub(crate) type Clock<'a> = &'a (dyn Fn() -> TimestampMillis + Send + Sync);

/// What the signer gives for an exchange's signature
/// ([`KeyExchangeWriterCryptoProvider::sign_key_exchange`]).
pub enum KeyExchangeSignature {
    /// The key's signature over the message: 96 bytes.
    Signature(Vec<u8>),
    /// The seed does not derive the key the identity registered there: an identity whose key
    /// came from another source, or a key id no seed derives a key at. Nothing was signed. Not
    /// a fault: the wallet tries the identity's next key.
    KeyNotHeld,
}

// A signature links the wallet to the entry that carries it, so it is not printed
impl std::fmt::Debug for KeyExchangeSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Signature(_) => f.write_str("Signature(..)"),
            Self::KeyNotHeld => f.write_str("KeyNotHeld"),
        }
    }
}

/// What the wallet needs of an identity's seed to write a key exchange, beyond what reading
/// them takes ([`KeyExchangeCryptoProvider`]), answered in the signer that holds the seed.
/// Neither the sender recovery secret nor a private key crosses this boundary: only a sealed
/// recovery block and a signature, both of which the entry carries.
///
/// The glue crate implements it over the resolver-backed signer, which derives the sender
/// recovery secret at the SDK's one path for it and the `ECDSA_P384` key in the Dash P-384
/// tree, at the key's id.
#[async_trait::async_trait]
pub trait KeyExchangeWriterCryptoProvider: KeyExchangeCryptoProvider {
    /// The recovery block of an exchange the identity at `identity_index` writes:
    /// `shared_secret` sealed under its sender recovery secret and bound to `kem_ciphertext`
    /// (`platform_encryption::key_exchange_recovery`), which
    /// [`KeyExchangeCryptoProvider::open_key_exchange_recovery`] opens again.
    async fn seal_key_exchange_recovery(
        &self,
        identity_index: u32,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> Result<[u8; KEY_EXCHANGE_RECOVERY_LEN], PlatformWalletError>;

    /// `message`, the 32 bytes an exchange's initiator signs, signed with the private key of
    /// `key`, the identity's `ECDSA_P384` key, once the private key the seed derives
    /// at that key id is checked to be `key`'s. A key the seed does not derive, whatever the
    /// reason, is [`KeyExchangeSignature::KeyNotHeld`], never an error: an error ends the send.
    async fn sign_key_exchange(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        message: &[u8; 32],
    ) -> Result<KeyExchangeSignature, PlatformWalletError>;
}

/// What `PlatformWallet::send_key_exchange` gives once the notes that pay for the exchange are
/// proved spent. A caller must tell the two apart: nothing is written under an exchange before
/// it is proved appended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyExchangeSendOutcome {
    /// The entry was read back from its bucket, proved, and checked against both identities as
    /// the network proves them at its block: the wallet keeps the exchange
    /// ([`IdentityWallet::find_key_exchange`]), and documents can be keyed by it.
    Proved(KeyExchangeSent),
    /// The notes that pay for the exchange are proved spent, and the wallet has not read the
    /// entry back yet: most often the node had not reached its block, or proved an identity
    /// before it. Write nothing under the exchange, and do not send it again yet. A later
    /// [`IdentityWallet::sync_key_exchanges`] reads it, and
    /// [`IdentityWallet::find_key_exchange`] then gives it.
    ///
    /// Also when the host's secure store was locked: the wallet keeps an exchange only with
    /// its secret wrapped under a key that store holds, so the entry was read and left for
    /// later. A send does not ask the store before it pays (a signer that needs the device
    /// unlocked fails first, and nothing is lost): the exchange is kept by the next sync with
    /// the store unlocked.
    ///
    /// It stays this way for good in three cases, which the wallet cannot tell from an entry
    /// not served yet. The readers refuse the entry: a key it names was disabled or expired
    /// before the block that appended it. Or the network turned ECDSA P-384 off between the
    /// send's read of the switch and the block that appended the entry, a payment the shielded
    /// sync broadcast again after that included: every reader refuses an entry appended from
    /// that time on. Or the entry was never appended: the proof shows that the notes were
    /// spent, not by which transition, and a spend of the same notes from another device of
    /// this wallet that landed first shows the same. An app that still finds no exchange with
    /// the identity once a later sync has read the buckets to their end may send again. That
    /// send writes a new exchange to the keys in force, unless ECDSA P-384 is off: it is then
    /// refused with [`PlatformWalletError::KeyExchangeSigningTurnedOff`], for good, and no
    /// exchange can be written to the identity in this entry format.
    NotYetProved(KeyExchangeSent),
}

impl KeyExchangeSendOutcome {
    /// The exchange the send sealed and spent notes for: appended when the outcome is
    /// [`Self::Proved`], not known to be when it is [`Self::NotYetProved`].
    pub fn sent(&self) -> &KeyExchangeSent {
        match self {
            Self::Proved(sent) | Self::NotYetProved(sent) => sent,
        }
    }

    /// Whether the exchange is proved appended, so that documents can be keyed by it.
    pub fn is_proved(&self) -> bool {
        matches!(self, Self::Proved(_))
    }
}

/// Where a send reads the two identities and the bucket counts from: the network, through the
/// SDK, or a test's canned answers.
#[cfg(feature = "shielded")]
#[async_trait::async_trait]
pub(crate) trait KeyExchangeWriteSource: Send + Sync {
    /// The writer's signing key alone, proved at hand-over, or proof it is absent.
    /// A failed lookup returns retryable [`PlatformWalletError::IdentityLookupFailed`].
    async fn signing_key(
        &self,
        id: Identifier,
        key_id: KeyID,
    ) -> Result<(Option<IdentityPublicKey>, KeyExchangeProvedAt), PlatformWalletError>;

    /// The writer's own identity `id` whole, as the network proves it, `None` when it is proved
    /// absent, with the block the proof is of. The writer controls its keys, so it is read
    /// whole.
    async fn initiator(
        &self,
        id: Identifier,
    ) -> Result<(Option<Identity>, BlockTime), PlatformWalletError>;

    /// The key of the identity `id` to write an exchange to at `at_ms`, read with a bound and
    /// keys only (`Sdk::fetch_key_exchange_recipient_key`).
    async fn recipient_key(
        &self,
        id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError>;

    /// The number of entries in every key exchange bucket, proved, with the earliest block the
    /// reads are of: the reader's own count read (`Sdk::fetch_key_exchange_counts`), its lowest
    /// height and its earliest block time.
    async fn bucket_counts(
        &self,
    ) -> Result<([u64; KEY_EXCHANGE_BUCKETS], KeyExchangeProvedAt), PlatformWalletError>;

    /// When a P-384 signature stopped proving who wrote an exchange, as the network proves it
    /// now (`Sdk::fetch_key_exchange_signing_cut_off`).
    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError>;

    /// The height of the latest block any read through this source was proved at, the ones a
    /// send's reading of its buckets made included (`Sdk::last_seen_height`). It reads
    /// nothing.
    fn latest_proved_height(&self) -> u64;
}

#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl KeyExchangeWriteSource for dash_sdk::Sdk {
    async fn signing_key(
        &self,
        id: Identifier,
        key_id: KeyID,
    ) -> Result<(Option<IdentityPublicKey>, KeyExchangeProvedAt), PlatformWalletError> {
        let query = IdentityKeysQuery::new(id, vec![key_id]);
        let (mut keys, metadata) = IdentityPublicKey::fetch_many_with_metadata(self, query, None)
            .await
            .map_err(|source| PlatformWalletError::IdentityLookupFailed {
                identity_id: id,
                source,
            })?;
        Ok((
            keys.swap_remove(&key_id).flatten(),
            KeyExchangeProvedAt {
                height: metadata.height,
                time_ms: metadata.time_ms,
            },
        ))
    }

    async fn initiator(
        &self,
        id: Identifier,
    ) -> Result<(Option<Identity>, BlockTime), PlatformWalletError> {
        let (identity, metadata) = fetch_large_identity(self, id, None).await?;
        Ok((identity, BlockTime::from(metadata)))
    }

    async fn recipient_key(
        &self,
        id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError> {
        Ok(self.fetch_key_exchange_recipient_key(id, at_ms).await?)
    }

    async fn bucket_counts(
        &self,
    ) -> Result<([u64; KEY_EXCHANGE_BUCKETS], KeyExchangeProvedAt), PlatformWalletError> {
        let counted = self.fetch_key_exchange_counts().await?;
        Ok((
            counted.counts,
            KeyExchangeProvedAt {
                height: counted.proved_at_height,
                time_ms: counted.proved_at_time_ms,
            },
        ))
    }

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        Ok(self.fetch_key_exchange_signing_cut_off().await?)
    }

    fn latest_proved_height(&self) -> u64 {
        self.last_seen_height()
    }
}

/// A sealed exchange ready for payment carries the entry, what it names and what was sealed under
/// its secret, never the secret.
#[cfg(feature = "shielded")]
pub(crate) struct KeyExchangeToSend<T> {
    /// The entry, 1,371 bytes, to append to [`KeyExchangeSent::bucket`].
    pub(crate) entry: Vec<u8>,
    /// What the entry names.
    pub(crate) sent: KeyExchangeSent,
    /// What was sealed under its secret, to be paid for in the same payment.
    pub(crate) sealed_under_it: T,
}

/// An exchange just sealed, for a document written under it in the payment that appends it.
#[cfg(feature = "shielded")]
pub(crate) struct NewKeyExchange<'a> {
    pub(crate) exchange_id: [u8; 32],
    pub(crate) bucket: u8,
    pub(crate) shared_secret: &'a [u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
}

/// Whether a block time is further from `now_ms` than a send writes from
/// ([`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`]), before it or after it.
#[cfg(feature = "shielded")]
fn too_far_from(now_ms: TimestampMillis, block_time_ms: TimestampMillis) -> bool {
    now_ms.abs_diff(block_time_ms) > KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS
}

/// Refuses a read of `identity` proved at a block too far from the device clock to write an
/// exchange from, whatever it proves: a stale proof that an identity is absent or holds no key
/// is no more a verdict than a stale key.
#[cfg(feature = "shielded")]
fn refuse_stale_proof(
    identity: Identifier,
    proved_at: KeyExchangeProvedAt,
    now: Clock<'_>,
) -> Result<(), PlatformWalletError> {
    if too_far_from(now(), proved_at.time_ms) {
        return Err(PlatformWalletError::KeyExchangeProofStale {
            identity,
            proved_at_height: proved_at.height,
        });
    }
    Ok(())
}

/// The signing cut-off as `source` proves it now, refused when ECDSA P-384 is off
/// ([`PlatformWalletError::KeyExchangeSigningTurnedOff`], final). The caller classifies
/// a failed read according to whether this was the post-signing refresh.
///
/// The SDK's read never goes back (`Sdk::fetch_key_exchange_signing_cut_off`): it answers from
/// the latest block it has read the switches at. The send's own reading of its buckets, which
/// comes before this and reads the cut-off through the same SDK, is therefore never newer than
/// what this gives, and a switch that reading saw off is off here.
#[cfg(feature = "shielded")]
async fn read_signing_cut_off(
    source: &dyn KeyExchangeWriteSource,
) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
    let cut_off = source.signing_cut_off().await?;
    match cut_off.off_since_ms() {
        Some(off_since_ms) => {
            Err(PlatformWalletError::KeyExchangeSigningTurnedOff { off_since_ms })
        }
        None => Ok(cut_off),
    }
}

/// The switch must cover the latest read, including a block first seen after signing.
/// A node can be a block behind, so give it one more read before refusing the send.
#[cfg(feature = "shielded")]
async fn ensure_signing_cut_off_current(
    source: &dyn KeyExchangeWriteSource,
    mut cut_off: KeyExchangeSigningCutOff,
    height: u64,
) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
    if cut_off.decides_up_to_height() < height.max(source.latest_proved_height()) {
        cut_off = read_signing_cut_off(source).await?;
        let needed_height = height.max(source.latest_proved_height());
        if cut_off.decides_up_to_height() < needed_height {
            return Err(PlatformWalletError::KeyExchangeSigningCutOffStale {
                proved_at_height: cut_off.proved_at_height(),
                needed_height,
            });
        }
    }
    Ok(cut_off)
}

/// The identity `id` holding only `keys`: what the SDK's rules, which judge a key of an
/// identity, are given for an identity read keys only. Its balance and revision are not read
/// and not used.
#[cfg(feature = "shielded")]
fn identity_with_keys(
    id: Identifier,
    keys: impl IntoIterator<Item = IdentityPublicKey>,
) -> Identity {
    Identity::V0(IdentityV0 {
        id,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    })
}

#[cfg(feature = "shielded")]
impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// The identity index of `initiator_id`, the identity of this wallet that writes an
    /// exchange to `recipient_id`: an exchange is between two identities
    /// ([`PlatformWalletError::KeyExchangeSameIdentity`]), the wallet must hold the writer
    /// ([`PlatformWalletError::IdentityNotFound`]) and hold it with an identity index, which
    /// its sender recovery secret and its signing key are derived at
    /// ([`PlatformWalletError::IdentityIndexNotSet`]). Reads nothing from the network.
    pub(crate) async fn key_exchange_initiator_index(
        &self,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
    ) -> Result<u32, PlatformWalletError> {
        if initiator_id == recipient_id {
            return Err(PlatformWalletError::KeyExchangeSameIdentity);
        }
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        info.identity_manager
            .managed_identity(initiator_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*initiator_id))?
            .identity_index
            .ok_or(PlatformWalletError::IdentityIndexNotSet(*initiator_id))
    }

    /// Refuses a send from `initiator_id`, this wallet's identity at `identity_index`, to
    /// `recipient_id` while an exchange between the two is paid for and unconfirmed
    /// ([`PlatformWalletError::KeyExchangePending`]): `saved` are the `keyExchange` entries of
    /// the wallet's saved, unconfirmed spends, each with the bucket its transition names.
    ///
    /// An entry is one of the wallet's when its recovery block opens with the sender recovery
    /// secret of the identity that wrote it, in `crypto`, and it then says who its two parties
    /// are. Either of the two may have written it: an exchange serves both, so when the wallet
    /// holds the recipient too, with an identity index, its secret is tried as well, and the
    /// parties are compared in either order. An entry another identity wrote does not open,
    /// and is passed over.
    ///
    /// The record of a spend is saved before it is broadcast and kept until its result is
    /// proved, across restarts, so this covers every send of this wallet's store whose outcome
    /// is unknown. Nothing is read from the network.
    pub(crate) async fn refuse_pending_key_exchange<C>(
        &self,
        crypto: &C,
        identity_index: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        saved: &[(u8, Vec<u8>)],
    ) -> Result<(), PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        if saved.is_empty() {
            return Ok(());
        }
        // The identities whose sender recovery secret may open an entry between the two: the
        // writer, and the recipient when it is this wallet's too
        let recipient_index = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            info.identity_manager
                .managed_identity(recipient_id)
                .and_then(|managed| managed.identity_index)
        };
        let writers: Vec<u32> = std::iter::once(identity_index)
            .chain(recipient_index)
            .collect();
        for (bucket, entry) in saved {
            for writer_index in &writers {
                let Some(secret) = crypto
                    .open_key_exchange_recovery(*writer_index, entry)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?
                else {
                    continue;
                };
                // Only the parties it names are read: where and when it is appended is not
                // known
                let saved_entry = KeyExchangeEntry {
                    bucket: *bucket,
                    position: 0,
                    block_height: 0,
                    block_time_ms: 0,
                    data: entry.clone(),
                };
                let Ok(opened) = open_key_exchange_with_secret(&saved_entry, secret, None) else {
                    continue;
                };
                let parties = (opened.initiator_id(), opened.recipient_id());
                if parties == (*initiator_id, *recipient_id)
                    || parties == (*recipient_id, *initiator_id)
                {
                    return Err(PlatformWalletError::KeyExchangePending {
                        recipient: *recipient_id,
                    });
                }
            }
        }
        Ok(())
    }

    /// The writer of an exchange, `initiator_id`, as the network proves it now: read whole
    /// from `source`, checked to be proved recently
    /// ([`PlatformWalletError::KeyExchangeProofStale`]), and folded into the wallet's copy of
    /// it, as an identity update folds its read before it is built
    /// ([`Self::fold_fetched_identity`]). Returns the identity the wallet holds afterwards, and
    /// the block the read was proved at.
    ///
    /// The fold comes before the wallet looks for an exchange the two identities already have
    /// ([`Self::established_key_exchange`]): an exchange written to this identity is
    /// judged by the key the wallet holds for it, and a key another device added is not in a
    /// copy read before it was. An identity the network proves absent signs nothing
    /// ([`PlatformWalletError::KeyExchangeSigningKeyMissing`]).
    pub(crate) async fn read_key_exchange_writer(
        &self,
        source: &dyn KeyExchangeWriteSource,
        initiator_id: &Identifier,
        now: Clock<'_>,
    ) -> Result<(Identity, KeyExchangeProvedAt), PlatformWalletError> {
        let (initiator, block_time) = source
            .initiator(*initiator_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let proved_at = KeyExchangeProvedAt {
            height: block_time.height,
            time_ms: block_time.timestamp,
        };
        refuse_stale_proof(*initiator_id, proved_at, now)?;
        let initiator = initiator.ok_or(PlatformWalletError::KeyExchangeSigningKeyMissing {
            identity: *initiator_id,
        })?;
        let held = self
            .fold_fetched_identity(
                initiator_id,
                &initiator,
                block_time,
                FoldStoreFailure::Return,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok((held, proved_at))
    }

    /// Reads the wallet's key exchange buckets ([`Self::sync_key_exchanges`]), the writer's own
    /// row among them, and gives the exchange the wallet already keeps between `initiator_id`,
    /// this wallet's identity at `identity_index`, and `recipient_id` that a new document can
    /// still be keyed by: exactly [`Self::find_key_exchange`]'s rule, whichever of the two wrote
    /// it. A key exchange send is refused by one, and a document is written under it. An
    /// exchange whose recipient no longer holds the key it was written to as one an exchange can
    /// be written to, disabled or rotated out, does not stand in the way of a new one.
    ///
    /// This is how a wallet that lost the record of a send (restored from its seed, or
    /// cleared) finds out the send landed: the entry is in its row.
    ///
    /// **The reading is trusted only when it is at its end**, else the send is refused
    /// ([`PlatformWalletError::KeyExchangeScanBehind`], retryable), never let through:
    ///
    /// - The reader left no entry for a later sync. One it left because the host's secure
    ///   store is locked, and did not give the key an exchange's secret is wrapped under,
    ///   refuses the send as [`PlatformWalletError::WalletLocked`] instead, which no retry
    ///   gets past. A store that is unlocked and fails to keep a new key fails the reader's
    ///   sync with its own error, which the send passes on: "unlock" would be the wrong
    ///   answer to it.
    /// - The reader was served every entry it counted in the writer's 31 buckets
    ///   (`KeyExchangeSyncReport::entries_not_served`). A node behind the one that counted
    ///   serves a page short of the count, and only the reader knows it stopped there.
    /// - The whole decision is made on one book: the one the writer has before the reader
    ///   reads into it. A writer removed and loaded again has another book, which has not read
    ///   what the first one read or kept. The reader says so when it happens under it
    ///   (`KeyExchangeSyncReport::identities_replaced`), and the send checks which book it
    ///   reads again where it reads the cursors and the kept exchanges, and once more after
    ///   it has looked for an exchange: the recipient's keys are read from the network in
    ///   between, and another book's "none" says nothing of an exchange the first one kept.
    /// - `identities` gives the count of every bucket, proved, and every one of the writer's
    ///   31 buckets is read up to its count. This holds the reading to counts the send takes
    ///   itself, after the reader is done.
    /// - Those counts are proved recently ([`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`]) and at a
    ///   block no older than `settled_at_height`, the latest block a payment that may have
    ///   appended an exchange of the wallet's was proved settled at (0 when none is known).
    ///   An entry such a payment appended is in counts proved at or after that block, so a
    ///   reading held to them has passed it. Counts of an earlier block are read once more.
    ///
    /// The recipient is read for the keys the kept exchanges were written to only, proved, and
    /// only when the wallet keeps an exchange with it. That read must be of a block at or
    /// after those exchanges' blocks: an older one may predate the key and show it absent,
    /// which would pass for "no longer usable". It is read once more when it is older, and
    /// then refused ([`PlatformWalletError::KeyExchangeProofStale`], retryable). A key proved
    /// absent at such a block is a key no exchange can be written to. A failed read is the
    /// error, marked as made before anything was dispatched.
    ///
    /// An exchange written to the writer is judged by the writer's key as the wallet holds
    /// it, which [`Self::read_key_exchange_writer`] read from the network at
    /// `writer_proved_at_height`, before this scan. That read must be of a block at or after
    /// the block of every such exchange the wallet keeps with the recipient, for the same
    /// reason: the scan may keep an exchange written to a key the writer gained after the
    /// read, which the wallet's copy then lacks. An older read refuses the send
    /// ([`PlatformWalletError::KeyExchangeProofStale`], retryable): the next send reads the
    /// writer again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn established_key_exchange<C>(
        &self,
        exchanges: &dyn KeyExchangeSource,
        identities: &dyn KeyExchangeWriteSource,
        crypto: &C,
        identity_index: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        now: Clock<'_>,
        settled_at_height: u64,
        writer_proved_at_height: u64,
    ) -> Result<Option<StoredKeyExchange>, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        // The book the whole decision is made on: the one the writer has before the reader
        // reads into it. A writer removed and loaded again from here on has another book,
        // which has not read what this one read
        let book_read = self
            .key_exchange_book_of(initiator_id)
            .await?
            .ok_or(PlatformWalletError::IdentityNotFound(*initiator_id))?;
        let report = self
            .sync_key_exchanges_from(exchanges, crypto)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // An exchange the reader opened and could not keep, because the host's secure store
        // is locked and did not give the key its secret is wrapped under. Trying again does
        // not get past it, unlocking does. A store that failed to keep a new key for another
        // reason is the sync's own error, passed on above
        if report.wrapping_key_unavailable {
            return Err(PlatformWalletError::WalletLocked);
        }
        if report.deferred_entries > 0 {
            return Err(PlatformWalletError::KeyExchangeScanBehind {
                entries_left: report.deferred_entries,
            });
        }
        // The writer was removed and loaded again while the reader read for it: what was read
        // after that was kept nowhere, and its new book has not read it
        if report.identities_replaced.contains(initiator_id) {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        let row = crypto
            .key_exchange_row(identity_index, initiator_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let buckets = identity_buckets(row, key_exchange_column(initiator_id.as_bytes()));
        // What the reader counted, proved, and was served no page of: only it knows it stopped
        // below a count it had read. Only the writer's own buckets hold an exchange of its
        let not_served: u64 = report
            .entries_not_served
            .iter()
            .filter(|(bucket, _)| buckets.contains(bucket))
            .map(|(_, entries)| entries)
            .sum();
        if not_served > 0 {
            return Err(PlatformWalletError::KeyExchangeScanBehind {
                entries_left: not_served,
            });
        }
        // The reading is held to counts the send proves itself, after the reader is done. A
        // node may serve them from the block before the one the last payment settled in: it
        // is asked once more, then the send is refused
        let mut counted = identities
            .bucket_counts()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        if counted.1.height < settled_at_height {
            counted = identities
                .bucket_counts()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        let (counts, counted_at) = counted;
        if too_far_from(now(), counted_at.time_ms) || counted_at.height < settled_at_height {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        // Read from the writer's book under one lock: whether it is still the book the reader
        // read into, what is left unread of the writer's buckets, the keys of the recipient
        // the kept exchanges with it were written to with the latest block of those
        // exchanges, and the latest block of the exchanges it wrote to the writer
        let (
            same_book,
            entries_left,
            keeps_any,
            written_to,
            kept_at_height,
            kept_to_writer_at_height,
        ) = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let identities = &info.identity_manager;
            let same_book =
                identities.holds_key_exchange_book(&self.core.wallet_id, initiator_id, &book_read);
            let book = identities
                .managed_identity(initiator_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*initiator_id))?
                .key_exchanges();
            let entries_left: u64 = buckets
                .iter()
                .map(|bucket| counts[*bucket as usize].saturating_sub(book.next_position(*bucket)))
                .sum();
            let with_recipient: Vec<_> = book
                .exchanges()
                .values()
                .filter(|exchange| exchange.counterparty(initiator_id) == *recipient_id)
                .collect();
            let to_recipient = || {
                with_recipient
                    .iter()
                    .filter(|exchange| exchange.recipient_id == *recipient_id)
            };
            (
                same_book,
                entries_left,
                !with_recipient.is_empty(),
                to_recipient()
                    .map(|exchange| exchange.recipient_key_id)
                    .collect::<BTreeSet<KeyID>>(),
                to_recipient()
                    .map(|exchange| exchange.block_height)
                    .max()
                    .unwrap_or(0),
                with_recipient
                    .iter()
                    .filter(|exchange| exchange.recipient_id == *initiator_id)
                    .map(|exchange| exchange.block_height)
                    .max()
                    .unwrap_or(0),
            )
        };
        // Another book: the reader's report and the counts above are not about it
        if !same_book {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        if entries_left > 0 {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left });
        }
        if !keeps_any {
            return Ok(None);
        }
        // An exchange written to the writer is judged by the writer's keys as held, which
        // were read before the scan kept it
        if writer_proved_at_height < kept_to_writer_at_height {
            return Err(PlatformWalletError::KeyExchangeProofStale {
                identity: *initiator_id,
                proved_at_height: writer_proved_at_height,
            });
        }
        let recipient_keys = if written_to.is_empty() {
            Vec::new()
        } else {
            let mut proved = exchanges
                .identity_keys(*recipient_id, &written_to)
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            if proved.proved_at_height() < kept_at_height {
                proved = exchanges
                    .identity_keys(*recipient_id, &written_to)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
            }
            if proved.proved_at_height() < kept_at_height {
                return Err(PlatformWalletError::KeyExchangeProofStale {
                    identity: *recipient_id,
                    proved_at_height: proved.proved_at_height(),
                });
            }
            written_to
                .iter()
                .filter_map(|key_id| match proved.key(*key_id) {
                    ProvedKey::Held(key) => Some(key.clone()),
                    ProvedKey::Absent | ProvedKey::NotRead => None,
                })
                .collect()
        };
        let recipient = identity_with_keys(*recipient_id, recipient_keys);
        let established = self
            .find_key_exchange(initiator_id, &recipient, now())
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        if established.is_some() {
            return Ok(established);
        }
        // "None" is the word of the writer's book as it is now, and the recipient's keys were
        // read from the network since the book was read above. Another book's "none" says
        // nothing of the exchange the first one kept
        let still_held = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            info.identity_manager.holds_key_exchange_book(
                &self.core.wallet_id,
                initiator_id,
                &book_read,
            )
        };
        if !still_held {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        Ok(None)
    }

    /// Which book `owner_id`, an identity of this wallet, reads the key exchanges into now, or
    /// `None` when the wallet does not hold the identity. An identity removed and loaded again
    /// has another book; whether the wallet still holds one is the reader's rule
    /// (`IdentityManager::holds_key_exchange_book`).
    async fn key_exchange_book_of(
        &self,
        owner_id: &Identifier,
    ) -> Result<Option<BookIncarnation>, PlatformWalletError> {
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, owner_id)
            .map(|managed| managed.key_exchanges().incarnation().clone()))
    }

    /// The exchange from `initiator`, this wallet's identity at `identity_index` as
    /// [`Self::read_key_exchange_writer`] read it at `initiator_proved_at`, to `recipient_id`,
    /// sealed and ready to be paid for. Nothing is paid, sent or kept here.
    ///
    /// **Proved reads.** The writer was read whole and the recipient's key is read with a
    /// bound, each proved at a block of its own. Each
    /// proof's block time must be within [`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`] of the device
    /// clock, read when the proof is checked, or the send is refused
    /// ([`PlatformWalletError::KeyExchangeProofStale`]): a node that is behind is asked again
    /// later, never written from. Both keys are then judged at the latest of the clock and the
    /// two block times, so a key disabled or expired by any of the three is not used.
    /// A signer may take minutes. Once the entry is sealed the wallet reads the signing key
    /// alone again, checks all three proofs against the clock and judges both keys again.
    /// The recipient's original proof catches expiry but cannot show a later disablement.
    /// Asking for that one key would tell a node which recipient key was chosen. Either key
    /// can still be disabled between its proof and the block that appends the entry.
    ///
    /// **What goes with it.** `seal_under_it` is given the exchange once, sealed, for a document
    /// written under it in the same payment. It must not keep the secret, which is wiped right
    /// after, before the next read. Its error is returned as it is.
    ///
    /// **The keys.** The recipient's is the one `Sdk::fetch_key_exchange_recipient_key` gives.
    /// The writer's is the first of the SDK's `key_exchange_initiator_keys` (lowest id
    /// first) that the seed derives: a key the signer does not hold is passed over for the
    /// next. The SDK judges both again when it prepares the exchange, by the functions a
    /// reader judges them with, and checks the signature against the proved key before it
    /// seals. So an exchange a reader would refuse for its
    /// keys or its signature, as proved now, is not sealed.
    ///
    /// **Refusals**, each before anything is paid:
    ///
    /// | Error | Class |
    /// | --- | --- |
    /// | [`PlatformWalletError::KeyExchangeSigningTurnedOff`] | final: the network turned ECDSA P-384 off, and no reader accepts an exchange appended after that |
    /// | [`PlatformWalletError::KeyExchangeRecipientNotFound`] | final: the recipient is proved absent |
    /// | [`PlatformWalletError::KeyExchangeRecipientKeyMissing`] | final: every key of it was read at one block, and none takes an exchange |
    /// | [`PlatformWalletError::KeyExchangeSigningKeyMissing`] | the writer holds no key that signs exchanges: it adds one first |
    /// | [`PlatformWalletError::KeyExchangeSigningKeyNotHeld`] | the writer holds such keys, and the seed derives none of them |
    /// | [`PlatformWalletError::KeyExchangeRecipientKeysUnsettled`] | cannot tell: the keys read prove nothing of the rest |
    /// | [`PlatformWalletError::KeyExchangeProofStale`] | try again: the node is behind |
    /// | [`PlatformWalletError::KeyExchangeSigningCutOffStale`] | try again: the node that served the ECDSA P-384 switch is behind another read of the send |
    /// | [`PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed`] | try again: the switch could not be proved after signing |
    /// | [`PlatformWalletError::KeyExchangeKeyNoLongerInForce`] | try again: the signing key changed or either key stopped being usable |
    /// | [`PlatformWalletError::IdentityLookupFailed`] | try again: the signing key could not be proved at hand-over |
    /// | another failed read (the SDK's error, wrapped as [`PlatformWalletError::RefusedBeforeDispatch`]) | nothing was sent; `is_retryable()` is false for the wrapper whatever failed, so the caller decides whether to call again |
    /// | [`PlatformWalletError::KeyExchangeNotSealed`] | a wallet fault |
    ///
    /// Only the first two say anything about the recipient, and only at the block their proof
    /// is of, which is recent.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn seal_key_exchange_to_send<C, T, Seal>(
        &self,
        source: &dyn KeyExchangeWriteSource,
        crypto: &C,
        identity_index: u32,
        initiator: &Identity,
        initiator_proved_at: KeyExchangeProvedAt,
        recipient_id: &Identifier,
        now: Clock<'_>,
        seal_under_it: Seal,
    ) -> Result<KeyExchangeToSend<T>, PlatformWalletError>
    where
        C: KeyExchangeWriterCryptoProvider + Sync,
        T: Send,
        Seal: FnOnce(NewKeyExchange<'_>) -> Result<T, PlatformWalletError> + Send,
    {
        let initiator_id = initiator.id();
        // Read first: once ECDSA P-384 is off, nothing else about the send matters.
        let cut_off = read_signing_cut_off(source)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (recipient_key, recipient_proved_at) = match source
            .recipient_key(*recipient_id, now())
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            KeyExchangeRecipientKeyRead::Key { key, proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now)?;
                (key, proved_at)
            }
            KeyExchangeRecipientKeyRead::IdentityNotFound { proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now)?;
                return Err(PlatformWalletError::KeyExchangeRecipientNotFound {
                    recipient: *recipient_id,
                });
            }
            KeyExchangeRecipientKeyRead::NoUsableKey { proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now)?;
                return Err(PlatformWalletError::KeyExchangeRecipientKeyMissing {
                    recipient: *recipient_id,
                });
            }
            KeyExchangeRecipientKeyRead::Unsettled {
                keys_read,
                more_keys,
            } => {
                return Err(PlatformWalletError::KeyExchangeRecipientKeysUnsettled {
                    recipient: *recipient_id,
                    keys_read: keys_read as u64,
                    more_keys,
                });
            }
        };
        let identity_height = initiator_proved_at.height.max(recipient_proved_at.height);
        let cut_off = ensure_signing_cut_off_current(source, cut_off, identity_height)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let at_ms = now()
            .max(initiator_proved_at.time_ms)
            .max(recipient_proved_at.time_ms);
        let recipient_key_id = recipient_key.id();
        let recipient = identity_with_keys(*recipient_id, [recipient_key]);

        let signing_keys = key_exchange_initiator_keys(initiator, at_ms);
        if signing_keys.is_empty() {
            return Err(PlatformWalletError::KeyExchangeSigningKeyMissing {
                identity: initiator_id,
            });
        }
        let row = crypto
            .key_exchange_row(identity_index, &initiator_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        for signing_key in signing_keys {
            let signing_key_id = signing_key.id();
            // Fresh randomness for every exchange prepared, one a key did not sign included
            let mut rng = StdRng::try_from_os_rng().map_err(|error| {
                PlatformWalletError::KeyExchangeNotSealed(format!("the OS RNG failed: {error}"))
            })?;
            let prepared = prepare_key_exchange_in_row_with(
                initiator,
                signing_key_id,
                &recipient,
                recipient_key_id,
                row,
                at_ms,
                &mut rng,
                |kem_ciphertext, shared_secret| {
                    let kem_ciphertext = Box::new(*kem_ciphertext);
                    let shared_secret = Zeroizing::new(*shared_secret);
                    async move {
                        crypto
                            .seal_key_exchange_recovery(
                                identity_index,
                                &kem_ciphertext,
                                &shared_secret,
                            )
                            .await
                    }
                },
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?
            .map_err(not_sealed)?;
            let signature = match crypto
                .sign_key_exchange(
                    identity_index,
                    prepared.initiator_key(),
                    prepared.signing_message(),
                )
                .await
                .map_err(PlatformWalletError::before_dispatch)?
            {
                KeyExchangeSignature::Signature(signature) => signature,
                KeyExchangeSignature::KeyNotHeld => continue,
            };
            let (entry, bucket, exchange_id, sealed_under_it) = {
                let mut sealed = prepared.seal(&signature).map_err(not_sealed)?;
                // The seed alone must be able to recover the secret from the sealed entry.
                let mut recovered = crypto
                    .open_key_exchange_recovery(identity_index, &sealed.entry)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                if recovered.as_deref() != Some(&*sealed.shared_secret) {
                    return Err(PlatformWalletError::KeyExchangeNotSealed(
                        "the signer does not open the recovery block it sealed".to_string(),
                    ));
                }
                let sealed_under_it = seal_under_it(NewKeyExchange {
                    exchange_id: sealed.exchange_id,
                    bucket: sealed.bucket,
                    shared_secret: &sealed.shared_secret,
                })?;
                // Wipe these two inline arrays in place before the network read. A call
                // to `drop(x)` can wipe a moved copy and leave the original in the future.
                recovered.zeroize();
                sealed.shared_secret.zeroize();
                (
                    sealed.entry,
                    sealed.bucket,
                    sealed.exchange_id,
                    sealed_under_it,
                )
            };

            // Another device may have disabled the key while the signer was waiting.
            // Prove the key that actually signed, even if the signer passed over earlier keys.
            let (key, proved_at) = source.signing_key(initiator_id, signing_key_id).await?;
            // Refuse a stale answer before asking the switch to cover its block.
            refuse_stale_proof(initiator_id, proved_at, now)?;
            let check_height = |cut_off: KeyExchangeSigningCutOff| {
                let needed = identity_height
                    .max(source.latest_proved_height())
                    .max(cut_off.proved_at_height());
                if proved_at.height < needed {
                    return Err(PlatformWalletError::KeyExchangeProofStale {
                        identity: initiator_id,
                        proved_at_height: proved_at.height,
                    });
                }
                Ok(())
            };
            check_height(cut_off)?;
            let cut_off = ensure_signing_cut_off_current(source, cut_off, proved_at.height)
                .await
                .map_err(|error| match error {
                    PlatformWalletError::Sdk(source) => {
                        PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed { source }
                    }
                    other => other.before_dispatch(),
                })?;
            // The switch refresh itself can prove a later block than the signing key.
            check_height(cut_off)?;
            // No more awaits before hand-over. Even the earlier proofs must still be recent.
            refuse_stale_proof(initiator_id, initiator_proved_at, now)?;
            refuse_stale_proof(*recipient_id, recipient_proved_at, now)?;
            refuse_stale_proof(initiator_id, proved_at, now)?;
            let at_handoff = now()
                .max(initiator_proved_at.time_ms)
                .max(recipient_proved_at.time_ms)
                .max(proved_at.time_ms);
            let writer = identity_with_keys(initiator_id, key);
            if !key_exchange_initiator_key(&writer, signing_key_id, at_handoff)
                .is_ok_and(|key| key.data() == signing_key.data())
            {
                return Err(PlatformWalletError::KeyExchangeKeyNoLongerInForce {
                    identity: initiator_id,
                    key_id: signing_key_id,
                });
            }
            if key_exchange_recipient_key(&recipient, recipient_key_id, at_handoff).is_err() {
                return Err(PlatformWalletError::KeyExchangeKeyNoLongerInForce {
                    identity: *recipient_id,
                    key_id: recipient_key_id,
                });
            }
            return Ok(KeyExchangeToSend {
                sent: KeyExchangeSent {
                    exchange_id,
                    bucket,
                    initiator_key_id: signing_key_id,
                    recipient_key_id,
                },
                entry,
                sealed_under_it,
            });
        }
        Err(PlatformWalletError::KeyExchangeSigningKeyNotHeld {
            identity: initiator_id,
        })
    }

    /// What the wallet knows of `sent`, an exchange `initiator_id` wrote and paid for: reads
    /// the buckets again ([`Self::sync_key_exchanges`]) and looks the exchange up in the
    /// writer's book. The reader put it there only once it read the entry from its bucket,
    /// proved, and checked it against both identities proved at or after its block, so finding
    /// it is the proof that it was appended.
    ///
    /// Never an error: the notes are spent, and a failed read must not read as a send that
    /// failed. The book is looked in whatever the sync gave: the reader keeps each page before
    /// it reads the next, so a sync that failed on a later page may already have kept the
    /// exchange. An exchange the book does not hold gives
    /// [`KeyExchangeSendOutcome::NotYetProved`].
    pub(crate) async fn key_exchange_send_outcome<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
        initiator_id: &Identifier,
        sent: KeyExchangeSent,
    ) -> KeyExchangeSendOutcome
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        if let Err(error) = self.sync_key_exchanges_from(source, crypto).await {
            tracing::warn!(
                bucket = sent.bucket,
                %error,
                "the key exchange buckets were not read back to their end after a key exchange \
                 was paid for; a later sync reads what is left"
            );
        }
        let kept = {
            self.core.ledger().read().await.is_ok_and(|info| {
                info.identity_manager
                    .managed_identity(initiator_id)
                    .is_some_and(|managed| {
                        managed
                            .key_exchanges()
                            .exchange(initiator_id, &sent.exchange_id)
                            .is_some()
                    })
            })
        };
        if kept {
            KeyExchangeSendOutcome::Proved(sent)
        } else {
            KeyExchangeSendOutcome::NotYetProved(sent)
        }
    }
}

/// The wallet's error for an exchange the SDK did not prepare or seal. The keys were chosen by
/// the SDK's own rule from proved reads, so a refusal here is the wallet's or its signer's
/// fault, never a verdict on the recipient.
#[cfg(feature = "shielded")]
fn not_sealed(refusal: KeyExchangeError) -> PlatformWalletError {
    match refusal {
        KeyExchangeError::SameIdentity => PlatformWalletError::KeyExchangeSameIdentity,
        refusal @ (KeyExchangeError::UnusableKey { .. }
        | KeyExchangeError::Envelope(_)
        | KeyExchangeError::Encapsulation(_)
        | KeyExchangeError::Signature(_)
        | KeyExchangeError::NotForRecipient
        | KeyExchangeError::WrongBucket { .. }
        | KeyExchangeError::OtherParties { .. }
        | KeyExchangeError::OtherRecipientKey { .. }
        | KeyExchangeError::IdentityNotFound(_)
        | KeyExchangeError::KeyNotRead { .. }
        | KeyExchangeError::InvalidRow(_)
        | KeyExchangeError::SignedAfterCutOff { .. }) => {
            PlatformWalletError::KeyExchangeNotSealed(refusal.to_string())
        }
    }
}
