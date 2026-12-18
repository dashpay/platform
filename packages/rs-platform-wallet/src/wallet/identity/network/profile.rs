//! DashPay profile sync + create/update.

use std::sync::Arc;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::SecurityLevel;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::ProfileFields;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::Fetch;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contracts::SystemDataContract;
use dpp::prelude::DataContract;

use super::signing_key::SigningAttempts;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::payment_address::{
    PLATFORM_PAYMENT_ADDRESS, POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS,
};
use crate::wallet::identity::types::dashpay::profile::platform_address_updates;
use crate::wallet::identity::{
    calculate_avatar_hash, calculate_dhash_fingerprint, normalize_persisted_profile,
    ContactProfileEntry, DashPayProfile, PaymentAddressUpdate, ProfileUpdate,
};
use crate::{
    published_platform_address, valid_platform_payment_address, valid_transparent_payment_address,
    validated_shielded_address, ProfilePaymentAddressKind, ProfilePaymentAddressSupport,
};

// Profile documents require HIGH or CRITICAL authentication; MASTER is reserved
// for identity operations and cannot authorize an ordinary document write. A key
// bound to another contract or document type is skipped, a key without limits is
// preferred, and an expired one or one the signer cannot sign with is skipped.
fn profile_signing_key<'a>(
    identity: &'a Identity,
    dashpay_contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    super::usable_authentication_key(
        identity,
        signer,
        dashpay_contract_id,
        "profile",
        &[SecurityLevel::HIGH, SecurityLevel::CRITICAL],
        &WALLET_SIGNING_KEY_TYPES,
        stopped,
    )
}

/// [`profile_signing_key`], or the refusal of a profile write when the identity has no
/// eligible key at all.
fn required_profile_signing_key(
    identity: &Identity,
    dashpay_contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<IdentityPublicKey, PlatformWalletError> {
    profile_signing_key(identity, dashpay_contract_id, signer, stopped)?
        .cloned()
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "No HIGH or CRITICAL authentication key found on identity \
                 (required for document state transitions)"
                    .to_string(),
            )
        })
}

// ---------------------------------------------------------------------------
// Sync profiles
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch DashPay profile documents from Platform for all managed
    /// identities and cache them on [`ManagedIdentity`].
    ///
    /// Fetches through [`Sdk::get_profiles`](dash_sdk::Sdk::get_profiles) (`In`
    /// queries, not N+1; a failed fetch leaves the cache as is for the next
    /// sweep), and persists only when the
    /// fetched profile differs from the cached one — a `None` result clears the
    /// cache only when a profile is currently stored (both arms guarded so a
    /// no-change sweep writes nothing). Returns the number of identities whose
    /// cached profile changed.
    pub async fn sync_profiles(&self) -> Result<u32, PlatformWalletError> {
        // 1. Collect all managed identity IDs under a short read lock.
        let identity_ids: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect()
        };

        if identity_ids.is_empty() {
            return Ok(0);
        }

        // 2. The DashPay contract (process-wide cache — no
        //    per-call re-parse, no network round-trip).
        let dashpay_contract = super::dashpay_contract()?;

        // 3. Fetch (no guard held). A failure logs and leaves the cache as is;
        //    an id absent from the result is confirmed-absent (`None`).
        let found = match self.fetch_profiles(&dashpay_contract, &identity_ids).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to fetch the own profiles; will retry next sweep"
                );
                return Ok(0);
            }
        };
        let fetched: std::collections::BTreeMap<Identifier, Option<DashPayProfile>> = identity_ids
            .iter()
            .map(|id| (*id, found.get(id).cloned().flatten()))
            .collect();

        // 4. Under the write guard: persist-on-change only (mirror the
        //    None-arm's is_some guard for both directions).
        let mut changed = 0u32;
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(0);
        };
        for (identity_id, profile) in fetched {
            let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                continue;
            };
            if managed.dashpay().profile == profile {
                continue;
            }
            managed.set_dashpay_profile(profile, &self.persister);
            changed += 1;
        }

        Ok(changed)
    }
}

