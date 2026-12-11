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
use crate::manager::retired_account_for_rebuild;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::payment::DashpayAddressMatch;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use platform_encryption::account_reference_version;

/// Return the last Core height already covered for our new receiving account.
///
/// Scanning resumes at `H + 1`, where `H` is the Platform-assigned
/// `$createdAtCoreBlockHeight` of the earliest request that published our
/// receiving xpub to `contact`: no payment to it can predate that document.
/// Only OUR outgoing requests count, so the contact (who controls their own
/// requests) can never lower this checkpoint.
///
/// Every request we send to one contact carries the same receiving xpub, so
/// the earliest sent doc a sweep saw this process is used when known, whatever
/// its version bits. Otherwise the tracked (newest) outgoing request is used,
/// unless it is a rotation (non-zero `accountReference` version): the
/// original request's height is then unknown.
///
/// Only Platform-assigned heights can establish coverage. Reconciliation
/// lowers the cursor only when this checkpoint precedes it, preserving any
/// deeper scan already in progress.
///
/// Falls back to the wallet birth floor when the owner is unknown, or no
/// earliest height is known and the tracked request is missing or rotated.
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

/// Build the persistence round for a newly registered DashPay account
/// (`DashpayReceivingFunds` / `DashpayExternalAccount`): the
/// [`AccountRegistrationEntry`] plus the account's initial address-pool
/// snapshot — the same shape `wallet_lifecycle` emits at wallet
/// creation. Without this round the account exists only in memory and
/// vanishes on relaunch, so its persisted UTXOs are dropped at the next
/// load (`load: ... dropped_no_account`) and received-payment history
/// can't be rebuilt.
///
/// An outbound account also resets its stored pool in that round, before the
/// snapshot is applied. Its key does not include the xpub, so an account
/// rebuilt after the contact rotated theirs takes the place of the previous
/// one, and a backend that keeps pool rows by address would otherwise keep
/// the previous xpub's addresses under it: the next launch finds a pool the
/// account does not derive, distrusts the marker and rebuilds the account,
/// on every launch. A registration cannot tell a replacement from a first
/// build (the stale account is already torn down by then), so every one
/// resets; on a first build there is nothing stored to drop.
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
/// (This method does not derive the ECDH scalar — the caller passes a
/// signer-derived `shared_key` — so a "key material unavailable"
/// classification cannot arise here; that DEFER decision lives at the drain's
/// provider call.)
///
/// [`register_external_contact_account`]: IdentityWallet::register_external_contact_account
#[derive(Debug)]
pub enum RegisterExternalError {
    /// The request itself is unusable and re-deriving won't help — a
    /// malformed encrypted xpub, a missing/non-secp recipient key. Mark the
    /// channel broken.
    Permanent(PlatformWalletError),
    /// A local persistence / in-memory-insert hiccup — the account simply
    /// wasn't built this pass. Leave the channel intact; the next sweep
    /// retries.
    Transient(PlatformWalletError),
}

/// Outcome of a successful [`register_external_contact_account`] call.
///
/// The distinction matters to the rotation self-heal: only a [`Built`]
/// outcome proves the account was (re)constructed from the payload the
/// caller holds, so only [`Built`] may stamp the contact's
/// `external_account_reference` marker. An [`AlreadyExisted`] row is keyed
/// on `(index, user, friend)` — independent of `account_reference` — and
/// may predate a rotation (stale xpub); stamping it as current would stop
/// `external_account_needs_rebuild` from ever tearing it down.
///
/// [`Built`]: ExternalAccountRegistration::Built
/// [`AlreadyExisted`]: ExternalAccountRegistration::AlreadyExisted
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

