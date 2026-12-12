//! DashPay profile sync + create/update.

use std::sync::Arc;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
#[cfg(test)]
use dpp::identity::identity_public_key::Purpose;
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
/// per window, so a contact's rename shows within about a minute.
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
    /// backfilled, and a dropped fetch self-heals next sweep), but fetches a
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
/// negative cache), not a cached-present empty profile — so self-heal keeps
/// it honest.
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
mod tests {
    use super::super::signing_key::tests::KeyFilter;
    use super::*;
    use dpp::identity::KeyType;
    use std::collections::BTreeMap;

    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::version::PlatformVersion;

    fn profile_key(key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            key_type,
            data: vec![1; key_type.default_size()].into(),
            ..Default::default()
        }
    }

    fn identity_with_key(key: IdentityPublicKeyV0) -> Identity {
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        identity.add_public_key(key.into());
        identity
    }

    /// A profile create and a profile update pass over a key whose stored private key is
    /// not the key's, and send one transition, signed with the next key: see
    /// `assert_sent_once_with_the_next_key`.
    #[tokio::test]
    async fn should_send_a_profile_write_once_signed_with_the_next_key() {
        use super::super::signing_key::tests::{
            assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
        };
        use crate::wallet::persister::NoPlatformPersistence;
        use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
        use dash_sdk::platform::DocumentQuery;
        use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
        use dpp::document::DocumentV0;

        let owner = Identifier::default();
        let contract = super::super::dashpay_contract().unwrap();
        let sdk_answering_the_nonce = || async {
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(key_wallet::Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    (owner, contract.id()),
                    Some(IdentityContractNonceFetcher(3)),
                )
                .await
                .expect("expects the nonce read");
            sdk
        };
        let named = || ProfileUpdate {
            display_name: Some("Alice".to_string()),
            ..Default::default()
        };

        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_nonce().await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(&owner, named(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", error));

        let query = DocumentQuery::new(Arc::clone(&contract), "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let stored = Document::V0(DocumentV0 {
            id: Identifier::from([0x62; 32]),
            owner_id: owner,
            revision: Some(1),
            properties: [("displayName".into(), Value::Text("Al".to_string()))].into(),
            ..Default::default()
        });
        let mut sdk = sdk_answering_the_nonce().await;
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(stored.id(), Some(stored))].into()),
            )
            .await
            .expect("expects the profile read");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let error = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(&owner, named(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", error));
    }

    /// The case of the issue, through the wallet: once the SDK has read that the switch of
    /// ECDSA_SECP256K1 stops it, a profile write of an identity that also holds an ML_DSA_65
    /// key chooses that key; before, it chooses the ECDSA key, whose signature is smaller.
    #[tokio::test]
    async fn should_choose_a_profile_key_of_a_type_no_emergency_switch_stops() {
        use super::super::signing_key::tests::{sdk_stopping, wallet_with_identity_on};
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;

        let identity = || {
            let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
            for (id, key_type) in [(1, KeyType::ECDSA_SECP256K1), (2, KeyType::ML_DSA_65)] {
                identity.add_public_key(
                    IdentityPublicKeyV0 {
                        id,
                        ..profile_key(key_type, SecurityLevel::HIGH)
                    }
                    .into(),
                );
            }
            identity
        };
        let chosen = |sdk: dash_sdk::Sdk| async move {
            let wallet = wallet_with_identity_on(sdk, identity()).await;
            wallet
                .identity()
                .dashpay()
                .profile_signing_key_now(
                    &Identifier::default(),
                    Identifier::from(DASHPAY),
                    &KeyFilter(|_| true),
                )
                .await
                .map(|key| key.id())
        };

        let no_switch = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        assert_eq!(chosen(no_switch).await.unwrap(), 1);
        assert_eq!(
            chosen(sdk_stopping(KeyType::ECDSA_SECP256K1).await)
                .await
                .unwrap(),
            2
        );
    }

    /// Each attempt of a profile write chooses its key from the identity as the wallet holds
    /// it then. Key 2 is disabled while the host refuses key 1, so the write goes on with
    /// key 3, not with the key a copy taken before signing would still offer.
    #[tokio::test]
    async fn should_not_choose_a_profile_key_disabled_while_the_host_was_signing() {
        use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        let owner = Identifier::default();
        let contract = super::super::dashpay_contract().unwrap();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(key_wallet::Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(
                &owner,
                ProfileUpdate {
                    display_name: Some("Alice".to_string()),
                    ..Default::default()
                },
                &signer,
            )
            .await
            .unwrap_err();

        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
        assert!(
            format!("{error:?}").contains("BroadcastStateTransitionRequest"),
            "{error:?}"
        );
    }

    const DASHPAY: [u8; 32] = [0xDA; 32];

    fn pick(identity: &Identity) -> Option<&IdentityPublicKey> {
        profile_signing_key(
            identity,
            Identifier::from(DASHPAY),
            &KeyFilter(|_| true),
            &StoppedKeyTypes::none(),
        )
        .unwrap()
    }

    #[test]
    fn should_reject_a_key_bound_to_another_contract() {
        use dpp::identity::identity_public_key::contract_bounds::ContractBounds;

        let mut elsewhere = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
        elsewhere.contract_bounds = Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        });
        assert!(pick(&identity_with_key(elsewhere)).is_none());

        let mut dashpay = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
        dashpay.contract_bounds = Some(ContractBounds::SingleContractDocumentType {
            id: Identifier::from(DASHPAY),
            document_type_name: "profile".to_string(),
        });
        assert!(pick(&identity_with_key(dashpay)).is_some());
    }

    #[test]
    fn should_select_high_and_critical_ecdsa_profile_keys() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
            for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                let identity = identity_with_key(profile_key(key_type, level));
                assert!(pick(&identity).is_some(), "{key_type:?}/{level:?}");
            }
        }
    }

    #[test]
    fn should_reject_ineligible_profile_keys() {
        let empty = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        assert!(pick(&empty).is_none());
        for key_type in [
            KeyType::BLS12_381,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
        ] {
            assert!(pick(&identity_with_key(profile_key(
                key_type,
                SecurityLevel::HIGH
            )))
            .is_none());
        }
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
            for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
                assert!(pick(&identity_with_key(profile_key(key_type, level))).is_none());
            }
            let mut key = profile_key(key_type, SecurityLevel::HIGH);
            key.disabled_at = Some(1);
            assert!(pick(&identity_with_key(key)).is_none());
            let mut key = profile_key(key_type, SecurityLevel::CRITICAL);
            key.purpose = Purpose::TRANSFER;
            assert!(pick(&identity_with_key(key)).is_none());
        }
    }

    #[test]
    fn should_select_high_hash160_from_reported_identity_layout() {
        let mut identity =
            identity_with_key(profile_key(KeyType::ECDSA_HASH160, SecurityLevel::HIGH));
        let mut master = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::MASTER);
        master.id = 0;
        identity.add_public_key(master.into());
        let mut transfer = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
        transfer.id = 2;
        transfer.purpose = Purpose::TRANSFER;
        identity.add_public_key(transfer.into());
        assert_eq!(pick(&identity), identity.public_keys().get(&1));
    }

    /// The parsed profile reflects every field of a full property map; the
    /// `publicMessage` is both the bio and the public message, and an
    /// `avatarHash` stored as the sized `Bytes32` round-trips.
    #[test]
    fn should_read_every_profile_field_from_properties() {
        let mut props = BTreeMap::new();
        props.insert("displayName".to_string(), Value::Text("Alice".into()));
        props.insert("publicMessage".to_string(), Value::Text("hello".into()));
        props.insert(
            "avatarUrl".to_string(),
            Value::Text("https://x/a.png".into()),
        );
        props.insert("avatarHash".to_string(), Value::Bytes32([7u8; 32]));
        props.insert(
            "avatarFingerprint".to_string(),
            Value::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]),
        );

        let prof = profile_from_properties(&props);
        assert_eq!(prof.display_name.as_deref(), Some("Alice"));
        assert_eq!(prof.public_message.as_deref(), Some("hello"));
        assert_eq!(prof.bio.as_deref(), Some("hello"));
        assert_eq!(prof.avatar_url.as_deref(), Some("https://x/a.png"));
        assert_eq!(prof.avatar_hash, Some([7u8; 32]));
        assert_eq!(prof.avatar_fingerprint, Some([1, 2, 3, 4, 5, 6, 7, 8]));
    }

    /// Every cached profile, own or contact, is sanitized the same way: a
    /// non-https avatar URL is dropped while the other fields stay, and a
    /// document with no populated field is not cached as a profile.
    #[test]
    fn should_cache_a_profile_without_an_untrusted_avatar_url() {
        let mut props = BTreeMap::new();
        props.insert("displayName".to_string(), Value::Text("Alice".into()));
        props.insert(
            "avatarUrl".to_string(),
            Value::Text("http://example.com/a.png".into()),
        );

        let cached = cacheable_profile(&props).expect("display name keeps it present");
        assert_eq!(cached.display_name.as_deref(), Some("Alice"));
        assert_eq!(cached.avatar_url, None);

        props.insert(
            "avatarUrl".to_string(),
            Value::Text("https://example.com/a.png".into()),
        );
        let cached = cacheable_profile(&props).unwrap();
        assert_eq!(
            cached.avatar_url.as_deref(),
            Some("https://example.com/a.png")
        );

        assert_eq!(cacheable_profile(&BTreeMap::new()), None);
    }

    // --- contact-profile sync helpers ---

    /// Only bounded `https://` avatar URLs are cached — `http:`, scheme
    /// tricks, oversized, and empty are rejected (SSRF / tracking-pixel).
    #[test]
    fn avatar_url_validation_allows_only_bounded_https() {
        assert!(is_valid_avatar_url("https://example.com/a.png"));
        assert!(!is_valid_avatar_url("http://example.com/a.png"));
        assert!(!is_valid_avatar_url("javascript:alert(1)"));
        assert!(!is_valid_avatar_url("file:///etc/passwd"));
        assert!(!is_valid_avatar_url(""));
        let too_long = format!("https://x/{}", "a".repeat(MAX_AVATAR_URL_LEN));
        assert!(!is_valid_avatar_url(&too_long));
    }

    /// A never-checked id is fetched; one checked within the window is
    /// skipped; one checked a full window ago is re-fetched. Holds for both a
    /// present and a confirmed-absent (negative-cache) entry.
    #[test]
    fn should_fetch_a_contact_profile_once_per_window() {
        let now = 10 * CONTACT_PROFILE_REFRESH_MS;
        assert_eq!(CONTACT_PROFILE_REFRESH_MS, 60_000);
        assert!(should_fetch_profile(None, now), "never-checked => fetch");

        for profile in [Some(DashPayProfile::default()), None] {
            let recent = ContactProfileEntry {
                profile: profile.clone(),
                checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS + 1,
            };
            assert!(
                !should_fetch_profile(Some(&recent), now),
                "within the window => skip"
            );
            let stale = ContactProfileEntry {
                profile,
                checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS,
            };
            assert!(
                should_fetch_profile(Some(&stale), now),
                "a window ago => re-fetch"
            );
            let just_ahead = ContactProfileEntry {
                profile: stale.profile.clone(),
                checked_at_ms: now + 1,
            };
            assert!(
                !should_fetch_profile(Some(&just_ahead), now),
                "a small step back => still within the window"
            );
            let far_ahead = ContactProfileEntry {
                profile: stale.profile.clone(),
                checked_at_ms: now + CONTACT_PROFILE_REFRESH_MS,
            };
            assert!(
                should_fetch_profile(Some(&far_ahead), now),
                "stamped a window ahead => re-fetch"
            );
        }
    }

    /// A profile proved below the cached one is refused, a confirmed absence
    /// included, yet still stamps the check time; one proved at the same or a
    /// higher height is taken.
    #[test]
    fn should_refuse_a_contact_profile_proved_below_the_cached_one() {
        let id = Identifier::from([0xC2; 32]);
        let named = |name: &str| {
            Some(DashPayProfile {
                display_name: Some(name.into()),
                ..Default::default()
            })
        };
        let mut cache = BTreeMap::new();
        let mut heights = BTreeMap::new();

        assert!(take_fetched_profile(
            &mut cache,
            &mut heights,
            id,
            named("Bobby"),
            10,
            1
        ));
        assert!(!take_fetched_profile(
            &mut cache,
            &mut heights,
            id,
            named("Bob"),
            9,
            2
        ));
        assert!(!take_fetched_profile(
            &mut cache,
            &mut heights,
            id,
            None,
            9,
            3
        ));
        assert_eq!(cache[&id].profile, named("Bobby"));
        assert_eq!(cache[&id].checked_at_ms, 3, "a refused answer is a check");
        assert_eq!(heights[&id], 10);

        assert!(take_fetched_profile(
            &mut cache,
            &mut heights,
            id,
            named("Rob"),
            10,
            4
        ));
        assert!(take_fetched_profile(
            &mut cache,
            &mut heights,
            id,
            None,
            11,
            5
        ));
        assert_eq!(cache[&id].profile, None);
        assert_eq!(heights[&id], 11);
    }

    /// A wallet owning one identity with one established contact whose
    /// cached profile is `cached` (proved at `cached_height`, when known),
    /// on a mock SDK whose profile query for the contact answers "Bobby" at
    /// height `answer_height`, over a recording persister.
    struct ContactSweep {
        wallet: crate::PlatformWallet,
        wm: Arc<
            tokio::sync::RwLock<
                key_wallet_manager::WalletManager<
                    crate::wallet::platform_wallet::PlatformWalletInfo,
                >,
            >,
        >,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        owner: Identifier,
        contact: Identifier,
        recording: Arc<crate::test_support::RecordingPersister>,
    }

    fn named(name: &str) -> DashPayProfile {
        DashPayProfile {
            display_name: Some(name.into()),
            ..Default::default()
        }
    }

    impl ContactSweep {
        async fn new(
            cached: ContactProfileEntry,
            cached_height: Option<u64>,
            answer_height: u64,
        ) -> Self {
            use crate::test_support::RecordingPersister;
            use crate::wallet::identity::{ContactRequest, EstablishedContact};
            use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
            use dash_sdk::{platform::DocumentQuery, query_types::Documents};
            use dpp::document::DocumentV0;
            use dpp::identity::IdentityV0;

            let owner = Identifier::from([0x71; 32]);
            let contact = Identifier::from([0x72; 32]);
            let query = DocumentQuery::new(super::super::dashpay_contract().unwrap(), "profile")
                .unwrap()
                .with_where(WhereClause {
                    field: "$ownerId".into(),
                    operator: WhereOperator::In,
                    value: Value::Array(vec![contact.into()]),
                })
                .with_order_by(OrderClause {
                    field: "$ownerId".into(),
                    ascending: true,
                })
                .with_limit(100);
            let renamed = Document::V0(DocumentV0 {
                id: Identifier::from([0x73; 32]),
                owner_id: contact,
                revision: Some(2),
                properties: [("displayName".into(), Value::Text("Bobby".into()))].into(),
                ..Default::default()
            });
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(key_wallet::Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(
                    query,
                    Some([(renamed.id(), Some(renamed))].into()),
                )
                .await
                .unwrap()
                .set_response_height(answer_height);

            let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
                key_wallet::account::StandardAccountType::BIP44Account,
            )
            .await;
            let recording = Arc::new(RecordingPersister::new());
            let persister: Arc<dyn crate::changeset::PlatformWalletPersistence> = recording.clone();
            {
                let mut guard = wm.write().await;
                let manager = &mut guard
                    .get_wallet_info_mut(&wallet_id)
                    .unwrap()
                    .identity_manager;
                manager
                    .add_identity(
                        Identity::V0(IdentityV0 {
                            id: owner,
                            public_keys: Default::default(),
                            balance: 0,
                            revision: 0,
                        }),
                        0,
                        wallet_id,
                        &crate::wallet::persister::WalletPersister::new(
                            wallet_id,
                            persister.clone(),
                        ),
                    )
                    .unwrap();
                let managed = manager.managed_identity_mut(&owner).unwrap();
                let request = |sender, recipient| {
                    ContactRequest::new(sender, recipient, 0, 0, 0, vec![7u8; 96], 100, 1)
                };
                managed.add_established_contact(EstablishedContact::new(
                    contact,
                    request(owner, contact),
                    request(contact, owner),
                ));
                let (cache, heights, _) = managed.dashpay_contact_profile_sync_mut();
                cache.insert(contact, cached);
                if let Some(height) = cached_height {
                    heights.insert(contact, height);
                }
            }
            let spv = Arc::new(crate::spv::SpvRuntime::new(
                wm.clone(),
                Arc::new(crate::events::PlatformEventManager::new(vec![])),
            ));
            let wallet = crate::PlatformWallet::new(
                Arc::new(sdk),
                wallet_id,
                wm.clone(),
                generation,
                Arc::new(tokio::sync::Notify::new()),
                persister,
                Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                crate::changeset::DurableCursors::default(),
            );
            Self {
                wallet,
                wm,
                wallet_id,
                owner,
                contact,
                recording,
            }
        }

        async fn sweep(&self) -> u32 {
            self.wallet
                .identity()
                .dashpay()
                .sync_contact_profiles()
                .await
                .unwrap()
        }

        /// The cached profile and whether a durable store is still owed.
        async fn cached(&self) -> (Option<DashPayProfile>, bool) {
            let manager = self.wm.read().await;
            let dashpay = manager
                .get_wallet_info(&self.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&self.owner)
                .unwrap()
                .dashpay();
            (
                dashpay.contact_profiles[&self.contact].profile.clone(),
                dashpay.contact_profiles_unsettled,
            )
        }

        /// When the cached profile was last checked.
        async fn checked_at(&self) -> u64 {
            let manager = self.wm.read().await;
            manager
                .get_wallet_info(&self.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&self.owner)
                .unwrap()
                .dashpay()
                .contact_profiles[&self.contact]
                .checked_at_ms
        }

        fn stores(&self) -> usize {
            self.recording.stored().len()
        }
    }

    fn stale(name: &str) -> ContactProfileEntry {
        ContactProfileEntry {
            profile: Some(named(name)),
            checked_at_ms: crate::util::now_ms() - CONTACT_PROFILE_REFRESH_MS,
        }
    }

    /// A contact checked within the window is not refetched; one checked a
    /// window ago is, and its rename is stored once; a sweep with nothing
    /// changed and nothing owed stores nothing.
    #[tokio::test]
    async fn should_refetch_a_contact_once_per_window_and_store_only_a_change() {
        let fresh = ContactProfileEntry {
            profile: Some(named("Bob")),
            checked_at_ms: crate::util::now_ms(),
        };
        let within = ContactSweep::new(fresh, None, 0).await;
        assert_eq!(within.sweep().await, 0, "checked within the window");
        assert_eq!(within.cached().await, (Some(named("Bob")), false));

        let due = ContactSweep::new(stale("Bob"), None, 0).await;
        let before = due.stores();
        assert_eq!(due.sweep().await, 1, "a window ago => refetched");
        assert_eq!(due.cached().await, (Some(named("Bobby")), false));
        assert_eq!(due.stores(), before + 1, "the rename is stored");
        assert_eq!(due.sweep().await, 0);
        assert_eq!(due.stores(), before + 1, "nothing changed, nothing owed");
    }

    /// A refused store, and a store whose flush fails, leave the change in
    /// memory and owed: the next sweep stores a fresh snapshot again though
    /// nothing is refetched or changed, until one is confirmed durable.
    #[tokio::test]
    async fn should_store_contact_profiles_again_until_a_store_is_durable() {
        use crate::changeset::PersistenceErrorKind;

        for fail in [
            crate::test_support::RecordingPersister::fail_next_store,
            crate::test_support::RecordingPersister::fail_next_write,
        ] {
            let sweep = ContactSweep::new(stale("Bob"), None, 0).await;
            let before = sweep.stores();
            fail(&sweep.recording, PersistenceErrorKind::Transient);
            assert_eq!(sweep.sweep().await, 1);
            assert_eq!(sweep.cached().await, (Some(named("Bobby")), true), "owed");
            assert_eq!(sweep.stores(), before + 1);

            assert_eq!(
                sweep.sweep().await,
                0,
                "nothing refetched within the window"
            );
            assert_eq!(
                sweep.cached().await,
                (Some(named("Bobby")), false),
                "settled"
            );
            assert_eq!(sweep.stores(), before + 2, "stored again");

            assert_eq!(sweep.sweep().await, 0);
            assert_eq!(sweep.stores(), before + 2, "nothing owed");
        }
    }

    /// A sweep started while another holds the wallet's turn waits for it,
    /// then plans from the check time it left: the contact is not fetched
    /// again within the window.
    #[tokio::test]
    async fn should_run_one_contact_profile_sweep_at_a_time() {
        let sweep = Arc::new(ContactSweep::new(stale("Bob"), None, 0).await);
        let turn = sweep.wallet.identity().contact_profile_sync_turn.clone();
        let held = turn.lock().await;
        let waiting = {
            let sweep = Arc::clone(&sweep);
            tokio::spawn(async move { sweep.sweep().await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "waits for the running sweep");
        assert_eq!(sweep.cached().await, (Some(named("Bob")), false));

        // The running sweep checks the contact, then gives the turn back.
        {
            let mut manager = sweep.wm.write().await;
            let managed = manager
                .get_wallet_info_mut(&sweep.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&sweep.owner)
                .unwrap();
            let (cache, _, _) = managed.dashpay_contact_profile_sync_mut();
            cache.get_mut(&sweep.contact).unwrap().checked_at_ms = crate::util::now_ms();
        }
        drop(held);
        assert_eq!(waiting.await.unwrap(), 0, "checked within the window");
        assert_eq!(sweep.cached().await, (Some(named("Bob")), false));
    }

    /// An answer proved below the cached profile's proof does not revert it,
    /// but counts as a check: the contact is not due again within the window.
    #[tokio::test]
    async fn should_keep_a_contact_profile_over_an_older_proof() {
        let sweep = ContactSweep::new(stale("Bob"), Some(10), 9).await;
        let before = sweep.stores();
        let started = crate::util::now_ms();
        assert_eq!(sweep.sweep().await, 0);
        assert_eq!(sweep.cached().await, (Some(named("Bob")), false));
        assert_eq!(sweep.stores(), before);
        assert!(
            sweep.checked_at().await >= started,
            "the refusal is stamped"
        );
    }

    /// Full-replace + persist-on-change: a new id changes; the same profile
    /// again does not (only the timestamp bumps); a different profile and a
    /// present→absent transition both change. Removed fields disappear.
    #[test]
    fn apply_fetched_profile_full_replace_and_change_detection() {
        let mut cache: BTreeMap<Identifier, ContactProfileEntry> = BTreeMap::new();
        let id = Identifier::from([0xC1; 32]);
        let with_avatar = DashPayProfile {
            display_name: Some("Bob".into()),
            avatar_url: Some("https://x/b.png".into()),
            ..Default::default()
        };

        // First write changes; checked_at recorded.
        assert!(apply_fetched_profile(
            &mut cache,
            id,
            Some(with_avatar.clone()),
            100
        ));
        assert_eq!(cache[&id].checked_at_ms, 100);

        // Identical profile again: no change, but the timestamp advances.
        assert!(!apply_fetched_profile(
            &mut cache,
            id,
            Some(with_avatar),
            200
        ));
        assert_eq!(cache[&id].checked_at_ms, 200);

        // Contact removed their avatar: full-replace drops it (a merge would
        // have kept it) — this is a change.
        let no_avatar = DashPayProfile {
            display_name: Some("Bob".into()),
            avatar_url: None,
            ..Default::default()
        };
        assert!(apply_fetched_profile(&mut cache, id, Some(no_avatar), 300));
        assert_eq!(cache[&id].profile.as_ref().unwrap().avatar_url, None);

        // Present -> confirmed-absent is a change and caches the negative.
        assert!(apply_fetched_profile(&mut cache, id, None, 400));
        assert!(cache[&id].profile.is_none());
    }
}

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
mod address_patch_tests {
    use super::*;
    use crate::{PaymentAddressUpdate, ProfileUpdate};

    /// A wallet whose SDK fetches `dashpay` as the network's DashPay contract.
    async fn wallet_on_network_with(dashpay: DataContract) -> crate::PlatformWallet {
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(SystemDataContract::Dashpay.id(), Some(dashpay))
            .await
            .unwrap();
        let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
            key_wallet::account::StandardAccountType::BIP44Account,
        )
        .await;
        let spv = Arc::new(crate::spv::SpvRuntime::new(
            wm.clone(),
            Arc::new(crate::events::PlatformEventManager::new(vec![])),
        ));
        crate::PlatformWallet::new(
            Arc::new(sdk),
            wallet_id,
            wm,
            generation,
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(crate::wallet::persister::NoPlatformPersistence),
            Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            crate::changeset::DurableCursors::default(),
        )
    }

    #[tokio::test]
    async fn should_report_no_payment_address_before_the_network_contract_has_them() {
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;
        let contract = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(13).unwrap(),
        )
        .unwrap();
        let wallet = wallet_on_network_with(contract).await;

        let support = wallet
            .identity()
            .dashpay()
            .payment_address_support()
            .await
            .unwrap();

        assert_eq!(support, ProfilePaymentAddressSupport::default());
    }

    #[tokio::test]
    async fn should_report_each_payment_address_the_network_contract_has() {
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;
        // Protocol version 14's DashPay contract (v2) is the first with the three fields.
        let contract = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(14).unwrap(),
        )
        .unwrap();
        let wallet = wallet_on_network_with(contract).await;

        let support = wallet
            .identity()
            .dashpay()
            .payment_address_support()
            .await
            .unwrap();

        assert_eq!(
            support,
            ProfilePaymentAddressSupport {
                core: true,
                platform: true,
                // The shielded address also needs a build that can publish it.
                shielded: cfg!(feature = "shielded"),
            }
        );
    }

    #[tokio::test]
    async fn should_allow_removal_without_contract_activation_but_reject_unsupported_set() {
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::version::PlatformVersion;
        let contract = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(13).unwrap(),
        )
        .unwrap();
        let wallet = wallet_on_network_with(contract).await;
        let remove = ProfileUpdate {
            display_name: Some("Alice II".into()),
            core_payment_address: PaymentAddressUpdate::Remove,
            platform_payment_address: PaymentAddressUpdate::Remove,
            shielded_address: PaymentAddressUpdate::Remove,
            ..Default::default()
        };
        wallet
            .identity()
            .dashpay()
            .validate_payment_address_update(&remove)
            .await
            .unwrap();
        let fields = profile_fields(remove).unwrap();
        assert_eq!(fields.display_name.as_deref(), Some("Alice II"));
        assert_eq!(fields.core_payment_address, PaymentAddressUpdate::Remove);
        assert_eq!(
            fields.platform_payment_address,
            PaymentAddressUpdate::Remove
        );
        assert_eq!(fields.shielded_address, PaymentAddressUpdate::Remove);
        // Removal must not bypass activation checks on a simultaneously set field.
        let mixed = ProfileUpdate {
            core_payment_address: PaymentAddressUpdate::Set(vec![0; 21]),
            shielded_address: PaymentAddressUpdate::Remove,
            ..Default::default()
        };
        let error = wallet
            .identity()
            .dashpay()
            .validate_payment_address_update(&mixed)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not support corePaymentAddress"));
    }

    #[tokio::test]
    async fn should_sync_address_only_profile_and_retain_it_in_snapshots() {
        use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
        use dash_sdk::{platform::DocumentQuery, query_types::Documents};
        use dpp::document::DocumentV0;
        use dpp::identity::IdentityV0;
        use dpp::version::PlatformVersion;

        let owner = Identifier::from([0x61; 32]);
        let key = orchard::keys::SpendingKey::from_bytes([42; 32]).unwrap();
        let raw = orchard::keys::FullViewingKey::from(&key)
            .address_at(19u32, orchard::keys::Scope::External)
            .to_raw_address_bytes();
        let contract = super::super::dashpay_contract().unwrap();
        let query = DocumentQuery::new(contract, "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let document = Document::V0(DocumentV0 {
            id: Identifier::from([0x62; 32]),
            owner_id: owner,
            revision: Some(1),
            properties: [("shieldedAddress".into(), Value::Bytes(raw.to_vec()))].into(),
            ..Default::default()
        });
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(key_wallet::Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(document.id(), Some(document))].into()),
            )
            .await
            .unwrap();
        let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
            key_wallet::account::StandardAccountType::BIP44Account,
        )
        .await;
        let persister: Arc<dyn crate::changeset::PlatformWalletPersistence> =
            Arc::new(crate::wallet::persister::NoPlatformPersistence);
        wm.write()
            .await
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: owner,
                    public_keys: Default::default(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet_id,
                &crate::wallet::persister::WalletPersister::new(wallet_id, persister.clone()),
            )
            .unwrap();
        let spv = Arc::new(crate::spv::SpvRuntime::new(
            wm.clone(),
            Arc::new(crate::events::PlatformEventManager::new(vec![])),
        ));
        let wallet = crate::PlatformWallet::new(
            Arc::new(sdk),
            wallet_id,
            wm.clone(),
            generation,
            Arc::new(tokio::sync::Notify::new()),
            persister,
            Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            crate::changeset::DurableCursors::default(),
        );
        assert_eq!(
            wallet.identity().dashpay().sync_profiles().await.unwrap(),
            1
        );
        let manager = wm.read().await;
        let managed = manager
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap();
        let snapshot = crate::changeset::IdentityEntry::from_managed(managed);
        assert_eq!(
            snapshot.dashpay_profile.unwrap().shielded_address,
            Some(raw.to_vec())
        );
    }

    /// A wallet holding the identity `Identifier::default()` with signing
    /// keys, on a network at `platform_version`: its DashPay contract is that
    /// version's, and the identity's stored profile there has `stored` as its
    /// properties.
    async fn wallet_with_a_stored_profile_on_a_network_at(
        platform_version: &'static dpp::version::PlatformVersion,
        stored: std::collections::BTreeMap<String, Value>,
    ) -> Arc<crate::PlatformWallet> {
        use super::super::signing_key::tests::wallet_with_signing_keys_on;
        use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
        use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
        use dash_sdk::{platform::DocumentQuery, Sdk};
        use dpp::document::DocumentV0;
        use dpp::system_data_contracts::load_system_data_contract;

        let owner = Identifier::default();
        let contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version).unwrap();
        let query = DocumentQuery::new(Arc::new(contract.clone()), "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let document = Document::V0(DocumentV0 {
            id: Identifier::from([0x62; 32]),
            owner_id: owner,
            revision: Some(1),
            properties: stored,
            ..Default::default()
        });
        let mut sdk: Sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(key_wallet::Network::Testnet)
            .with_version(platform_version)
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(SystemDataContract::Dashpay.id(), Some(contract.clone()))
            .await
            .expect("expects the contract read");
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(document.id(), Some(document))].into()),
            )
            .await
            .expect("expects the profile read");
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        wallet_with_signing_keys_on(
            sdk,
            Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await
    }

    /// The stored profile of an owner who published a P2SH Platform address.
    fn profile_with_an_older_platform_address() -> std::collections::BTreeMap<String, Value> {
        [
            ("displayName".to_string(), Value::Text("Alice".into())),
            (
                "platformPaymentAddress".to_string(),
                Value::Bytes(dpp::address_funds::PlatformAddress::P2sh([1; 20]).to_bytes()),
            ),
        ]
        .into()
    }

    /// Whether the write went as far as its one broadcast, which the mock
    /// refuses: it was built, passed every check made before signing, and was
    /// signed.
    fn reached_the_broadcast(error: &PlatformWalletError) -> bool {
        format!("{error:?}").contains("BroadcastStateTransitionRequest")
    }

    /// On a network whose DashPay is v4 (protocol version 16), a profile
    /// keeps the P2PKH or P2SH Platform address it holds and cannot change
    /// it or publish a new one. The wallet refuses both before anything is
    /// signed, with the rule of the network's contract that refuses them, and
    /// lets the owner send the stored address back, or replace it with a
    /// post-quantum one.
    #[tokio::test]
    async fn should_refuse_a_new_older_platform_address_before_signing_on_a_dashpay_v4_network() {
        use super::super::signing_key::tests::MismatchedStoredKeys;
        use dpp::address_funds::PlatformAddress;
        use dpp::version::PlatformVersion;

        let owner = Identifier::default();
        let update = |address: PlatformAddress| ProfileUpdate {
            platform_payment_address: PaymentAddressUpdate::Set(address.to_bytes()),
            ..Default::default()
        };

        for (changed_to, kept) in [
            (PlatformAddress::P2sh([2; 20]), false),
            (PlatformAddress::P2pkh([1; 20]), false),
            // The address the profile holds
            (PlatformAddress::P2sh([1; 20]), true),
            (PlatformAddress::P2pqkh([3; 32]), true),
            (PlatformAddress::P2pqsh([3; 32]), true),
        ] {
            let wallet = wallet_with_a_stored_profile_on_a_network_at(
                PlatformVersion::latest(),
                profile_with_an_older_platform_address(),
            )
            .await;
            let signer = MismatchedStoredKeys::new(&[]);
            let error = wallet
                .identity()
                .dashpay()
                .update_profile_with_external_signer(&owner, update(changed_to), &signer)
                .await
                .unwrap_err();
            if kept {
                assert!(reached_the_broadcast(&error), "{changed_to:?}: {error:?}");
                assert_eq!(signer.asked(), vec![1], "{changed_to:?}");
            } else {
                assert!(
                    error.to_string().contains("platformPaymentAddressKept"),
                    "{changed_to:?}: {error}"
                );
                assert!(
                    signer.asked().is_empty(),
                    "{changed_to:?}: nothing is signed"
                );
            }
        }

        // A new profile has no address to keep.
        for (address, taken) in [
            (PlatformAddress::P2pkh([1; 20]), false),
            (PlatformAddress::P2pqkh([3; 32]), true),
        ] {
            let wallet = wallet_with_a_stored_profile_on_a_network_at(
                PlatformVersion::latest(),
                Default::default(),
            )
            .await;
            let signer = MismatchedStoredKeys::new(&[]);
            let error = wallet
                .identity()
                .dashpay()
                .create_profile_with_external_signer(&owner, update(address), &signer)
                .await
                .unwrap_err();
            if taken {
                assert!(reached_the_broadcast(&error), "{address:?}: {error:?}");
            } else {
                assert!(
                    error.to_string().contains("platformPaymentAddressKept"),
                    "{address:?}: {error}"
                );
                assert!(signer.asked().is_empty(), "{address:?}: nothing is signed");
            }
        }
    }

    /// This build bundles DashPay v4, and a network still at protocol version
    /// 15 has v3: an owner there changes a P2PKH or P2SH Platform address as
    /// before, and is told that a post-quantum one has no property yet. The
    /// write is judged against the network's contract, not the bundled one.
    #[tokio::test]
    async fn should_change_an_older_platform_address_on_a_network_before_dashpay_v4() {
        use super::super::signing_key::tests::MismatchedStoredKeys;
        use dpp::address_funds::PlatformAddress;
        use dpp::version::PlatformVersion;

        let owner = Identifier::default();
        let version_15 = PlatformVersion::get(15).unwrap();
        let update = |address: PlatformAddress| ProfileUpdate {
            platform_payment_address: PaymentAddressUpdate::Set(address.to_bytes()),
            ..Default::default()
        };

        let wallet = wallet_with_a_stored_profile_on_a_network_at(
            version_15,
            profile_with_an_older_platform_address(),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[]);
        let error = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(
                &owner,
                update(PlatformAddress::P2pkh([2; 20])),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(reached_the_broadcast(&error), "{error:?}");
        assert_eq!(signer.asked(), vec![1]);

        let wallet = wallet_with_a_stored_profile_on_a_network_at(
            version_15,
            profile_with_an_older_platform_address(),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[]);
        let error = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(
                &owner,
                update(PlatformAddress::P2pqkh([3; 32])),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not support postQuantumPlatformPaymentAddress yet"),
            "{error}"
        );
        assert!(signer.asked().is_empty());
    }

    /// The Platform address of a profile is the post-quantum one when the
    /// profile has it, and a profile whose only property is that address is a
    /// profile, not an absent one.
    #[test]
    fn should_read_the_post_quantum_platform_address_of_a_profile() {
        use dpp::address_funds::PlatformAddress;

        let post_quantum = PlatformAddress::P2pqsh([3; 32]).to_bytes();
        let older = PlatformAddress::P2pkh([1; 20]).to_bytes();
        let properties = |addresses: &[(&str, &Vec<u8>)]| {
            addresses
                .iter()
                .map(|(property, bytes)| (property.to_string(), Value::Bytes((*bytes).clone())))
                .collect::<std::collections::BTreeMap<String, Value>>()
        };

        let only = cacheable_profile(&properties(&[(
            "postQuantumPlatformPaymentAddress",
            &post_quantum,
        )]))
        .expect("a profile with a post-quantum address alone is present");
        assert_eq!(only.platform_payment_address, Some(post_quantum.clone()));

        let both = profile_from_properties(&properties(&[
            ("postQuantumPlatformPaymentAddress", &post_quantum),
            ("platformPaymentAddress", &older),
        ]));
        assert_eq!(both.platform_payment_address, Some(post_quantum));

        let kept = profile_from_properties(&properties(&[("platformPaymentAddress", &older)]));
        assert_eq!(kept.platform_payment_address, Some(older.clone()));

        // Bytes that are not a post-quantum address do not hide the older one, and
        // are not shown on their own.
        let not_an_address = vec![1; 33];
        let beside = profile_from_properties(&properties(&[
            ("postQuantumPlatformPaymentAddress", &not_an_address),
            ("platformPaymentAddress", &older),
        ]));
        assert_eq!(beside.platform_payment_address, Some(older));
        assert_eq!(
            cacheable_profile(&properties(&[(
                "postQuantumPlatformPaymentAddress",
                &not_an_address
            )])),
            None
        );
    }

    #[test]
    fn should_ignore_invalid_addresses_without_losing_profile() {
        let profile = profile_from_properties(&std::collections::BTreeMap::from([
            ("displayName".into(), Value::Text("Alice".into())),
            ("shieldedAddress".into(), Value::Bytes(vec![255; 43])),
            ("corePaymentAddress".into(), Value::Bytes(vec![255; 21])),
        ]));
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert!(profile.shielded_address.is_none());
        assert!(profile.core_payment_address.is_none());
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_accept_external_addresses_with_nondefault_diversifiers() {
        let keys = crate::wallet::shielded::OrchardKeySet::from_seed(
            &[9; 64],
            key_wallet::Network::Testnet,
            7,
        )
        .unwrap();
        let raw = keys.address_at(19).to_raw_address_bytes();
        assert_ne!(raw, keys.default_address.to_raw_address_bytes());
        let profile = profile_from_properties(&std::collections::BTreeMap::from([(
            "shieldedAddress".into(),
            Value::Bytes(raw.to_vec()),
        )]));
        assert_eq!(profile.shielded_address, Some(raw.to_vec()));
        assert!(crate::validated_shielded_address(&raw[..42]).is_none());
    }
}