// ---------------------------------------------------------------------------
// Profile create / update — external-signer variants
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Create a DashPay profile document using an externally-supplied
    /// signer.
    ///
    /// Mirrors [`Self::create_profile`] but signing is routed through
    /// the supplied `&S: Signer<IdentityPublicKey>`. The signing key
    /// is resolved from the identity's active HIGH or CRITICAL
    /// authentication keys of `WALLET_SIGNING_KEY_TYPES` — the signer
    /// is responsible for producing a signature for whatever key is
    /// picked. Keys `signer.can_sign_with` rejects are skipped.
    ///
    /// All other behavior — avatar hashing, document construction,
    /// local cache update via the persister — is identical to the
    /// legacy variant.
    pub(crate) async fn create_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // 1. The DashPay data contract the write is built and judged against.
        let dashpay_contract = self.profile_write_contract(&input).await?;

        // 2. The profile fields, with avatar hashes computed from any raw bytes.
        let fields = profile_fields(input)?;

        // 3. The signing key is chosen from the identity as the wallet holds
        // it. The identity_index is not needed here — the signer is supplied
        // externally.
        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (dashpay_contract, fields) = (&dashpay_contract, &fields);
        let (created, owner_balance, metadata) = signer
            .sign_with_a_usable_key(
                || self.profile_signing_key_now(identity_id, dashpay_contract.id(), signer),
                |signing_key| async move {
                    self.sdk
                        .create_profile_with_owner_balance_and_metadata(
                            dashpay_contract,
                            *identity_id,
                            fields.clone(),
                            &signing_key,
                            signer,
                        )
                        .await
                        .map_err(PlatformWalletError::Sdk)
                },
            )
            .await?;

        Ok(self
            .record_own_profile_write(identity_id, &created, owner_balance, metadata)
            .await)
    }

    /// Update an existing DashPay profile document using an
    /// externally-supplied signer.
    ///
    /// Mirrors [`Self::update_profile`] but signing is routed through
    /// the supplied `&S: Signer<IdentityPublicKey>`.
    pub(crate) async fn update_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // 1. The DashPay data contract the write is built and judged against.
        let dashpay_contract = self.profile_write_contract(&input).await?;

        // 2. The profile fields; avatar hashes are computed only when new
        //    bytes are provided. The SDK merges them onto the on-platform
        //    document, so unset fields (avatar included) are retained.
        let fields = profile_fields(input)?;

        // 3. The signing key is chosen from the identity as the wallet holds it.
        // The returned profile overwrites the local cache, so it must
        // reflect the merged on-platform state, not the partial input.
        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (dashpay_contract, fields) = (&dashpay_contract, &fields);
        let (merged, owner_balance, metadata) = signer
            .sign_with_a_usable_key(
                || self.profile_signing_key_now(identity_id, dashpay_contract.id(), signer),
                |signing_key| async move {
                    self.sdk
                        .update_profile_with_owner_balance_and_metadata(
                            dashpay_contract,
                            *identity_id,
                            fields.clone(),
                            &signing_key,
                            signer,
                        )
                        .await
                        .map_err(PlatformWalletError::Sdk)
                },
            )
            .await?;

        Ok(self
            .record_own_profile_write(identity_id, &merged, owner_balance, metadata)
            .await)
    }

    /// The DashPay contract a profile write of `input` is built and judged
    /// against, once `input` sets no address the connected network would not
    /// take ([`Self::validate_payment_address_update`]).
    ///
    /// A write that sets an address uses the contract just fetched from the
    /// connected network, so the SDK refuses, before signing, what the rules
    /// of that network refuse: from DashPay v4 (protocol version 16) a P2PKH
    /// or P2SH Platform address the profile does not already hold. Any other
    /// write uses the bundled contract (process-wide cache, no round trip):
    /// a write that sets no address breaks no rule of a newer contract that
    /// an older network would let pass.
    async fn profile_write_contract(
        &self,
        input: &ProfileUpdate,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        match self.validate_payment_address_update(input).await? {
            Some(network_contract) => Ok(network_contract),
            None => super::dashpay_contract(),
        }
    }

    /// The key a profile write of `identity_id` is signed with
    /// ([`required_profile_signing_key`]), chosen from the identity as the
    /// wallet holds it now: each attempt of a write reads it again, so a key
    /// disabled while the host was signing is not chosen for the next. The
    /// wallet manager lock is released before `signer` is asked.
    async fn profile_signing_key_now(
        &self,
        identity_id: &Identifier,
        dashpay_contract_id: Identifier,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            managed.identity.clone()
        };
        required_profile_signing_key(
            &identity,
            dashpay_contract_id,
            signer,
            &self.sdk.stopped_key_types(),
        )
    }

    /// Keep what a confirmed profile write of an own identity proved: the
    /// owner's balance its proof carries, as every proven document write
    /// keeps it, and the profile document, cached in the same sanitized form
    /// the sync path caches and returned.
    pub(super) async fn record_own_profile_write(
        &self,
        identity_id: &Identifier,
        document: &Document,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) -> DashPayProfile {
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;
        let profile = cacheable_profile(document.properties());
        let mut wm = self.wallet_manager.write().await;
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                managed.set_dashpay_profile(profile.clone(), &self.persister);
            }
        }
        profile.unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Profile-field helpers
