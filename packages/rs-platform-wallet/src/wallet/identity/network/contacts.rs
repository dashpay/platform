//! Established contacts, DIP-14/15 contact key derivation, and DashPay account registration.

use dashcore::Address;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::managed_account_type::ManagedAccountType;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::Account;
use platform_encryption::{
    account_reference_version, decrypt_extended_public_key, parse_compact_xpub,
};
use zeroize::Zeroizing;

use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    account_address_pool_entries, AccountRegistrationEntry, ContactChangeSet,
    PlatformWalletChangeSet, SentContactRequestKey,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::dip14::reconstruct_contact_xpub;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::payment::DashpayAddressMatch;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Last Core height already covered for our receiving account for `(owner, contact)`:
/// the earliest Platform-assigned `$createdAtCoreBlockHeight` among our outgoing
/// requests to `contact`, clamped at `birth_height - 1`.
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
    account_xpub: ExtendedPubKey,
    managed: &ManagedCoreFundsAccount,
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
        account_address_pools: account_address_pool_entries(
            account_type,
            managed.managed_account_type().address_pools(),
        ),
        account_pool_resets,
        ..Default::default()
    }
}

/// Failure classification for [`DashPayView::register_external_contact_account`].
#[derive(Debug)]
pub enum RegisterExternalError {
    /// Request payload is permanently unusable (malformed ciphertext/xpub or build failure).
    Permanent(PlatformWalletError),
    /// Transient local persistence/insert error; next sweep may retry.
    Transient(PlatformWalletError),
}

/// Outcome of a successful [`DashPayView::register_external_contact_account`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAccountRegistration {
    /// Account was decrypted and (re)built from the supplied encrypted xpub.
    Built,
    /// Account already existed for `(index, user, friend)`.
    AlreadyExisted,
    /// Contact's live incoming request rotated past the supplied payload.
    Superseded,
}

impl RegisterExternalError {
    /// Whether this failure should permanently break the payment channel.
    pub fn is_permanent(&self) -> bool {
        matches!(self, RegisterExternalError::Permanent(_))
    }

    /// Unwrap to the underlying error.
    pub fn into_inner(self) -> PlatformWalletError {
        match self {
            RegisterExternalError::Permanent(e) | RegisterExternalError::Transient(e) => e,
        }
    }
}

