//! Writing a private key exchange (protocol version 16) from one of the wallet's identities:
//! everything up to the sealed entry, and what the wallet knows of it once it is paid for.
//!
//! `dash_sdk::platform::key_exchange` owns the format and the rules: which keys an exchange
//! uses, where it is written, how it is prepared, signed and sealed. The wallet's part is the
//! order of a send and what stops one before anything is paid
//! (`PlatformWallet::send_key_exchange` pays for the entry and runs these in order):
//!
//! 1. **No second exchange for a pair.** An exchange whose payment is saved and unconfirmed
//!    may still be appended ([`IdentityWallet::refuse_pending_key_exchange`]). The wallet then
//!    reads its buckets ([`IdentityWallet::sync_key_exchanges`]), its own row among them, and
//!    refuses when it already keeps an exchange with the other identity that a new document
//!    can still be keyed by ([`IdentityWallet::find_key_exchange`], the read side's rule).
//! 2. **Proved keys.** The writer's identity is read whole, proved, and its signing key chosen
//!    by the SDK's rule. The recipient's key is read with a bound, keys only
//!    (`Sdk::fetch_key_exchange_recipient_key`): the wallet never reads another identity whole.
//!    Both proofs must be recent ([`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`]).
//! 3. **Sealing.** The SDK prepares the exchange in the row the signer gives, with the recovery
//!    block the signer seals; the signer signs it; the SDK checks both halves of the signature
//!    and seals the entry. The signer then opens the entry's recovery block again: an entry
//!    that does not give its secret back is never paid for.
//!
//! The sender recovery secret and the private keys stay in the signer
//! ([`KeyExchangeWriterCryptoProvider`]). The exchange's secret is in the wallet only while the
//! entry is sealed, and is wiped when that ends: the wallet keeps nothing of an exchange it
//! wrote. The exchange enters the exchange book the way every exchange does, read back from its
//! bucket and checked against both identities as the network proves them at its block
//! ([`IdentityWallet::key_exchange_send_outcome`]). That read is also what proves it appended:
//! the payment's own result proves only that its notes were spent.

use std::collections::BTreeSet;

use dash_sdk::platform::key_exchange::{
    key_exchange_initiator_keys, open_key_exchange_with_secret, prepare_key_exchange_in_row_with,
    KeyExchangeEntry, KeyExchangeError, KeyExchangeProvedAt, KeyExchangeRecipientKeyRead,
    ProvedKey,
};
use dash_sdk::platform::Fetch;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::SeedableRng;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::{Identifier, TimestampMillis};
use platform_encryption::{
    KEY_EXCHANGE_KEM_CIPHERTEXT_LEN, KEY_EXCHANGE_RECOVERY_LEN, KEY_EXCHANGE_SHARED_SECRET_LEN,
};
use zeroize::Zeroizing;

use super::key_exchanges::{KeyExchangeCryptoProvider, KeyExchangeSent, KeyExchangeSource};
use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;

/// How old, by the device clock, the block of a proved read may be for the wallet to write an
/// exchange from it: ten minutes. Platform makes a block at least every three minutes, so an
/// older proof comes from a node that is behind, or the device clock is wrong. A key disabled
/// since that block would make an exchange both readers refuse, paid for all the same.
///
/// The bound narrows that window and cannot close it: a key disabled between the read and the
/// block that appends the entry still refuses it. The wallet then never reads the exchange as
/// proved ([`KeyExchangeSendOutcome::NotYetProved`]), and nothing is written under it.
pub const KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS: u64 = 10 * 60 * 1000;