// ---------------------------------------------------------------------------

/// The SDK profile fields for a [`ProfileUpdate`]. The avatar hash and dHash
/// fingerprint are computed only when new avatar bytes are provided, and the
/// change to the Platform address becomes a change to each of the two
/// properties that can hold one ([`platform_address_updates`]).
fn profile_fields(input: ProfileUpdate) -> Result<ProfileFields, PlatformWalletError> {
    let (platform_payment_address, post_quantum_platform_payment_address) =
        platform_address_updates(input.platform_payment_address);
    let (avatar_hash, avatar_fingerprint) = if let Some(bytes) = &input.avatar_bytes {
        let hash = calculate_avatar_hash(bytes);
        let fingerprint =
            calculate_dhash_fingerprint(bytes).map_err(PlatformWalletError::InvalidIdentityData)?;
        (Some(hash), Some(fingerprint))
    } else {
        (None, None)
    };
    Ok(ProfileFields {
        display_name: input.display_name,
        public_message: input.public_message,
        avatar_url: input.avatar_url,
        avatar_hash,
        avatar_fingerprint,
        core_payment_address: input.core_payment_address,
        platform_payment_address,
        shielded_address: input.shielded_address,
        post_quantum_platform_payment_address,
    })
}

/// Each payment address change of `input`, with the address it changes.
fn payment_address_updates(
    input: &ProfileUpdate,
) -> [(ProfilePaymentAddressKind, &PaymentAddressUpdate); 3] {
    [
        (ProfilePaymentAddressKind::Core, &input.core_payment_address),
        (
            ProfilePaymentAddressKind::Platform,
            &input.platform_payment_address,
        ),
        (ProfilePaymentAddressKind::Shielded, &input.shielded_address),
    ]
}

/// Parse a profile document's property map into a [`DashPayProfile`].
/// Empty strings are normalized to `None`. `avatarHash`/`avatarFingerprint`
/// are read via `as_bytes_slice` so both `Bytes` and the sized `Bytes32`
/// representation round-trip.
fn profile_from_properties(props: &std::collections::BTreeMap<String, Value>) -> DashPayProfile {
    let text = |key: &str| {
        props
            .get(key)
            .and_then(|v: &Value| v.as_str().map(ToString::to_string))
            .filter(|s| !s.is_empty())
    };
    // `publicMessage` from the contract is the bio/about-me field.
    let public_message = text("publicMessage");
    let avatar_hash = props
        .get("avatarHash")
        .and_then(|v: &Value| v.as_bytes_slice().ok())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok());
    let avatar_fingerprint = props
        .get("avatarFingerprint")
        .and_then(|v: &Value| v.as_bytes_slice().ok())
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok());
    let address = |property: &str| props.get(property).and_then(|v| v.as_bytes_slice().ok());

    normalize_persisted_profile(DashPayProfile {
        display_name: text("displayName"),
        bio: public_message.clone(),
        avatar_url: text("avatarUrl"),
        avatar_hash,
        avatar_fingerprint,
        public_message,
        // The raw bytes only: `normalize_persisted_profile` is the one place
        // that decides whether they are an address. The Platform address is
        // the one of the profile's two that it publishes for payment.
        core_payment_address: address("corePaymentAddress").map(<[u8]>::to_vec),
        platform_payment_address: published_platform_address(
            address(POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS),
            address(PLATFORM_PAYMENT_ADDRESS),
        ),
        shielded_address: address("shieldedAddress").map(<[u8]>::to_vec),
    })
}

