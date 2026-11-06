//! Established contacts + DIP-14/15 contact key derivation + external account registration.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{AccountRegistrationEntry, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::payment::DashpayAddressMatch;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use platform_encryption::account_reference_version;

pub(super) fn receiving_scan_checkpoint(
    info: &PlatformWalletInfo,
    owner: &Identifier,
    contact: &Identifier,
) -> u32 {
    let birth_checkpoint = info.core_wallet.birth_height().saturating_sub(1);
    let Some(managed) = info.identity_manager.managed_identity(owner) else {
        return birth_checkpoint;
    };
    let dashpay = managed.dashpay();
    let tracked = dashpay.outgoing_request(contact);
    let checkpoint = match (dashpay.earliest_sent_core_height(contact), tracked) {
        (Some(earliest), tracked) => tracked.map_or(earliest, |request| {
            earliest.min(request.core_height_created_at)
        }),
        (None, Some(request)) if account_reference_version(request.account_reference) == 0 => {
            request.core_height_created_at
        }
        (None, _) => return birth_checkpoint,
    };
    checkpoint.max(birth_checkpoint)
}

fn dashpay_account_registration_changeset(
    account_type: AccountType,
    account_xpub: key_wallet::bip32::ExtendedPubKey,
    managed: &key_wallet::managed_account::ManagedCoreFundsAccount,
) -> PlatformWalletChangeSet {
    let account_pool_resets = match account_type {
        AccountType::DashpayExternalAccount { .. } => vec![account_type],
        _ => Vec::new(),
    };
    PlatformWalletChangeSet {
        account_registrations: vec![AccountRegistrationEntry {
            account_type,
            account_xpub,
        }],
        account_address_pools: crate::changeset::account_address_pool_entries(
            account_type,
            managed.managed_account_type().address_pools(),
        ),
        account_pool_resets,
        ..Default::default()
    }
}

/// Why a [`register_external_contact_account`] attempt failed, classified
/// for the payment-channel policy.
///
/// The distinction is load-bearing:
/// - **Permanent** marks the contact's payment channel broken (no unbounded
///   retry on a poisoned channel).
/// - **Transient** leaves the channel intact so the next sync sweep retries.
///
/// (This method does not derive the ECDH scalar — the caller passes a signer-derived `shared_key` —
/// so a "key material unavailable" classification cannot arise here; that DEFER decision lives at
/// the drain's provider call.)
///
/// [`register_external_contact_account`]: IdentityWallet::register_external_contact_account
#[derive(Debug)]
pub enum RegisterExternalError {
    /// The request itself is unusable and re-deriving won't help — a malformed encrypted xpub, a
    /// missing/non-secp recipient key. Mark the channel broken.
    Permanent(PlatformWalletError),
    /// A local persistence / in-memory-insert hiccup — the account simply wasn't built this pass.
    /// Leave the channel intact; the next sweep retries.
    Transient(PlatformWalletError),
}

/// Outcome of a successful [`register_external_contact_account`] call.
///
/// [`register_external_contact_account`]: IdentityWallet::register_external_contact_account
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAccountRegistration {
    /// The account was decrypted and (re)built from the supplied encrypted
    /// xpub by this call.
    Built,
    /// An account row already existed for the `(index, user, friend)` key;
    /// nothing was decrypted or replaced.
    AlreadyExisted,
    /// The contact's live incoming request no longer carries the supplied
    /// encrypted xpub — a rotation landed after the caller read it. Nothing
    /// was persisted or inserted; the sweep rebuilds from the live request.
    Superseded,
}

impl RegisterExternalError {
    /// Whether this failure should permanently break the payment channel.
    pub fn is_permanent(&self) -> bool {
        matches!(self, RegisterExternalError::Permanent(_))
    }