/// What the signer gives for an exchange's signature
/// ([`KeyExchangeWriterCryptoProvider::sign_key_exchange`]).
pub enum KeyExchangeSignature {
    /// The key's signature over the message: both halves, 3,405 bytes.
    Signature(Vec<u8>),
    /// The seed does not derive the key the identity registered there: an identity whose key
    /// came from another source. Nothing was signed.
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
/// recovery secret at the SDK's one path for it and the `ML_DSA_65_ECDSA_P384` key in the
/// hardened tree, at the key's id.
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
    /// `key`, the identity's `ML_DSA_65_ECDSA_P384` key, once the private key the seed derives
    /// at that key id is checked to be `key`'s.
    async fn sign_key_exchange(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        message: &[u8; 32],
    ) -> Result<KeyExchangeSignature, PlatformWalletError>;
}

/// What `PlatformWallet::send_key_exchange` gives once the exchange is paid for. A caller
/// must tell the two apart: nothing is written under an exchange before it is proved appended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyExchangeSendOutcome {
    /// The entry was read back from its bucket, proved, and checked against both identities as
    /// the network proves them at its block: the wallet keeps the exchange
    /// ([`IdentityWallet::find_key_exchange`]), and documents can be keyed by it.
    Proved(KeyExchangeSent),
    /// The payment is confirmed, and the wallet has not read the entry back yet: the node had
    /// not reached its block, or proved an identity before it. Write nothing under the exchange
    /// and do not send it again. A later [`IdentityWallet::sync_key_exchanges`] reads it, and
    /// [`IdentityWallet::find_key_exchange`] then gives it.
    ///
    /// It stays this way for good only when the readers refuse the entry: a key it names was
    /// disabled or expired before the block that appended it. A send to the same identity is
    /// then no longer refused, and writes a new exchange to the keys in force.
    NotYetProved(KeyExchangeSent),
}

impl KeyExchangeSendOutcome {
    /// The exchange that was paid for.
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

/// Where a send reads the two identities from: the network, through the SDK, or a test's
/// canned answers.
#[async_trait::async_trait]
pub(crate) trait KeyExchangeWriteSource: Send + Sync {
    /// The writer's own identity `id` whole, as the network proves it, `None` when it is proved
    /// absent, with the block the proof is of. The writer controls its keys, so it is read
    /// whole.
    async fn initiator(
        &self,
        id: Identifier,
    ) -> Result<(Option<Identity>, KeyExchangeProvedAt), PlatformWalletError>;

    /// The key of the identity `id` to write an exchange to at `at_ms`, read with a bound and
    /// keys only (`Sdk::fetch_key_exchange_recipient_key`).
    async fn recipient_key(
        &self,
        id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError>;
}

#[async_trait::async_trait]
impl KeyExchangeWriteSource for dash_sdk::Sdk {
    async fn initiator(
        &self,
        id: Identifier,
    ) -> Result<(Option<Identity>, KeyExchangeProvedAt), PlatformWalletError> {
        let (identity, metadata) = Identity::fetch_with_metadata(self, id, None).await?;
        Ok((
            identity,
            KeyExchangeProvedAt {
                height: metadata.height,
                time_ms: metadata.time_ms,
            },
        ))
    }