// ---------------------------------------------------------------------------
// Contact-profile sync
// ---------------------------------------------------------------------------

/// Max length of a DashPay `avatarUrl` (DIP-15). Longer is rejected.
const MAX_AVATAR_URL_LEN: usize = 2048;
/// Re-fetch / re-check window for a cached contact profile: a present
/// profile is refreshed and a confirmed-absent one re-checked at most once
/// per window, so a contact's rename shows within about a window plus one
/// DashPay sweep interval.
const CONTACT_PROFILE_REFRESH_MS: u64 = 60_000;

/// An `avatarUrl` is cached only if it is a bounded `https://` URL. An
/// attacker-controlled `http:` / `file:` / `javascript:` / oversized URL is
/// dropped before it can reach the persistent cache and the UI's image loader
/// (SSRF / tracking-pixel vector).
fn is_valid_avatar_url(url: &str) -> bool {
    !url.is_empty() && url.len() <= MAX_AVATAR_URL_LEN && url.starts_with("https://")
}

/// Whether a contact id should be (re)fetched this sweep: never-checked ids
/// always, otherwise only past the refresh window, for present and
/// confirmed-absent entries alike. The window is measured both ways: a check
/// stamped a window or more in the future (the clock moved back since) is
/// due too, or the contact would freeze until the clock caught up with it,
/// while a small step back keeps the once-per-window rate.
fn should_fetch_profile(entry: Option<&ContactProfileEntry>, now_ms: u64) -> bool {
    match entry {
        None => true,
        Some(e) => now_ms.abs_diff(e.checked_at_ms) >= CONTACT_PROFILE_REFRESH_MS,
    }
}

/// Take a fetched profile proved at `height`, received at `now_ms`, into the
/// cache through [`apply_fetched_profile`], unless the cached entry came from
/// a higher proof: a node one block behind must not revert a newer profile.
/// A refused answer is still a check, so it stamps `checked_at_ms` and the
/// contact waits a full window; the cached profile and its height stay.
/// Returns whether the cached profile changed.
fn take_fetched_profile(
    cache: &mut std::collections::BTreeMap<Identifier, ContactProfileEntry>,
    heights: &mut std::collections::BTreeMap<Identifier, u64>,
    contact_id: Identifier,
    fetched: Option<DashPayProfile>,
    height: u64,
    now_ms: u64,
) -> bool {
    if heights.get(&contact_id).is_some_and(|held| height < *held) {
        if let Some(entry) = cache.get_mut(&contact_id) {
            entry.checked_at_ms = now_ms;
        }
        tracing::debug!(
            contact = %contact_id,
            height,
            "Ignoring a contact profile proved below the cached one"
        );
        return false;
    }
    heights.insert(contact_id, height);
    apply_fetched_profile(cache, contact_id, fetched, now_ms)
}