    /// Unwrap to the underlying error (all arms carry one) for callers
    /// that don't act on the classification.
    pub fn into_inner(self) -> PlatformWalletError {
        match self {
            RegisterExternalError::Permanent(e) | RegisterExternalError::Transient(e) => e,
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    // TODO: We don't want to clone all contacts on get - it's terrible.
    // / Get all established contacts across every identity managed by this wallet.
    // /
    // / Returns a flat list; each element includes the contact's identity ID.
    /// Get all established contacts across every identity managed by this wallet.
    ///
    /// Returns a flat list; each element includes the contact's identity ID.
    pub async fn established_contacts(&self) -> Vec<EstablishedContact> {
        let wm = self.wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return Vec::new();
        };
        let mut out: Vec<EstablishedContact> = info
            .identity_manager
            .out_of_wallet_identities
            .values()
            .flat_map(|managed| managed.dashpay().established_contacts().values().cloned())
            .collect();
        for inner in info.identity_manager.wallet_identities.values() {
            for managed in inner.values() {
                out.extend(managed.dashpay().established_contacts().values().cloned());
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Contact xpub and payment address derivation (DIP-14 / DIP-15)
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Register a DashPay contact account in the wallet's `ManagedWalletInfo`.
    pub async fn register_contact_account(
        &self,
        our_identity_id: &Identifier,
        contact_identity_id: &Identifier,
        account_index: u32,
        account_xpub: key_wallet::bip32::ExtendedPubKey,
    ) -> Result<(), PlatformWalletError> {
        let account_index = ChildIndex::new(account_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("Invalid DashPay account index: {e}"))
        })?;
        let account_type = AccountType::DashpayReceivingFunds {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_identity_id.to_buffer(),
        };

        // Derive the account xpub and add to both Wallet and ManagedWalletInfo
        let mut wm = self.wallet_manager.write().await;

        {
            use key_wallet::account::account_collection::DashpayAccountKey;
            let info = self.current_wallet_info_mut(&mut wm)?;
            let key = DashpayAccountKey {
                index: account_index,
                user_identity_id: our_identity_id.to_buffer(),
                friend_identity_id: contact_identity_id.to_buffer(),
            };
            if info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key)
            {
                return Ok(());
            }
        }

        let wallet = wm
            .get_wallet(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

        let account = key_wallet::Account {
            parent_wallet_id: Some(wallet.wallet_id),
            account_type,
            network: self.sdk.network,
            account_xpub,
            is_watch_only: false,
        };

        let managed = key_wallet::managed_account::ManagedCoreFundsAccount::from_account(&account)
            .map_err(|source| PlatformWalletError::DashpayAccountBuild {
                account_type,
                source,
            })?;

        self.persister
            .store(dashpay_account_registration_changeset(
                account_type,
                account_xpub,
                &managed,
            ))
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to persist contact account registration: {e}"
                ))
            })?;

        let (wallet, info) = self.current_wallet_and_info_mut(&mut wm)?;

        wallet
            .add_account(account_type, Some(account_xpub))
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to add contact account to wallet: {e}"
                ))
            })?;
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to register contact account: {e}"
                ))
            })?;
        // A filter batch in flight right now was scanned without this
        // account's scripts: bump the account generation so the pipeline does
        // not certify it, and the range is rescanned with the account watched.
        info.rewind_barrier.note_account_registered();

        tracing::info!(
            our_identity = %our_identity_id,
            contact = %contact_identity_id,
            "Registered DashpayReceivingFunds account for receiving payments from contact"
        );

        Ok(())
    }

    /// Match an on-chain address against this wallet's registered
    /// DashPay contact receival accounts.
    pub async fn match_incoming_dashpay_address(
        &self,
        address: &dashcore::Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Blocking variant of [`match_incoming_dashpay_address`] for sync callers (SPV
    /// transaction-processing frame loop). Uses `tokio::sync::RwLock::blocking_read` — must NOT be
    /// called from within a tokio async context.
    pub fn match_incoming_dashpay_address_blocking(
        &self,
        address: &dashcore::Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Non-blocking variant of [`match_incoming_dashpay_address`]. Returns `Err(())` if the
    /// wallet-manager lock is currently contended (e.g. SPV is processing a block). Returns
    /// `Ok(None)` if the address does not belong to any DashPay receiving account. Safe to call
    /// from any thread, including tokio runtime threads, where the blocking variant would panic.
    #[allow(clippy::result_unit_err)]
    pub fn try_match_incoming_dashpay_address(
        &self,
        address: &dashcore::Address,
    ) -> Result<Option<DashpayAddressMatch>, ()> {
        let wm = self.wallet_manager.try_read().map_err(|_| ())?;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return Ok(None);
        };
        Ok(Self::match_in_collection(info, address))
    }

    pub(super) fn match_in_collection(
        info: &PlatformWalletInfo,
        address: &dashcore::Address,
    ) -> Option<DashpayAddressMatch> {
        use key_wallet::managed_account::managed_account_type::ManagedAccountType;

        for (key, account) in &info.core_wallet.accounts.dashpay_receival_accounts {
            let ManagedAccountType::DashpayReceivingFunds {
                user_identity_id,
                friend_identity_id,
                ..
            } = account.managed_account_type()
            else {
                // Routing invariant: dashpay_receival_accounts must
                // only contain DashpayReceivingFunds. If this ever
                // trips, it's a key-wallet bug.
                debug_assert!(
                    false,
                    "non-DashpayReceivingFunds in dashpay_receival_accounts"
                );
                continue;
            };
            let Some(info) = account.get_address_info(address) else {
                continue;
            };
            debug_assert_eq!(&key.user_identity_id, user_identity_id);
            debug_assert_eq!(&key.friend_identity_id, friend_identity_id);
            return Some(DashpayAddressMatch {
                user_identity_id: Identifier::from(*user_identity_id),
                friend_identity_id: Identifier::from(*friend_identity_id),
                address_index: info.index,
            });
        }
        None
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Decrypt a contact's `encryptedPublicKey` with `shared_key` and rebuild
    /// the contact's xpub from it. Any failure means `shared_key` did not
    /// produce a usable xpub; [`Self::register_external_contact_account`]
    /// uses that to decide whether to retry with the dashj-legacy key.
    fn open_contact_xpub(
        &self,
        shared_key: &[u8; 32],
        contact_encrypted_xpub: &[u8],
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        // This failing is the most diagnostic event on the whole path, so the
        // message names what it points at — as a likelihood, not a verdict.
        // AES-CBC is unauthenticated here and PKCS7 is the only check on the
        // plaintext, so a padding rejection is consistent with a mismatched
        // ECDH secret AND with a corrupted or malformed ciphertext; a wrong key
        // also clears padding roughly 1 in 256 times and lands below instead.
        // Neither outcome proves which, and stating otherwise would misdirect
        // exactly the legacy-interop investigation these messages exist to
        // serve. The ciphertext length is included because a non-96-byte blob
        // points at a malformed document, which the contract's
        // minItems/maxItems: 96 should already have prevented.
        let decrypted_xpub_bytes =
            platform_encryption::decrypt_extended_public_key(shared_key, contact_encrypted_xpub)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to decrypt contact xpub ({e}); ciphertext {} bytes. PKCS7 rejected \
                         the plaintext — most likely the ECDH shared secret did not match the \
                         sender's, though a corrupted ciphertext produces the same symptom (the \
                         dashj-legacy key, when it differs, was tried as well)",
                        contact_encrypted_xpub.len()
                    ))
                })?;

        // DIP-15 + both reference clients (iOS dash-shared-core, Android dashj)
        // use the 69-byte COMPACT form (fingerprint ‖ chaincode ‖ pubkey) —
        // the version/depth/child-number metadata is omitted on the wire and
        // reconstructed here from the known friendship-path context. Only
        // chain_code + public_key feed non-hardened ckd_pub, so reconstruction
        // yields identical payment addresses (pinned by
        // `reconstructed_xpub_derives_identical_addresses` in crypto::dip14).
        //
        // Backward-compat: a locally-stored legacy plaintext could be the old
        // 78/107-byte BIP32/DIP-14 serialization. Nothing nonconforming has
        // reached chain, but we keep one cheap fallback branch as insurance.
        match platform_encryption::parse_compact_xpub(&decrypted_xpub_bytes) {
            Ok(compact) => crate::wallet::identity::crypto::dip14::reconstruct_contact_xpub(
                compact,
                self.sdk.network,
            ),
            Err(_) => {
                key_wallet::bip32::ExtendedPubKey::decode(&decrypted_xpub_bytes).map_err(|e| {
                    // PKCS7 unpadded cleanly but the plaintext is not a shape we
                    // know. That is consistent with a correct secret over an
                    // unexpected LAYOUT, and also with a wrong key whose garbage
                    // happened to carry valid padding (~1 in 256) — the length
                    // is the best discriminator available, so it leads the
                    // message, but it is not proof either way. The bytes
                    // themselves are never logged: they are the contact's
                    // payment xpub, and this text reaches an exported log.
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Decrypted contact xpub is {} bytes — neither a 69-byte DIP-15 compact \
                         form nor a 78/107-byte BIP32/DIP-14 serialization ({e}). PKCS7 accepted \
                         the plaintext, which suggests the shared secret matched and the layout \
                         differs, but unauthenticated CBC also lets a wrong key land here",
                        decrypted_xpub_bytes.len()
                    ))
                })
            }
        }
    }

    /// Register the contact's watch-only sending account. Provide the fetched identity used to
    /// validate the key indices, the request's encrypted xpub (16-byte IV followed by 80 bytes of
    /// AES-256-CBC ciphertext), and the ECDH shared secret from the crypto provider. The account
    /// holds no private key. This method performs no network reads.
    ///
    /// `RegisterExternalError` distinguishes permanent crypto/data faults, which break the channel,
    /// from transient storage or insertion failures, which can be retried. Under one wallet-manager
    /// write guard, check the live incoming request, persist and insert the account.
    /// `AlreadyExisted` and `Superseded` never overwrite a newer account or justify stamping a
    /// rotation marker.
    ///
    /// For established contacts on atomic inline stores the account and outbound marker share a
    /// round. On other backends stamp the marker only after the account is stored. The same round
    /// stores the request's shielded address for established contacts on every backend.
    ///
    /// Do not hold the contact-payment gate. Registration takes it before the manager guard so a
    /// payment cannot overwrite the replacement pool with an older snapshot.
    pub async fn register_external_contact_account(
        &self,
        our_identity_id: &Identifier,
        contact_identity: &Identity,
        contact_encrypted_xpub: &[u8],
        shared_key: zeroize::Zeroizing<[u8; 32]>,
    ) -> Result<ExternalAccountRegistration, RegisterExternalError> {
        use RegisterExternalError::{Permanent, Transient};
        let account_index = ChildIndex::ZERO;
        let contact_identity_id = contact_identity.id();

        {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm).map_err(Transient)?;
            use key_wallet::account::account_collection::DashpayAccountKey;
            let key = DashpayAccountKey {
                index: account_index,
                user_identity_id: our_identity_id.to_buffer(),
                friend_identity_id: contact_identity_id.to_buffer(),
            };
            if info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key)
            {
                return Ok(ExternalAccountRegistration::AlreadyExisted);
            }
        }

        // --- 2+3. Decrypt the contact's xpub and rebuild the ExtendedPubKey. ---
        //
        // Tried with the standard ECDH key first, then — only if that fails —
        // with the key dashj derives for the same pair. dashj squeezes the
        // shared key through a signed BigInteger, which for ~1 pair in 512
        // (hash starting `ff` + a byte >= 0x80) turns the leading `ff` into
        // `00`; requests it encrypted for those pairs open only with that key.
        // See `platform_encryption::dashj_legacy_shared_key`. A failed parse
        // counts as a failure too: CBC has no integrity check, so a wrong key
        // gets past the padding check ~1 time in 256.
        let (contact_xpub, key_variant) =
            platform_encryption::decrypt_with_dashj_fallback(&shared_key, |key| {
                self.open_contact_xpub(key, contact_encrypted_xpub)
            })
            .map_err(Permanent)?;
        if key_variant == platform_encryption::SharedKeyVariant::DashjLegacy {
            tracing::info!(
                our_identity = %our_identity_id,
                contact = %contact_identity_id,
                "Contact xpub decrypted with the dashj-legacy ECDH key"
            );
        }

        let account_type = AccountType::DashpayExternalAccount {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_identity_id.to_buffer(),
        };

        let account = key_wallet::Account {
            parent_wallet_id: Some(self.wallet_id),
            account_type,
            network: self.sdk.network,
            account_xpub: contact_xpub,
            is_watch_only: true,
        };

        let managed = key_wallet::managed_account::ManagedCoreFundsAccount::from_account(&account)
            .map_err(|source| {
                Permanent(PlatformWalletError::DashpayAccountBuild {
                    account_type,
                    source,
                })
            })?;

        let shielded_address = self
            .read_contact_shielded_address(
                our_identity_id,
                &contact_identity_id,
                contact_encrypted_xpub,
                &shared_key,
            )
            .await;

        #[cfg(test)]
        registration_rendezvous::wait(&contact_identity_id).await;
        let _payment_guard = self.persister.lock_contact_payments().await;
        let mut wm = self.wallet_manager.write().await;
        let (wallet, info) = self
            .current_wallet_and_info_mut(&mut wm)
            .map_err(Transient)?;

        let key = key_wallet::account::account_collection::DashpayAccountKey {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_identity_id.to_buffer(),
        };
        if info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key)
        {
            return Ok(ExternalAccountRegistration::AlreadyExisted);
        }

        // The payload must still be the contact's live request. The durable
        // marker is bound to it in the same round as the account only where
        // the backend keeps markers durably at all
        // (`persists_outbound_account_markers`: an inline, atomic round that
        // writes accounts and pools). A backend without that guarantee could
        // reject or drop the account and pool yet keep the contact row,
        // leaving the live request's marker beside the previous account —
        // which a restart would trust. There the marker stays in memory only:
        // the caller stamps it once this round succeeded, and every contact
        // row written to that backend omits it (dashpay/platform#4302 review).
        let binds_marker = self.persister.persists_outbound_account_markers();
        let bound_contact = match info
            .identity_manager
            .managed_identity(our_identity_id)
            .and_then(|managed| managed.established_contact(&contact_identity_id))
        {
            Some(contact)
                if contact.incoming_request.encrypted_public_key != contact_encrypted_xpub =>
            {
                tracing::warn!(
                    our_identity = %our_identity_id,
                    contact = %contact_identity_id,
                    "external account payload superseded by a rotation before registration; \
                     nothing written, the sweep rebuilds from the live request"
                );
                return Ok(ExternalAccountRegistration::Superseded);
            }
            Some(contact) => {
                let mut bound = contact.clone();
                if binds_marker {
                    bound.external_account_reference =
                        Some(contact.incoming_request.account_reference);
                }
                if let Some(read) = shielded_address.filter(|read| {
                    contact.incoming_request.encrypted_shielded_address == read.field
                }) {
                    bound.contact_shielded_address = read.address;
                }
                (bound.external_account_reference != contact.external_account_reference
                    || bound.contact_shielded_address != contact.contact_shielded_address)
                    .then_some(bound)
            }
            None => None,
        };

        // Persist the registration BEFORE the in-memory inserts (same
        // rationale as `register_contact_account`): without this round
        // the account vanishes on relaunch and `send_payment` loses its
        // xpub + derived-address state until the next sweep rebuilds it.
        let mut changeset =
            dashpay_account_registration_changeset(account_type, contact_xpub, &managed);
        if let Some(bound) = &bound_contact {
            let mut contacts = crate::changeset::ContactChangeSet::default();
            contacts.established.insert(
                crate::changeset::SentContactRequestKey {
                    owner_id: *our_identity_id,
                    recipient_id: contact_identity_id,
                },
                bound.clone(),
            );
            changeset.contacts = Some(contacts);
        }
        self.persister.store(changeset).map_err(|e| {
            Transient(PlatformWalletError::InvalidIdentityData(format!(
                "Failed to persist external contact account registration: {e}"
            )))
        })?;

        wallet
            .add_account(account_type, Some(contact_xpub))
            .map_err(|e| {
                Transient(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to add external contact account to wallet: {}",
                    e
                )))
            })?;

        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .map_err(|e| {
                Transient(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to register external contact account: {}",
                    e
                )))
            })?;

        if let Some(bound) = bound_contact {
            if let Some(contact) = info
                .identity_manager
                .managed_identity_mut(our_identity_id)
                .and_then(|managed| managed.established_contact_mut(&contact_identity_id))
            {
                contact.external_account_reference = bound.external_account_reference;
                contact.contact_shielded_address = bound.contact_shielded_address;
            }
        }

        tracing::info!(
            our_identity = %our_identity_id,
            contact = %contact_identity_id,
            "Registered DashpayExternalAccount for sending payments to contact"
        );

        Ok(ExternalAccountRegistration::Built)
    }
}

#[cfg(test)]
pub(crate) mod registration_rendezvous {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dpp::prelude::Identifier;
    use tokio::sync::Barrier;

    static BARRIERS: Mutex<BTreeMap<Identifier, Arc<Barrier>>> = Mutex::new(BTreeMap::new());

    pub(crate) fn install(contact: Identifier, parties: usize) {
        BARRIERS
            .lock()
            .unwrap()
            .insert(contact, Arc::new(Barrier::new(parties)));
    }

    pub(crate) fn remove(contact: &Identifier) {
        BARRIERS.lock().unwrap().remove(contact);
    }

    pub(crate) async fn wait(contact: &Identifier) {
        let barrier = BARRIERS.lock().unwrap().get(contact).cloned();
        if let Some(barrier) = barrier {
            barrier.wait().await;
        }
    }
}