// ---------------------------------------------------------------------------
// Established contacts accessor
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    // TODO: We don't want to clone all contacts on get - it's terrible.
    /// Get all established contacts across every identity managed by this wallet.
    ///
    /// Returns a flat list; each element includes the contact's identity ID.
    pub async fn established_contacts(&self) -> Vec<EstablishedContact> {
        let wm = self.wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return Vec::new();
        };
        // Flatten contacts across both buckets — observed identities
        // can hold contact requests too (received from a stranger we
        // haven't onboarded as wallet-owned yet). Touching the bucket
        // boundary explicitly keeps the iteration honest about what
        // it's reading.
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
    ///
    /// Creates a `DashpayReceivingFunds` managed account with address pools
    /// so the SPV adapter monitors incoming payments from this contact.
    /// A sent request already exposes this account, even before reciprocation.
    ///
    /// No-op if the account already exists for this contact relationship.
    pub async fn register_contact_account(
        &self,
        our_identity_id: &Identifier,
        contact_identity_id: &Identifier,
        account_index: u32,
        // Our receiving (friendship) xpub, derived by the Keychain signer. There
        // is no resident-seed path — every caller supplies it.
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

        // Early-exit if the account already exists — keeps the recurring
        // sweep's re-registration a true no-op (no duplicate persistence
        // round, no managed-state churn).
        //
        // Only on this handle's wallet generation, checked under the guard
        // held to the end: a wallet removed, or re-created under this id,
        // since the handle was taken is given no account, stored or in
        // memory.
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

        // DashPay accounts are funds-bearing; use the typed
        // `insert_funds_bearing_account` API exposed by the post-split
        // collection rather than wrapping in `OwnedManagedCoreAccount`.
        let managed = key_wallet::managed_account::ManagedCoreFundsAccount::from_account(&account)
            .map_err(|source| PlatformWalletError::DashpayAccountBuild {
                account_type,
                source,
            })?;

        // Persist the registration BEFORE the in-memory inserts: a store
        // failure aborts with nothing mutated, while an insert failure
        // after a successful store leaves only a benign extra row that
        // the next load restores into a valid (empty) account.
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

        // Mirror the restored shape: the immutable `wallet.accounts`
        // collection holds the Account (like `build_wallet_start_state`
        // recreates it at load), the managed collection holds pools +
        // UTXO state.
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
    ///
    /// Iterates every `DashpayReceivingFunds` account in this
    /// wallet's [`key_wallet::managed_account::ManagedAccountCollection`]
    /// and checks whether the address belongs to any of their
    /// address pools. Returns the first match as a
    /// [`DashpayAddressMatch`], or `None` if the address is not
    /// a DashPay contact address for this wallet.
    ///
    /// Used by the SPV / backend task layer to classify observed
    /// transaction outputs as DashPay incoming payments from a
    /// specific contact. No separate reverse-lookup table is needed
    /// in the UI layer: the authoritative state is already
    /// tracked by `register_contact_account`, which inserts the
    /// account into the wallet's `ManagedAccountCollection` so
    /// key-wallet manages the address pool (derivation + gap limit
    /// + used tracking).
    ///
    /// Only the external pool of each receival account is
    /// searched: DashPay uses a single-pool account type so all
    /// contact payment addresses live on that one pool.
    pub async fn match_incoming_dashpay_address(
        &self,
        address: &dashcore::Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Blocking variant of [`match_incoming_dashpay_address`] for
    /// sync callers (SPV transaction-processing frame loop). Uses
    /// `tokio::sync::RwLock::blocking_read` — must NOT be called
    /// from within a tokio async context.
    pub fn match_incoming_dashpay_address_blocking(
        &self,
        address: &dashcore::Address,
    ) -> Option<DashpayAddressMatch> {
        let wm = self.wallet_manager.blocking_read();
        let info = wm.get_wallet_info(&self.wallet_id)?;
        Self::match_in_collection(info, address)
    }

    /// Non-blocking variant of [`match_incoming_dashpay_address`].
    /// Returns `Err(())` if the wallet-manager lock is currently
    /// contended (e.g. SPV is processing a block). Returns `Ok(None)`
    /// if the address does not belong to any DashPay receiving
    /// account. Safe to call from any thread, including tokio runtime
    /// threads, where the blocking variant would panic.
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

    /// Shared implementation that iterates
    /// `info.core_wallet.accounts.dashpay_receival_accounts` and
    /// checks each account's address pool for a match.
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
            // Sanity check — the collection key should match the
            // account type's own identity ids.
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

// ---------------------------------------------------------------------------
// External contact account registration (sending)
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Register a watch-only `DashpayExternalAccount` for sending payments
    /// to a contact. Uses the contact's decrypted xpub from their
    /// `contactRequest.encrypted_public_key`.
    ///
    /// Called during contact establishment — once both parties have exchanged
    /// requests and we can decrypt the contact's xpub. The account is
    /// watch-only: we hold the contact's public key and derive their payment
    /// addresses from it. We never hold a private key for this account.
    ///
    /// No-op (returns `Ok(())`) if the external account already exists.
    ///
    /// # Arguments
    ///
    /// * `our_identity_id`            - Our identity that shares the contact relationship.
    /// * `contact_identity`           - The contact's **already-fetched** identity. The
    ///                                  caller fetches it once (for the key-index validation
    ///                                  that must precede ECDH) and passes it in, so this
    ///                                  method performs **no network I/O** — every failure it
    ///                                  returns is therefore a permanent crypto/data fault,
    ///                                  not a transient DAPI blip.
    /// * `contact_encrypted_xpub`     - 96-byte encrypted xpub from the contact's
    ///                                  `contactRequest` document (16-byte IV + 80-byte
    ///                                  AES-256-CBC ciphertext).
    /// * `shared_key`                 - The ECDH shared secret, computed by the Keychain
    ///                                  signer (the raw scalar never enters this crate). The
    ///                                  caller derives it through the `ContactCryptoProvider`;
    ///                                  the key indices it used live with the caller.
    ///
    /// Returns [`RegisterExternalError`] so the caller can apply the
    /// transient/permanent payment-channel policy: a `Permanent` failure
    /// (malformed encrypted xpub, missing/non-secp key) breaks the channel;
    /// a `Transient` one (persistence/insert hiccup) leaves it for retry.
    /// On success returns [`ExternalAccountRegistration`] so the caller can
    /// tell a real (re)build from an already-existed no-op — only the former
    /// may stamp the rotation self-heal marker (see the enum docs).
    ///
    /// The absence check, the durable write and the in-memory inserts run
    /// under ONE wallet-manager write guard, so registrations of the same
    /// account are serialized: a registration that decrypted a payload and
    /// then lost the race to another one finds the account present and
    /// returns [`ExternalAccountRegistration::AlreadyExisted`], instead of
    /// overwriting the newer account's durable xpub and pool. Under the same
    /// guard the payload is checked against the contact's LIVE incoming
    /// request, and a stale one returns
    /// [`ExternalAccountRegistration::Superseded`] without writing anything.
    /// When the contact is established and the backend's rounds are inline
    /// and atomic, the account and the contact's outbound-account marker are
    /// written in the same store round, so the durable marker always names
    /// the request the durable account was built from. Any other backend
    /// gets no marker from this round; the caller stamps it once the account
    /// is stored (dashpay/platform#4302 review).
    ///
    /// The shielded address the same request carries is stored on an
    /// established contact in that round as well, on every backend: a round
    /// that fails builds no account, and the retry reads the address again.
    ///
    /// The round also resets the account's stored address pool (see
    /// `dashpay_account_registration_changeset`), so it is written under the
    /// contact-payment gate, taken before the manager guard: a payment's pool
    /// snapshot of the account this one replaces is stored before the reset,
    /// never after it. A caller must not hold that gate.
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

        // --- 1. Early-exit if the external account already exists. ---
        //
        // On this handle's wallet generation only: a wallet re-created under
        // this id since may hold an account of its own, which would answer
        // for this registration and clear a caller's queued one.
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

        // --- 2. Decrypt the contact's xpub with the signer-derived secret. ---
        //
        // This failing is the most diagnostic event on the whole path, so the
        // message names what it points at — as a likelihood, not a verdict.
        // AES-CBC is unauthenticated here and PKCS7 is the only check on the
        // plaintext, so a padding rejection is consistent with a mismatched
        // ECDH secret AND with a corrupted or malformed ciphertext; a wrong key
        // also clears padding roughly 1 in 256 times and lands at step 3
        // instead. Neither outcome proves which, and stating otherwise would
        // misdirect exactly the legacy-interop investigation these messages
        // exist to serve. The ciphertext length is included because a
        // non-96-byte blob points at a malformed document, which the contract's
        // minItems/maxItems: 96 should already have prevented.
        let decrypted_xpub_bytes =
            platform_encryption::decrypt_extended_public_key(&shared_key, contact_encrypted_xpub)
                .map_err(|e| {
                Permanent(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to decrypt contact xpub ({e}); ciphertext {} bytes. PKCS7 rejected \
                     the plaintext — most likely the ECDH shared secret did not match the \
                     sender's, though a corrupted ciphertext produces the same symptom",
                    contact_encrypted_xpub.len()
                )))
            })?;

        // --- 3. Reconstruct the ExtendedPubKey from the decrypted plaintext. ---
        //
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
        let contact_xpub = match platform_encryption::parse_compact_xpub(&decrypted_xpub_bytes) {
            Ok(compact) => crate::wallet::identity::crypto::dip14::reconstruct_contact_xpub(
                compact,
                self.sdk.network,
            )
            .map_err(Permanent)?,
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
                    Permanent(PlatformWalletError::InvalidIdentityData(format!(
                        "Decrypted contact xpub is {} bytes — neither a 69-byte DIP-15 compact \
                         form nor a 78/107-byte BIP32/DIP-14 serialization ({e}). PKCS7 accepted \
                         the plaintext, which suggests the shared secret matched and the layout \
                         differs, but unauthenticated CBC also lets a wrong key land here",
                        decrypted_xpub_bytes.len()
                    )))
                })?
            }
        };

        // --- 4. Build the watch-only Account and register it. ---
        //
        // Two insertions are needed:
        //   a) `wallet.accounts` (immutable AccountCollection) — stores the Account with
        //      the contact's xpub so `send_payment` can retrieve it later for address
        //      derivation without carrying the xpub in a separate structure.
        //   b) `info.core_wallet.accounts` (ManagedAccountCollection) — stores the
        //      ManagedCoreAccount with pre-generated address pools so SPV can watch
        //      outbound addresses we have already derived for the contact.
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

        // DashpayExternalAccount is funds-bearing; insert via the
        // typed `insert_funds` API after the upstream split.
        // An xpub that cannot derive the account's address pool stays unusable on every retry.
        let managed = key_wallet::managed_account::ManagedCoreFundsAccount::from_account(&account)
            .map_err(|source| {
                Permanent(PlatformWalletError::DashpayAccountBuild {
                    account_type,
                    source,
                })
            })?;

        // The shielded address the same request carries, read here so it is
        // stored in the round that stores the account: `shared_key` has just
        // opened the request's xpub to a well-formed key, which is what says
        // it is the right key. Read before the write guard, which nothing
        // below may wait under.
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
        // The contact-payment gate, taken before the manager lock as the
        // payment paths take it: the round below resets the account's stored
        // pool, and a payment that reserved an address of the account this
        // one replaces stores its pool snapshot under the gate. Held to the
        // end, the reset comes after that snapshot and never before it,
        // which would leave the previous xpub's rows beside the new pool.
        // No caller holds the gate: the payment paths run their drain before
        // they take it.
        //
        // The gate does not order the Core event adapter, which stores its
        // changesets outside it: an event projected against the account this
        // one replaces can be stored after the round below and write that
        // account's used rows back. The next launch then finds a pool the
        // account does not derive and rebuilds it once more, and that
        // rebuild resets again. Closing this needs the adapter's pool rows
        // to carry which build of the account they were read from.
        let _payment_guard = self.persister.lock_contact_payments().await;
        let mut wm = self.wallet_manager.write().await;
        // Only on this handle's wallet generation, under the guard held to
        // the end: the decrypt above ran with no lock, and a wallet
        // re-created under this id since is given no account.
        let (wallet, info) = self
            .current_wallet_and_info_mut(&mut wm)
            .map_err(Transient)?;

        // Re-check under the guard that serializes registrations: the early
        // check above ran under a read guard that was released for the
        // decrypt, and another registration may have built the account since.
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
                // Only while the request still carries the field that was
                // read; a contact not yet established, or a field replaced
                // since, is left to `store_contact_shielded_address`.
                if let Some(read) = shielded_address.filter(|read| {
                    contact.incoming_request.encrypted_shielded_address == read.field
                }) {
                    bound.contact_shielded_address = read.address;
                }
                // A contact row rides the round only when it changes one.
                (bound.external_account_reference != contact.external_account_reference
                    || bound.contact_shielded_address != contact.contact_shielded_address)
                    .then_some(bound)
            }
            None => None,
        };

        // A rebuild from the xpub a torn-down account was built from takes that account
        // back, address pool and records included: a fresh pool would hand out an address
        // already paid or handed out again. Read here and forgotten once the round is stored.
        //
        // A pool holds only the rows `contact_xpub` derives, checked row by row (the tag
        // the retired account carries is the xpub of the account it was torn down from, and
        // a store without the pool reset keeps an earlier xpub's rows beside the current
        // one's). The rows it derives keep their used and reserved state; the others are
        // dropped before the restore cutoff is set, so a foreign tail does not advance
        // issuance, while a missing index below the highest kept row is treated as used, as
        // on every restore (`retired_account_for_rebuild`). A pool with no row of this xpub
        // is dropped and a fresh one built.
        let derives =
            key_wallet::Account::from_xpub(None, account_type, contact_xpub, wallet.network).ok();
        let managed = match info
            .identity_manager
            .managed_identity(our_identity_id)
            .and_then(|identity| {
                identity.retired_external_account(&contact_identity_id, &contact_xpub)
            }) {
            Some(retired) => match derives
                .as_ref()
                .and_then(|account| retired_account_for_rebuild(retired, account))
            {
                Some(kept) => kept,
                None => {
                    tracing::warn!(
                        our_identity = %our_identity_id,
                        contact = %contact_identity_id,
                        "the retired outbound pool holds no address the contact's xpub \
                         derives; building a fresh pool"
                    );
                    managed
                }
            },
            None => managed,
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

        // (a) Insert Account into the immutable wallet account collection so the
        //     xpub is accessible by `send_payment`.
        wallet
            .add_account(account_type, Some(contact_xpub))
            .map_err(|e| {
                Transient(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to add external contact account to wallet: {}",
                    e
                )))
            })?;

        // (b) Insert ManagedCoreFundsAccount for address-pool tracking.
        info.core_wallet
            .accounts
            .insert_funds_bearing_account(managed)
            .map_err(|e| {
                Transient(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to register external contact account: {}",
                    e
                )))
            })?;

        if let Some(identity) = info.identity_manager.managed_identity_mut(our_identity_id) {
            identity.forget_retired_external_account(&contact_identity_id);
        }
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

/// Test-only rendezvous between [`IdentityWallet::register_external_contact_account`]'s
/// early absence check and its write-guard acquisition, so a test can hold
/// several registrations of one contact at exactly that point and release
/// them together. Keyed by contact id, so registrations of every other
/// contact — and every other test — pass straight through.
#[cfg(test)]
pub(crate) mod registration_rendezvous {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dpp::prelude::Identifier;
    use tokio::sync::Barrier;

    static BARRIERS: Mutex<BTreeMap<Identifier, Arc<Barrier>>> = Mutex::new(BTreeMap::new());

    /// Hold `parties` registrations of `contact` at the rendezvous until all
    /// of them have arrived.
    pub(crate) fn install(contact: Identifier, parties: usize) {
        BARRIERS
            .lock()
            .unwrap()
            .insert(contact, Arc::new(Barrier::new(parties)));
    }

    /// Stop holding registrations of `contact`.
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