/// Apply a freshly-fetched profile (`Some`) or confirmed-absent result
/// (`None`) to the cache with **full-replace** semantics (NOT a field merge —
/// a contact who removed a field must lose it), returning whether the stored
/// profile changed so the caller persists only on change. `checked_at_ms` is
/// always refreshed; a pure timestamp bump is not a change.
fn apply_fetched_profile(
    cache: &mut std::collections::BTreeMap<Identifier, ContactProfileEntry>,
    contact_id: Identifier,
    fetched: Option<DashPayProfile>,
    now_ms: u64,
) -> bool {
    let changed = cache.get(&contact_id).map(|e| &e.profile) != Some(&fetched);
    cache.insert(
        contact_id,
        ContactProfileEntry {
            profile: fetched,
            checked_at_ms: now_ms,
        },
    );
    changed
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch and cache **contact** profiles — established contacts + pending
    /// incoming-request senders — so the UI can show their name/avatar.
    ///
    /// Like Android's `updateContactProfiles`, it iterates the full contact
    /// set every sweep (so a contact established before this shipped is
    /// backfilled, and a dropped fetch is retried next sweep), but fetches a
    /// contact only once per `CONTACT_PROFILE_REFRESH_MS` where Android
    /// fetches every 15 s pass. It fetches per owner with failure isolation
    /// and writes the per-owner cache with full-replace + persist-on-change. Contacts that
    /// are themselves managed identities are skipped (their own
    /// `dashpay_profile` is authoritative). Display-only: a failure never
    /// aborts the sweep. Returns the number of cache entries changed.
    ///
    /// Fetching contacts' profiles is an accepted privacy cost: the
    /// `$ownerId In [...]` query shows a DAPI node the contact set it names,
    /// once per refresh window. For public contact requests the node serving
    /// our `toUserId == me` query sees that set already; contacts made through
    /// private requests are not visible there and are exposed by this query
    /// alone.
    ///
    /// Each contact is refetched once per `CONTACT_PROFILE_REFRESH_MS`: one
    /// `$ownerId In [...]` query per owner and batch of up to 100 contacts. An
    /// `$updatedAt` filter on the `[$ownerId, $updatedAt]` index could be
    /// proven in one query too, but a profile missing from a filtered answer
    /// may be unchanged or deleted, so the full lookup, which proves absence,
    /// is used.
    ///
    /// A restored entry is due unless it was checked within the window, so
    /// the first sweep after a relaunch normally refetches every contact. The
    /// restore makes names show before that sweep, and is the baseline the
    /// sweep compares its answers to, so an unchanged profile is not stored.
    ///
    /// A changed cache is stored as a full snapshot and must be confirmed
    /// durable: until it is, every sweep stores a fresh snapshot again,
    /// changed or not, since a refused store may still have been written in
    /// part, and an accepted one may still be lost by its flush.
    ///
    /// One sweep runs at a time per wallet: a call made while another is
    /// running waits for it, then plans from the check times it left, so an
    /// earlier sweep's answers never land after a later one's and move a
    /// check time back.
    pub async fn sync_contact_profiles(&self) -> Result<u32, PlatformWalletError> {
        let _turn = self.contact_profile_sync_turn.lock().await;
        let now_ms = crate::util::now_ms();
        let dashpay_contract = super::dashpay_contract()?;

        // 1. Under a read guard: per owner, the contact ids due this sweep
        //    (established ∪ pending senders, minus own identities, minus those
        //    checked within the window), and whether any owner still owes a
        //    durable store.
        let (plan, unsettled): (Vec<(Identifier, Vec<Identifier>)>, bool) = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
                return Ok(0);
            };
            let own: std::collections::BTreeSet<Identifier> = info
                .identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect();

            let plan = own
                .iter()
                .filter_map(|owner_id| {
                    let managed = info.identity_manager.managed_identity(owner_id)?;
                    let mut targets: std::collections::BTreeSet<Identifier> = managed
                        .dashpay()
                        .established_contacts()
                        .keys()
                        .copied()
                        .collect();
                    targets.extend(
                        managed
                            .dashpay()
                            .incoming_contact_requests()
                            .keys()
                            .copied(),
                    );
                    let to_fetch: Vec<Identifier> = targets
                        .into_iter()
                        .filter(|id| !own.contains(id))
                        .filter(|id| {
                            should_fetch_profile(managed.dashpay().contact_profiles.get(id), now_ms)
                        })
                        .collect();
                    (!to_fetch.is_empty()).then_some((*owner_id, to_fetch))
                })
                .collect();
            let unsettled = own.iter().any(|owner_id| {
                info.identity_manager
                    .managed_identity(owner_id)
                    .is_some_and(|managed| managed.dashpay().contact_profiles_unsettled)
            });
            (plan, unsettled)
        };

        if plan.is_empty() && !unsettled {
            return Ok(0);
        }

        // 2. Fetch (no guard held). Per owner: one call; a failure logs and
        //    continues so the other owners still land. Every requested id is
        //    answered, `None` when confirmed-absent (the negative cache), with
        //    the height of its proof, and stamped with the time it arrived, so
        //    a slow sweep does not date a later owner's check back to planning.
        let mut results: Vec<(Identifier, Vec<FetchedContactProfile>, u64)> = Vec::new();
        for (owner_id, to_fetch) in plan {
            match self
                .fetch_profiles_with_heights(&dashpay_contract, &to_fetch)
                .await
            {
                Ok(fetched) => results.push((owner_id, fetched, crate::util::now_ms())),
                Err(e) => {
                    tracing::warn!(
                        owner = %owner_id,
                        error = %e,
                        "Failed to fetch the contact profiles; will retry next sweep"
                    );
                }
            }
        }

        // 3. Under the write guard: full-replace, refusing older proofs; then
        //    a durable store for every owner whose cache is not yet settled.
        let mut written = 0u32;
        {
            let mut wm = self.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return Ok(0);
            };
            for (owner_id, fetched, received_ms) in results {
                let Some(managed) = info.identity_manager.managed_identity_mut(&owner_id) else {
                    continue;
                };
                let (cache, heights, unsettled) = managed.dashpay_contact_profile_sync_mut();
                for (contact_id, profile, height) in fetched {
                    if take_fetched_profile(
                        cache,
                        heights,
                        contact_id,
                        profile,
                        height,
                        received_ms,
                    ) {
                        *unsettled = true;
                        written += 1;
                    }
                }
            }
            let owners: Vec<Identifier> = info
                .identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect();
            for owner_id in owners {
                let Some(managed) = info.identity_manager.managed_identity_mut(&owner_id) else {
                    continue;
                };
                if !managed.dashpay().contact_profiles_unsettled {
                    continue;
                }
                match self
                    .persister
                    .store_durably(managed.snapshot_changeset().into())
                {
                    Ok(()) => *managed.dashpay_contact_profile_sync_mut().2 = false,
                    Err(e) => tracing::warn!(
                        owner = %owner_id,
                        error = %e,
                        "Contact profiles not stored durably; will store them again next sweep"
                    ),
                }
            }
        }

        Ok(written)
    }

    /// The shielded address `identity_id`'s profile publishes on Platform
    /// now, fetched with proof: `None` when the identity has no profile, or
    /// its profile carries no valid `shieldedAddress`
    /// ([`validated_shielded_address`]). Reads nothing from, and writes
    /// nothing to, the local profile caches.
    #[cfg(feature = "shielded")]
    pub(crate) async fn published_shielded_address(
        &self,
        identity_id: &Identifier,
    ) -> Result<Option<[u8; 43]>, PlatformWalletError> {
        let dashpay_contract = super::dashpay_contract()?;
        Ok(self
            .fetch_profiles(&dashpay_contract, &[*identity_id])
            .await?
            .remove(identity_id)
            .flatten()
            .and_then(|profile| profile.shielded_address)
            .and_then(|address| validated_shielded_address(&address)))
    }

    /// Fetch profiles through [`Sdk::get_profiles`](dash_sdk::Sdk::get_profiles),
    /// returning the present profiles keyed by owner id (absent ids are simply
    /// missing). The `profile` `ownerId` index is unique, so the set lookup
    /// needs no pagination (≤1 profile per owner).
    async fn fetch_profiles(
        &self,
        dashpay_contract: &Arc<dpp::data_contract::DataContract>,
        owner_ids: &[Identifier],
    ) -> Result<std::collections::BTreeMap<Identifier, Option<DashPayProfile>>, PlatformWalletError>
    {
        let docs = self
            .sdk
            .get_profiles(dashpay_contract, owner_ids)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        Ok(docs
            .into_iter()
            .map(|(owner, doc)| (owner, cacheable_profile(doc.properties())))
            .collect())
    }

    /// Fetch the profiles of `owner_ids` through
    /// [`Sdk::get_profiles_with_heights`](dash_sdk::Sdk::get_profiles_with_heights):
    /// every id answered, `None` when it has no (cacheable) profile, with the
    /// height of the proof that answered for it.
    async fn fetch_profiles_with_heights(
        &self,
        dashpay_contract: &Arc<dpp::data_contract::DataContract>,
        owner_ids: &[Identifier],
    ) -> Result<Vec<FetchedContactProfile>, PlatformWalletError> {
        let answers = self
            .sdk
            .get_profiles_with_heights(dashpay_contract, owner_ids)
            .await
            .map_err(PlatformWalletError::Sdk)?;
        Ok(answers
            .into_iter()
            .map(|(owner, (doc, height))| {
                let profile = doc.and_then(|doc| cacheable_profile(doc.properties()));
                (owner, profile, height)
            })
            .collect())
    }
}