    async fn recipient_key(
        &self,
        id: Identifier,
        at_ms: TimestampMillis,
    ) -> Result<KeyExchangeRecipientKeyRead, PlatformWalletError> {
        Ok(self.fetch_key_exchange_recipient_key(id, at_ms).await?)
    }
}

/// A sealed exchange, ready to be paid for: the entry to append, and what it names. Its secret
/// was wiped when the seal ended.
pub(crate) struct KeyExchangeToSend {
    /// The entry, 5,120 bytes, to append to [`KeyExchangeSent::bucket`].
    pub(crate) entry: Vec<u8>,
    /// What the entry names.
    pub(crate) sent: KeyExchangeSent,
}

/// Refuses a read proved at a block too old to write an exchange from
/// ([`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`]), whatever it proves: a stale proof that an identity
/// is absent or holds no key is no more a verdict than a stale key.
fn refuse_stale_proof(
    identity: Identifier,
    proved_at: KeyExchangeProvedAt,
    now_ms: TimestampMillis,
) -> Result<(), PlatformWalletError> {
    let age_ms = now_ms.saturating_sub(proved_at.time_ms);
    if age_ms > KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS {
        return Err(PlatformWalletError::KeyExchangeProofStale {
            identity,
            proved_at_height: proved_at.height,
            age_ms,
        });
    }
    Ok(())
}

/// The identity `id` holding only `keys`: what the SDK's rules, which judge a key of an
/// identity, are given for an identity read keys only. Its balance and revision are not read
/// and not used.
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
        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm)
            .map_err(PlatformWalletError::before_dispatch)?
            .identity_manager
            .managed_identity(initiator_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*initiator_id))?
            .identity_index
            .ok_or(PlatformWalletError::IdentityIndexNotSet(*initiator_id))
    }

    /// Refuses a send from `initiator_id` to `recipient_id` while an exchange between the two
    /// is paid for and unconfirmed ([`PlatformWalletError::KeyExchangePending`]): `saved` are
    /// the `keyExchange` entries of the wallet's saved, unconfirmed spends, each with the
    /// bucket its transition names. An entry is the writer's when its recovery block opens
    /// with the writer's sender recovery secret, in `crypto`, and it then says who it is to.
    /// An entry another identity wrote does not open, and is passed over.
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
        for (bucket, entry) in saved {
            let Some(secret) = crypto
                .open_key_exchange_recovery(identity_index, entry)
                .await
                .map_err(PlatformWalletError::before_dispatch)?
            else {
                continue;
            };
            // Only the parties it names are read: where and when it is appended is not known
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
            if opened.initiator_id() == *initiator_id && opened.recipient_id() == *recipient_id {
                return Err(PlatformWalletError::KeyExchangePending {
                    recipient: *recipient_id,
                });
            }
        }
        Ok(())
    }

    /// Reads the wallet's key exchange buckets ([`Self::sync_key_exchanges`]), the writer's own
    /// row among them, and refuses a send from `initiator_id` to `recipient_id` when the
    /// wallet already keeps an exchange between the two that a new document can still be keyed
    /// by at `now_ms` ([`PlatformWalletError::KeyExchangeAlreadyEstablished`]): exactly
    /// [`Self::find_key_exchange`]'s rule, whichever of the two wrote it. An exchange whose
    /// recipient no longer holds the key it was written to as one an exchange can be written
    /// to, disabled or rotated out, does not stand in the way of a new one.
    ///
    /// This is how a wallet that lost the record of a send (restored from its seed, or
    /// cleared) finds out the send landed: the entry is in its row. A scan that left entries
    /// for a later sync cannot rule that out, and refuses
    /// ([`PlatformWalletError::KeyExchangeScanBehind`]).
    ///
    /// The recipient is read for the keys the kept exchanges were written to only, proved, and
    /// only when the wallet keeps an exchange with it. A key proved absent is a key no exchange
    /// can be written to. A failed read is the error, marked as made before anything was
    /// dispatched. The writer's own keys are judged as the wallet holds them, as the read side
    /// judges them.
    pub(crate) async fn refuse_established_key_exchange<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        now_ms: TimestampMillis,
    ) -> Result<(), PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let report = self
            .sync_key_exchanges_from(source, crypto)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        if report.deferred_entries > 0 {
            return Err(PlatformWalletError::KeyExchangeScanBehind {
                deferred_entries: report.deferred_entries,
            });
        }
        // The keys of the recipient the kept exchanges with it were written to
        let (keeps_any, written_to): (bool, BTreeSet<KeyID>) = {
            let wm = self.wallet_manager.read().await;
            let with_recipient: Vec<_> = self
                .current_wallet_info(&wm)
                .map_err(PlatformWalletError::before_dispatch)?
                .identity_manager
                .managed_identity(initiator_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*initiator_id))?
                .key_exchanges()
                .exchanges()
                .values()
                .filter(|exchange| exchange.counterparty(initiator_id) == *recipient_id)
                .collect();
            (
                !with_recipient.is_empty(),
                with_recipient
                    .iter()
                    .filter(|exchange| exchange.recipient_id == *recipient_id)
                    .map(|exchange| exchange.recipient_key_id)
                    .collect(),
            )
        };
        if !keeps_any {
            return Ok(());
        }
        let recipient_keys = if written_to.is_empty() {
            Vec::new()
        } else {
            let proved = source
                .identity_keys(*recipient_id, &written_to)
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            written_to
                .iter()
                .filter_map(|key_id| match proved.key(*key_id) {
                    ProvedKey::Held(key) => Some(key.clone()),
                    ProvedKey::Absent | ProvedKey::NotRead => None,
                })
                .collect()
        };
        let recipient = identity_with_keys(*recipient_id, recipient_keys);
        match self
            .find_key_exchange(initiator_id, &recipient, now_ms)
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            Some(_) => Err(PlatformWalletError::KeyExchangeAlreadyEstablished {
                counterparty: *recipient_id,
            }),
            None => Ok(()),
        }
    }

    /// The exchange from `initiator_id`, this wallet's identity at `identity_index`, to
    /// `recipient_id`, sealed and ready to be paid for. Nothing is paid, sent or kept here.
    ///
    /// **The two reads, and what the wallet requires of them.** The writer is read whole and
    /// the recipient's key with a bound, each proved at a block of its own. Each proof's block
    /// time must be within [`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`] of `now_ms`, the device
    /// clock, or the send is refused ([`PlatformWalletError::KeyExchangeProofStale`]): a node
    /// that is behind is asked again later, never written from. Both keys are then judged at
    /// the latest of `now_ms` and the two block times, so a key disabled or expired by any of
    /// the three is not used. The entry is appended at a later block still, which nothing here
    /// can know: see [`KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS`] for what that leaves.
    ///
    /// **The keys.** The recipient's is the one `Sdk::fetch_key_exchange_recipient_key` gives.
    /// The writer's is the first of the SDK's `key_exchange_initiator_keys` (HIGH before
    /// CRITICAL, lowest id first) that the seed derives: a key registered from another source
    /// is passed over for the next. The SDK judges both again when it prepares the exchange,
    /// by the functions a reader judges them with, and checks both halves of the signature
    /// against the proved key before it seals. So an exchange a reader would refuse for its
    /// keys or its signature, as proved now, is not sealed.
    ///
    /// **Refusals**, each before anything is paid:
    ///
    /// | Error | Class |
    /// | --- | --- |
    /// | [`PlatformWalletError::KeyExchangeRecipientNotFound`] | final: the recipient is proved absent |
    /// | [`PlatformWalletError::KeyExchangeRecipientKeyMissing`] | final: every key of it was read at one block, and none takes an exchange |
    /// | [`PlatformWalletError::KeyExchangeSigningKeyMissing`] | the writer adds its key first |
    /// | [`PlatformWalletError::KeyExchangeRecipientKeysUnsettled`] | cannot tell: the keys read prove nothing of the rest |
    /// | [`PlatformWalletError::KeyExchangeProofStale`] | try again: the node is behind |
    /// | a failed read (the SDK's error, marked as made before dispatch) | try again |
    /// | [`PlatformWalletError::KeyExchangeNotSealed`] | a wallet fault |
    ///
    /// Only the first two say anything about the recipient, and only at the block their proof
    /// is of, which is recent.
    pub(crate) async fn seal_key_exchange_to_send<C>(
        &self,
        source: &dyn KeyExchangeWriteSource,
        crypto: &C,
        identity_index: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        now_ms: TimestampMillis,
    ) -> Result<KeyExchangeToSend, PlatformWalletError>
    where
        C: KeyExchangeWriterCryptoProvider + Sync,
    {
        let (initiator, initiator_proved_at) = source
            .initiator(*initiator_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        refuse_stale_proof(*initiator_id, initiator_proved_at, now_ms)?;
        // An identity the network does not hold signs nothing
        let initiator = initiator.ok_or(PlatformWalletError::KeyExchangeSigningKeyMissing {
            identity: *initiator_id,
        })?;

        let (recipient_key, recipient_proved_at) = match source
            .recipient_key(*recipient_id, now_ms)
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            KeyExchangeRecipientKeyRead::Key { key, proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now_ms)?;
                (key, proved_at)
            }
            KeyExchangeRecipientKeyRead::IdentityNotFound { proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now_ms)?;
                return Err(PlatformWalletError::KeyExchangeRecipientNotFound {
                    recipient: *recipient_id,
                });
            }
            KeyExchangeRecipientKeyRead::NoUsableKey { proved_at } => {
                refuse_stale_proof(*recipient_id, proved_at, now_ms)?;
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
        let at_ms = now_ms
            .max(initiator_proved_at.time_ms)
            .max(recipient_proved_at.time_ms);
        let recipient_key_id = recipient_key.id();
        let recipient = identity_with_keys(*recipient_id, [recipient_key]);

        let signing_key_ids: Vec<KeyID> = key_exchange_initiator_keys(&initiator, at_ms)
            .into_iter()
            .map(|key| key.id())
            .collect();
        let row = crypto
            .key_exchange_row(identity_index, initiator_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        for signing_key_id in signing_key_ids {
            // Fresh randomness for every exchange prepared, one a key did not sign included
            let mut rng = StdRng::try_from_os_rng().map_err(|error| {
                PlatformWalletError::KeyExchangeNotSealed(format!("the OS RNG failed: {error}"))
            })?;
            let prepared = prepare_key_exchange_in_row_with(
                &initiator,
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
            let sealed = prepared.seal(&signature).map_err(not_sealed)?;
            // The signer must open what it sealed: an entry whose recovery block does not give
            // its secret back is one the seed alone would never read again
            let recovered = crypto
                .open_key_exchange_recovery(identity_index, &sealed.entry)
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            if recovered.as_deref() != Some(&*sealed.shared_secret) {
                return Err(PlatformWalletError::KeyExchangeNotSealed(
                    "the signer does not open the recovery block it sealed".to_string(),
                ));
            }
            return Ok(KeyExchangeToSend {
                sent: KeyExchangeSent {
                    exchange_id: sealed.exchange_id,
                    bucket: sealed.bucket,
                    initiator_key_id: signing_key_id,
                    recipient_key_id,
                },
                entry: sealed.entry,
            });
        }
        Err(PlatformWalletError::KeyExchangeSigningKeyMissing {
            identity: *initiator_id,
        })
    }

    /// What the wallet knows of `sent`, an exchange `initiator_id` wrote and paid for: reads
    /// the buckets again ([`Self::sync_key_exchanges`]) and looks the exchange up in the
    /// writer's book. The reader put it there only once it read the entry from its bucket,
    /// proved, and checked it against both identities proved at or after its block, so finding
    /// it is the proof that it was appended.
    ///
    /// Never an error: the exchange is paid for, and a failed read must not read as a send
    /// that failed. A sync that fails, or does not reach the entry, gives
    /// [`KeyExchangeSendOutcome::NotYetProved`].
    pub(crate) async fn key_exchange_send_outcome<C>(
        &self,
        source: &dyn KeyExchangeSource,
        crypto: &C,
        initiator_id: &Identifier,
        sent: KeyExchangeSent,
    ) -> KeyExchangeSendOutcome
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        if let Err(error) = self.sync_key_exchanges_from(source, crypto).await {
            tracing::warn!(
                bucket = sent.bucket,
                %error,
                "a key exchange was paid for and its bucket could not be read back; a later \
                 sync reads it"
            );
            return KeyExchangeSendOutcome::NotYetProved(sent);
        }
        let kept = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm).ok().is_some_and(|info| {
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
        | KeyExchangeError::InvalidRow(_)) => {
            PlatformWalletError::KeyExchangeNotSealed(refusal.to_string())
        }
    }
}