fn dashpay_account_key(
    index: ChildIndex,
    our_identity_id: &Identifier,
    contact_identity_id: &Identifier,
) -> DashpayAccountKey {
    DashpayAccountKey {
        index,
        user_identity_id: our_identity_id.to_buffer(),
        friend_identity_id: contact_identity_id.to_buffer(),
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Get all established contacts across every identity managed by this wallet.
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

    /// Register a `DashpayReceivingFunds` account so SPV monitors incoming
    /// payments from `contact_identity_id`. No-op if already registered.
    pub async fn register_contact_account(
        &self,
        our_identity_id: &Identifier,
        contact_identity_id: &Identifier,
        account_index: u32,
        account_xpub: ExtendedPubKey,
    ) -> Result<(), PlatformWalletError> {
        let account_index = ChildIndex::new(account_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("Invalid DashPay account index: {e}"))
        })?;
        let account_type = AccountType::DashpayReceivingFunds {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_identity_id.to_buffer(),
        };
        let key = dashpay_account_key(account_index, our_identity_id, contact_identity_id);

        let mut wm = self.wallet_manager.write().await;
        if self
            .current_wallet_info_mut(&mut wm)?
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .contains_key(&key)
        {
            return Ok(());
        }

        let wallet = wm
            .get_wallet(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let account = Account {
            parent_wallet_id: Some(wallet.wallet_id),
            account_type,
            network: self.sdk.network,
            account_xpub,
            is_watch_only: false,
        };
        let managed = ManagedCoreFundsAccount::from_account(&account).map_err(|source| {
            PlatformWalletError::DashpayAccountBuild {
                account_type,
                source,
            }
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
        info.rewind_barrier.note_account_registered();

        tracing::info!(
            our_identity = %our_identity_id,
            contact = %contact_identity_id,
            "Registered DashpayReceivingFunds account for receiving payments from contact"
        );
        Ok(())
    }

    /// Match an on-chain address against this wallet's `DashpayReceivingFunds` accounts.
    pub async fn match_incoming_dashpay_address(
        &self,
        address: &Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Blocking variant of [`Self::match_incoming_dashpay_address`] for sync callers.
    pub fn match_incoming_dashpay_address_blocking(
        &self,
        address: &Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Non-blocking variant of [`Self::match_incoming_dashpay_address`].
    #[allow(clippy::result_unit_err)]
    pub fn try_match_incoming_dashpay_address(
        &self,
        address: &Address,
    ) -> Result<Option<DashpayAddressMatch>, ()> {
        let wm = self.wallet_manager.try_read().map_err(|_| ())?;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return Ok(None);
        };
        Ok(Self::match_in_collection(info, address))
    }

    pub(super) fn match_in_collection(
        info: &PlatformWalletInfo,
        address: &Address,
    ) -> Option<DashpayAddressMatch> {
        for (key, account) in &info.core_wallet.accounts.dashpay_receival_accounts {
            let ManagedAccountType::DashpayReceivingFunds {
                user_identity_id,
                friend_identity_id,
                ..
            } = account.managed_account_type()
            else {
                debug_assert!(
                    false,
                    "non-DashpayReceivingFunds in dashpay_receival_accounts"
                );
                continue;
            };
            let Some(addr_info) = account.get_address_info(address) else {
                continue;
            };
            debug_assert_eq!(&key.user_identity_id, user_identity_id);
            debug_assert_eq!(&key.friend_identity_id, friend_identity_id);
            return Some(DashpayAddressMatch {
                user_identity_id: Identifier::from(*user_identity_id),
                friend_identity_id: Identifier::from(*friend_identity_id),
                address_index: addr_info.index,
            });
        }
        None
    }

    /// Register a watch-only `DashpayExternalAccount` from a contact's encrypted
    /// xpub and signer-derived `shared_key`. Serializes absence check, durable
    /// persistence (including pool reset and optional outbound marker/shielded
    /// address), and in-memory insert under the payment gate + write guard.
    pub async fn register_external_contact_account(
        &self,
        our_identity_id: &Identifier,
        contact_identity: &Identity,
        contact_encrypted_xpub: &[u8],
        shared_key: Zeroizing<[u8; 32]>,
    ) -> Result<ExternalAccountRegistration, RegisterExternalError> {
        use RegisterExternalError::{Permanent, Transient};
        let account_index = ChildIndex::ZERO;
        let contact_identity_id = contact_identity.id();
        let key = dashpay_account_key(account_index, our_identity_id, &contact_identity_id);

        // 1. Fast-path absence check on this wallet generation.
        {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm).map_err(Transient)?;
            if info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key)
            {
                return Ok(ExternalAccountRegistration::AlreadyExisted);
            }
        }

        // 2. Decrypt and reconstruct the contact's ExtendedPubKey (69-byte DIP-15
        //    compact form with legacy 78/107-byte fallback).
        let decrypted_xpub_bytes = decrypt_extended_public_key(&shared_key, contact_encrypted_xpub)
            .map_err(|e| {
                Permanent(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to decrypt contact xpub ({e}); ciphertext {} bytes. PKCS7 rejected \
                     the plaintext — most likely the ECDH shared secret did not match the \
                     sender's, though a corrupted ciphertext produces the same symptom",
                    contact_encrypted_xpub.len()
                )))
            })?;

        let contact_xpub = match parse_compact_xpub(&decrypted_xpub_bytes) {
            Ok(compact) => {
                reconstruct_contact_xpub(compact, self.sdk.network).map_err(Permanent)?
            }
            Err(_) => ExtendedPubKey::decode(&decrypted_xpub_bytes).map_err(|e| {
                Permanent(PlatformWalletError::InvalidIdentityData(format!(
                    "Decrypted contact xpub is {} bytes — neither a 69-byte DIP-15 compact \
                     form nor a 78/107-byte BIP32/DIP-14 serialization ({e}). PKCS7 accepted \
                     the plaintext, which suggests the shared secret matched and the layout \
                     differs, but unauthenticated CBC also lets a wrong key land here",
                    decrypted_xpub_bytes.len()
                )))
            })?,
        };

        // 3. Build watch-only account and read any shielded address carried on the request.
        let account_type = AccountType::DashpayExternalAccount {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_identity_id.to_buffer(),
        };
        let account = Account {
            parent_wallet_id: Some(self.wallet_id),
            account_type,
            network: self.sdk.network,
            account_xpub: contact_xpub,
            is_watch_only: true,
        };
        let managed = ManagedCoreFundsAccount::from_account(&account).map_err(|source| {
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

        // 4. Serialize pool reset + durable store + in-memory inserts under payment gate & write lock.
        let _payment_guard = self.persister.lock_contact_payments().await;
        let mut wm = self.wallet_manager.write().await;
        let (wallet, info) = self
            .current_wallet_and_info_mut(&mut wm)
            .map_err(Transient)?;
        if info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key)
        {
            return Ok(ExternalAccountRegistration::AlreadyExisted);
        }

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

        let mut changeset =
            dashpay_account_registration_changeset(account_type, contact_xpub, &managed);
        if let Some(bound) = &bound_contact {
            let mut contacts = ContactChangeSet::default();
            contacts.established.insert(
                SentContactRequestKey {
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
                    "Failed to add external contact account to wallet: {e}"
                )))
            })?;
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .map_err(|e| {
                Transient(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to register external contact account: {e}"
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

/// Test-only rendezvous between `register_external_contact_account`'s early
/// absence check and its write-guard acquisition.
#[cfg(test)]
pub(crate) mod registration_rendezvous {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dpp::prelude::Identifier;
    use tokio::sync::Barrier;

    use crate::util::lock_unpoisoned;

    static BARRIERS: Mutex<BTreeMap<Identifier, Arc<Barrier>>> = Mutex::new(BTreeMap::new());

    pub(crate) fn install(contact: Identifier, parties: usize) {
        lock_unpoisoned(&BARRIERS).insert(contact, Arc::new(Barrier::new(parties)));
    }

    pub(crate) fn remove(contact: &Identifier) {
        lock_unpoisoned(&BARRIERS).remove(contact);
    }

    pub(crate) async fn wait(contact: &Identifier) {
        let barrier = lock_unpoisoned(&BARRIERS).get(contact).cloned();
        if let Some(barrier) = barrier {
            barrier.wait().await;
        }
    }
}