/// A contact's fetched profile (`None` when confirmed-absent) and the height
/// of the proof that answered for it.
type FetchedContactProfile = (Identifier, Option<DashPayProfile>, u64);

/// Parse a profile document into the form the cache stores, for every path
/// that caches one. An untrusted avatar URL is dropped rather than cached. A
/// doc that parses to no populated field is `None` (confirmed-absent, the
/// negative cache), not a cached-present empty profile, and is re-checked
/// like any entry (see `should_fetch_profile`).
fn cacheable_profile(props: &std::collections::BTreeMap<String, Value>) -> Option<DashPayProfile> {
    let mut profile = profile_from_properties(props);
    if profile
        .avatar_url
        .as_deref()
        .is_some_and(|u| !is_valid_avatar_url(u))
    {
        profile.avatar_url = None;
    }
    (profile != DashPayProfile::default()).then_some(profile)
}

#[cfg(test)]
mod tests;

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Which payment addresses a profile write may set on the connected
    /// network: the fields the network's DashPay `profile` type has, and the
    /// shielded address only in a build with shielded support. Fetches the
    /// DashPay contract from the network, because the bundled latest schema
    /// does not prove the network has activated it.
    pub async fn payment_address_support(
        &self,
    ) -> Result<ProfilePaymentAddressSupport, PlatformWalletError> {
        let contract = self.network_dashpay_contract().await?;
        let profile = profile_type(&contract)?;
        // A kind can be set when the network has a property that holds it.
        let has = |kind: ProfilePaymentAddressKind| {
            kind.property_names()
                .iter()
                .any(|property| profile.properties().contains_key(*property))
        };
        Ok(ProfilePaymentAddressSupport {
            core: has(ProfilePaymentAddressKind::Core),
            platform: has(ProfilePaymentAddressKind::Platform),
            // The shielded address also needs a build that can publish it.
            shielded: has(ProfilePaymentAddressKind::Shielded) && cfg!(feature = "shielded"),
        })
    }

    /// The DashPay contract of the connected network, fetched from it: the
    /// bundled latest contract does not prove the network has activated it.
    async fn network_dashpay_contract(&self) -> Result<DataContract, PlatformWalletError> {
        DataContract::fetch(&self.sdk, SystemDataContract::Dashpay.id())
            .await?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "DashPay contract is not available".to_string(),
                )
            })
    }

    /// Refuse an update that sets a payment address the network would not
    /// take: bytes that are not an address of the field's kind, or an address
    /// whose property the DashPay contract on the connected network does not
    /// have yet (a post-quantum Platform address before protocol version 16).
    /// Returns that network's contract, which the write is then judged
    /// against. An update that sets none is not checked and returns `None`,
    /// so an address can be removed (and the other fields written) before the
    /// network has the fields.
    async fn validate_payment_address_update(
        &self,
        input: &ProfileUpdate,
    ) -> Result<Option<Arc<DataContract>>, PlatformWalletError> {
        let updates = payment_address_updates(input);
        if updates
            .iter()
            .all(|(_, patch)| !matches!(patch, PaymentAddressUpdate::Set(_)))
        {
            return Ok(None);
        }
        for (kind, patch) in updates {
            if let PaymentAddressUpdate::Set(bytes) = patch {
                let valid = match kind {
                    ProfilePaymentAddressKind::Core => valid_transparent_payment_address(bytes),
                    ProfilePaymentAddressKind::Platform => valid_platform_payment_address(bytes),
                    ProfilePaymentAddressKind::Shielded => {
                        validated_shielded_address(bytes).is_some()
                    }
                };
                if !valid {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Invalid or unsupported {}",
                        kind.property_name_of(bytes)
                    )));
                }
            }
        }
        let contract = self.network_dashpay_contract().await?;
        let profile = profile_type(&contract)?;
        for (kind, patch) in updates {
            if let PaymentAddressUpdate::Set(bytes) = patch {
                let property = kind.property_name_of(bytes);
                if !profile.properties().contains_key(property) {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "The connected network does not support {property} yet"
                    )));
                }
            }
        }
        Ok(Some(Arc::new(contract)))
    }
}

/// The `profile` document type of the DashPay `contract`.
fn profile_type(contract: &DataContract) -> Result<DocumentTypeRef<'_>, PlatformWalletError> {
    contract
        .document_type_for_name("profile")
        .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
}

#[cfg(test)]
mod address_patch_tests;
