//! DashPay profile sync + create/update.

use crate::WalletResult;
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
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::Fetch;
use dash_sdk::Sdk;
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
use crate::write_evidence::{WriteEvidence, WriteStep, Written};
use crate::{
    published_platform_address, valid_platform_payment_address, valid_transparent_payment_address,
    validated_shielded_address, ProfilePaymentAddressKind, ProfilePaymentAddressSupport,
};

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

fn required_profile_signing_key(
    identity: &Identity,
    dashpay_contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> WalletResult<IdentityPublicKey> {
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

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch the DashPay profile of every identity the wallet holds from
    /// Platform and cache it on [`ManagedIdentity`]. Only a profile that
    /// changed is stored, or the first answer that there is none, and an
    /// identity whose profile is gone from Platform has its cached one
    /// cleared. An answer proved below the cached profile is not taken: the
    /// profile may have been written while the read was under way.
    ///
    /// Returns how many of the wallet's identities have a profile document on
    /// Platform, whether or not their cached profile changed. A document with
    /// no field the wallet keeps still counts, though it is cached as no
    /// profile. A failed fetch is an error and leaves every cached profile as
    /// it was.
    pub async fn sync_profiles(&self) -> WalletResult<u32> {
        let identity_ids: Vec<Identifier> = {
            let info = self.core.read_info().await?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect()
        };

        if identity_ids.is_empty() {
            return Ok(0);
        }

        let dashpay_contract = super::dashpay_contract()?;

        // Every id answered: its profile document on Platform, if any, and the
        // height of the proof.
        let answers = self
            .core
            .sdk
            .get_profiles_with_heights(&dashpay_contract, &identity_ids)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        let mut with_profile = 0u32;
        let Ok(mut info) = self.core.ledger().write().await else {
            return Ok(0);
        };
        for (identity_id, (document, height)) in answers {
            let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                continue;
            };
            if document.is_some() {
                with_profile += 1;
            }
            let profile = document.and_then(|document| cacheable_profile(document.properties()));
            managed.take_synced_dashpay_profile(profile, height, &self.persister);
        }

        Ok(with_profile)
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    pub(crate) async fn create_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> WalletResult<Written<DashPayProfile>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        // Everything up to the first signature refuses without sending anything.
        let (dashpay_contract, fields, first_key) = async {
            let dashpay_contract = self.profile_write_contract(&input).await?;
            let fields = profile_fields(input)?;
            let first_key = self
                .profile_signing_key_now(identity_id, dashpay_contract.id(), signer)
                .await?;
            Ok::<_, PlatformWalletError>((dashpay_contract, fields, first_key))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        let (dashpay_contract, fields) = (&dashpay_contract, &fields);
        let created = signer
            .sign_with_a_usable_key_after(
                first_key,
                || self.profile_signing_key_now(identity_id, dashpay_contract.id(), signer),
                |signing_key| async move {
                    self.core
                        .sdk
                        .create_profile_with_wait_result(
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
            .await
            // The SDK reads the stored profile and checks the document before it signs.
            .map_err(|error| signer.before_dispatch_unless_signed(error))?;

        Ok(self
            .own_profile_written(identity_id, WriteStep::DashPayProfileCreate, created)
            .await)
    }

    pub(crate) async fn update_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> WalletResult<Written<DashPayProfile>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        // Everything up to the first signature refuses without sending anything.
        let (dashpay_contract, fields, first_key) = async {
            let dashpay_contract = self.profile_write_contract(&input).await?;
            let fields = profile_fields(input)?;
            let first_key = self
                .profile_signing_key_now(identity_id, dashpay_contract.id(), signer)
                .await?;
            Ok::<_, PlatformWalletError>((dashpay_contract, fields, first_key))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        let (dashpay_contract, fields) = (&dashpay_contract, &fields);
        let merged = signer
            .sign_with_a_usable_key_after(
                first_key,
                || self.profile_signing_key_now(identity_id, dashpay_contract.id(), signer),
                |signing_key| async move {
                    self.core
                        .sdk
                        .update_profile_with_wait_result(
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
            .await
            // The SDK reads the stored profile and checks the document before it signs.
            .map_err(|error| signer.before_dispatch_unless_signed(error))?;

        Ok(self
            .own_profile_written(identity_id, WriteStep::DashPayProfileReplace, merged)
            .await)
    }

    /// What a profile write comes to once its wait returned `written`: the profile is recorded
    /// ([`Self::record_own_profile_write`]) and handed back with what the wait established, under
    /// `step`, the create or the replace.
    pub(super) async fn own_profile_written(
        &self,
        identity_id: &Identifier,
        step: WriteStep,
        written: TypedWaitResult<Document>,
    ) -> Written<DashPayProfile> {
        let (document, wait) = written.split();
        let profile = self
            .record_own_profile_write(
                identity_id,
                &document,
                wait.owner_balance,
                wait.metadata.clone(),
            )
            .await;
        Written {
            value: profile,
            evidence: WriteEvidence::waited(step, wait),
        }
    }

    async fn profile_write_contract(
        &self,
        input: &ProfileUpdate,
    ) -> WalletResult<Arc<DataContract>> {
        match self.validate_payment_address_update(input).await? {
            Some(network_contract) => Ok(network_contract),
            None => super::dashpay_contract(),
        }
    }

    async fn profile_signing_key_now(
        &self,
        identity_id: &Identifier,
        dashpay_contract_id: Identifier,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> WalletResult<IdentityPublicKey> {
        let identity = {
            let info = self.core.ledger().read().await?;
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
            &self.core.sdk.stopped_key_types(),
        )
    }

    pub(super) async fn record_own_profile_write(
        &self,
        identity_id: &Identifier,
        document: &Document,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) -> DashPayProfile {
        let height = metadata.height;
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;
        let profile = cacheable_profile(document.properties());
        let mut state = self.core.ledger().write().await;
        if let Ok(info) = &mut state {
            if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                managed.take_written_dashpay_profile(profile.clone(), height, &self.persister);
            }
        }
        profile.unwrap_or_default()
    }
}

fn profile_fields(input: ProfileUpdate) -> WalletResult<ProfileFields> {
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

fn profile_from_properties(props: &std::collections::BTreeMap<String, Value>) -> DashPayProfile {
    let text = |key: &str| {
        props
            .get(key)
            .and_then(|v: &Value| v.as_str().map(ToString::to_string))
            .filter(|s| !s.is_empty())
    };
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
        core_payment_address: address("corePaymentAddress").map(<[u8]>::to_vec),
        platform_payment_address: published_platform_address(
            address(POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS),
            address(PLATFORM_PAYMENT_ADDRESS),
        ),
        shielded_address: address("shieldedAddress").map(<[u8]>::to_vec),
    })
}

const MAX_AVATAR_URL_LEN: usize = 2048;
/// Re-fetch / re-check window for a cached contact profile that no state
/// transition stream covers: a present profile is refreshed and a
/// confirmed-absent one re-checked at most once per window, so a contact's
/// rename shows within about a window plus one DashPay sweep interval.
const CONTACT_PROFILE_REFRESH_MS: u64 = 60_000;

/// The window for a contact profile a state transition stream covers
/// ([`refresh_window_ms`]). The stream reports the contact's changes, so this
/// check only finds one the stream left out: a node can skip a match, and no
/// proof shows it.
const STREAMED_CONTACT_PROFILE_REFRESH_MS: u64 = 3_600_000;

fn is_valid_avatar_url(url: &str) -> bool {
    !url.is_empty() && url.len() <= MAX_AVATAR_URL_LEN && url.starts_with("https://")
}

/// The refresh window of a cached contact profile proved at `proved_at`,
/// while a working stream delivers every profile change from the block
/// `streamed_from` on (`None`: no stream does).
///
/// The stream covers the profile only when the proof is of the block before
/// `streamed_from` or a later one: between an older proof and the stream's
/// first block, a change would reach the wallet from neither. An unknown
/// height (an entry restored from persistence) is not covered either, so
/// after a relaunch, and after a stream that had to start again live, every
/// contact is read once at the polling window before the long one applies.
fn refresh_window_ms(proved_at: Option<u64>, streamed_from: Option<u64>) -> u64 {
    match (proved_at, streamed_from) {
        (Some(height), Some(from)) if height.saturating_add(1) >= from => {
            STREAMED_CONTACT_PROFILE_REFRESH_MS
        }
        _ => CONTACT_PROFILE_REFRESH_MS,
    }
}

/// Whether a contact id should be (re)fetched this sweep: never-checked ids
/// always, otherwise only past `window_ms`, for present and
/// confirmed-absent entries alike. The window is measured both ways: a check
/// stamped a window or more in the future (the clock moved back since) is
/// due too, or the contact would freeze until the clock caught up with it,
/// while a small step back keeps the once-per-window rate.
fn should_fetch_profile(entry: Option<&ContactProfileEntry>, window_ms: u64, now_ms: u64) -> bool {
    match entry {
        None => true,
        Some(e) => now_ms.abs_diff(e.checked_at_ms) >= window_ms,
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

/// Apply a freshly-fetched profile (`Some`) or confirmed-absent result (`None`) to the cache with
/// **full-replace** semantics (NOT a field merge — a contact who removed a field must lose it),
/// returning whether the stored profile changed so the caller persists only on change.
/// `checked_at_ms` is always refreshed; a pure timestamp bump is not a change.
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
    /// It iterates the full contact set every sweep (so a contact
    /// established before this shipped is backfilled, and a dropped fetch is
    /// retried next sweep), and fetches the contacts that are due. A contact
    /// is due when it was never checked, when its refresh window has passed
    /// since its last check, or when a stream match reported a change of its
    /// profile that no read has seen yet
    /// ([`Self::note_contact_profile_change`]). It fetches per owner with
    /// failure isolation and writes the per-owner cache with full-replace +
    /// persist-on-change. Contacts that are themselves managed identities are
    /// skipped (their own `dashpay_profile` is authoritative). Display-only: a
    /// failure never aborts the sweep. Returns the number of cache entries
    /// changed.
    ///
    /// **The refresh window.** This call assumes no stream: every contact is
    /// refetched once per `CONTACT_PROFILE_REFRESH_MS` (a minute), so a rename
    /// shows within about a minute plus one DashPay sweep interval. Android's
    /// `updateContactProfiles` refetches on every 15 s pass. The DashPay
    /// coordinator's sweep says from which block the state transition watch
    /// streams profile changes, when it does; a contact the stream covers
    /// ([`refresh_window_ms`]) is then read when a match reports its change,
    /// and otherwise once per `STREAMED_CONTACT_PROFILE_REFRESH_MS` (an hour).
    ///
    /// Fetching contacts' profiles is an accepted privacy cost: the
    /// `$ownerId In [...]` query shows a DAPI node the contacts it names. For
    /// public contact requests the node serving our `toUserId == me` query
    /// sees that set already; contacts made through private requests are not
    /// visible there and are exposed by this query alone. Without a stream
    /// the query names every contact once per window. With one it names the
    /// contact whose profile changed, and every contact once an hour; the
    /// stream's own filter names no contact.
    ///
    /// One `$ownerId In [...]` query goes out per owner and batch of up to
    /// 100 due contacts. An `$updatedAt` filter on the `[$ownerId, $updatedAt]`
    /// index could be proven in one query too, but a profile missing from a
    /// filtered answer may be unchanged or deleted, so the full lookup, which
    /// proves absence, is used.
    ///
    /// A restored entry is due unless it was checked within the polling
    /// window: its proof height is not known, so no stream covers it yet, and
    /// the first sweep after a relaunch normally refetches every contact. The
    /// restore makes names show before that sweep, and is the baseline the
    /// sweep compares its answers to, so an unchanged profile is not stored.
    ///
    /// A changed cache is stored as a full snapshot: until a store succeeds,
    /// every sweep stores a fresh snapshot again, changed or not.
    ///
    /// One sweep runs at a time per wallet: a call made while another is
    /// running waits for it, then plans from the check times it left, so an
    /// earlier sweep's answers never land after a later one's and move a
    /// check time back.
    pub async fn sync_contact_profiles(&self) -> WalletResult<u32> {
        self.sync_contact_profiles_streamed_from(None).await
    }

    /// [`Self::sync_contact_profiles`], told that a working stream delivers
    /// every profile change from the block `streamed_from` on (`None`: no
    /// stream does), which decides each contact's refresh window
    /// ([`refresh_window_ms`]).
    pub(crate) async fn sync_contact_profiles_streamed_from(
        &self,
        streamed_from: Option<u64>,
    ) -> WalletResult<u32> {
        let _turn = self.operations.contact_profile_sync_turn.lock().await;
        let now_ms = crate::util::now_ms();
        let dashpay_contract = super::dashpay_contract()?;

        // 1. Under a read guard: per owner, the contact ids due this sweep
        //    (established ∪ pending senders, minus own identities, minus those
        //    checked within their window with no change reported since), and
        //    whether any owner still owes a durable store.
        let (plan, unsettled): (Vec<(Identifier, Vec<Identifier>)>, bool) = {
            let Ok(info) = self.core.ledger().read().await else {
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
                    let dashpay = managed.dashpay();
                    let targets: std::collections::BTreeSet<Identifier> =
                        dashpay.contact_profile_targets().copied().collect();
                    let to_fetch: Vec<Identifier> = targets
                        .into_iter()
                        .filter(|id| !own.contains(id))
                        .filter(|id| {
                            dashpay.contact_profile_changes.contains_key(id)
                                || should_fetch_profile(
                                    dashpay.contact_profiles.get(id),
                                    refresh_window_ms(
                                        dashpay.contact_profile_heights.get(id).copied(),
                                        streamed_from,
                                    ),
                                    now_ms,
                                )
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

        // 3. Under the write guard: full-replace, refusing older proofs, and
        //    settling the changes a stream reported at or below each proof;
        //    then a durable store for every owner whose cache is not yet
        //    settled.
        let mut written = 0u32;
        {
            let Ok(mut info) = self.core.ledger().write().await else {
                return Ok(0);
            };
            for (owner_id, fetched, received_ms) in results {
                let Some(managed) = info.identity_manager.managed_identity_mut(&owner_id) else {
                    continue;
                };
                for (contact_id, profile, height) in fetched {
                    let (cache, heights, unsettled) = managed.dashpay_contact_profile_sync_mut();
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
                    managed.settle_dashpay_contact_profile_change(&contact_id, height);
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
                match self.persister.store(managed.snapshot_changeset().into()) {
                    Ok(()) => {
                        *managed.dashpay_contact_profile_sync_mut().2 = false;
                        managed.note_snapshot_stored();
                    }
                    Err(e) => tracing::warn!(
                        owner = %owner_id,
                        error = %e,
                        "Contact profiles not stored; will store them again next sweep"
                    ),
                }
            }
        }

        Ok(written)
    }

    /// Take a state transition stream's word that `changed_id` created,
    /// replaced or deleted its profile in the block at `height`. When it is an
    /// established contact, or a pending sender, of an identity of this
    /// wallet, that contact is due at the next sweep, and at every later one
    /// until a profile read is proved at `height` or above: a node still
    /// behind the change answers with the profile from before it. Returns
    /// whether a contact became due. Anyone else's change is dropped here, and
    /// so is one the cached profile was already proved at or above.
    ///
    /// The mark is kept in memory only. A relaunch loses it together with
    /// every proof height, so the first sweeps after it read each contact at
    /// the polling window ([`refresh_window_ms`]).
    pub(crate) async fn note_contact_profile_change(
        &self,
        changed_id: &Identifier,
        height: u64,
    ) -> bool {
        let owners: Vec<Identifier> = {
            let Ok(info) = self.core.ledger().read().await else {
                return false;
            };
            if info.identity_manager.managed_identity(changed_id).is_some() {
                return false;
            }
            info.identity_manager
                .managed_identities()
                .filter(|managed| {
                    managed
                        .dashpay()
                        .owes_contact_profile_read(changed_id, height)
                })
                .map(|managed| managed.id())
                .collect()
        };
        if owners.is_empty() {
            return false;
        }
        let Ok(mut info) = self.core.ledger().write().await else {
            return false;
        };
        let mut noted = false;
        for owner_id in owners {
            if let Some(managed) = info.identity_manager.managed_identity_mut(&owner_id) {
                noted |= managed.note_dashpay_contact_profile_change(*changed_id, height);
            }
        }
        noted
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn published_shielded_address(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Option<[u8; 43]>> {
        let dashpay_contract = super::dashpay_contract()?;
        Ok(self
            .fetch_profiles(&dashpay_contract, &[*identity_id])
            .await?
            .remove(identity_id)
            .flatten()
            .and_then(|profile| profile.shielded_address)
            .and_then(|address| validated_shielded_address(&address)))
    }

    /// Fetch profiles through [`Sdk::get_profiles`](dash_sdk::Sdk::get_profiles)
    /// ([`fetch_cacheable_profiles`]).
    async fn fetch_profiles(
        &self,
        dashpay_contract: &Arc<dpp::data_contract::DataContract>,
        owner_ids: &[Identifier],
    ) -> WalletResult<std::collections::BTreeMap<Identifier, Option<DashPayProfile>>> {
        fetch_cacheable_profiles(&self.core.sdk, dashpay_contract, owner_ids).await
    }

    /// Fetch the profiles of `owner_ids` through
    /// [`Sdk::get_profiles_with_heights`](dash_sdk::Sdk::get_profiles_with_heights):
    /// every id answered, `None` when it has no (cacheable) profile, with the
    /// height of the proof that answered for it.
    async fn fetch_profiles_with_heights(
        &self,
        dashpay_contract: &Arc<dpp::data_contract::DataContract>,
        owner_ids: &[Identifier],
    ) -> WalletResult<Vec<FetchedContactProfile>> {
        let answers = self
            .core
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

/// The DashPay profile `identity_id` publishes on Platform now, fetched with
/// proof, in the form every wallet read hands a profile over
/// ([`cacheable_profile`]: the parsing the profile caches use, an untrusted
/// avatar URL dropped). `None` when the identity has no profile, or its
/// profile holds no field the wallet keeps. An identity the network does not
/// hold has no profile, so it is `None` as well: the read does not ask
/// whether the identity exists.
///
/// Needs no wallet and no key. Reads nothing from, and writes nothing to, any
/// wallet's profile caches; a wallet's own and contact profiles keep coming
/// from its sync.
pub async fn fetch_dashpay_profile(
    sdk: &Sdk,
    identity_id: Identifier,
) -> Result<Option<DashPayProfile>, PlatformWalletError> {
    let dashpay_contract = super::dashpay_contract()?;
    Ok(
        fetch_cacheable_profiles(sdk, &dashpay_contract, &[identity_id])
            .await?
            .remove(&identity_id)
            .flatten(),
    )
}

/// Fetch profiles through [`Sdk::get_profiles`](dash_sdk::Sdk::get_profiles),
/// returning the present profiles keyed by owner id (absent ids are simply
/// missing), each in its cached form ([`cacheable_profile`]). The `profile`
/// `ownerId` index is unique, so the set lookup needs no pagination (≤1
/// profile per owner).
async fn fetch_cacheable_profiles(
    sdk: &Sdk,
    dashpay_contract: &Arc<DataContract>,
    owner_ids: &[Identifier],
) -> WalletResult<std::collections::BTreeMap<Identifier, Option<DashPayProfile>>> {
    let docs = sdk
        .get_profiles(dashpay_contract, owner_ids)
        .await
        .map_err(PlatformWalletError::Sdk)?;

    Ok(docs
        .into_iter()
        .map(|(owner, doc)| (owner, cacheable_profile(doc.properties())))
        .collect())
}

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
    /// shielded address only in a build with shielded support.
    pub async fn payment_address_support(&self) -> WalletResult<ProfilePaymentAddressSupport> {
        let contract = self.network_dashpay_contract().await?;
        let profile = profile_type(&contract)?;
        let has = |kind: ProfilePaymentAddressKind| {
            kind.property_names()
                .iter()
                .any(|property| profile.properties().contains_key(*property))
        };
        Ok(ProfilePaymentAddressSupport {
            core: has(ProfilePaymentAddressKind::Core),
            platform: has(ProfilePaymentAddressKind::Platform),
            shielded: has(ProfilePaymentAddressKind::Shielded) && cfg!(feature = "shielded"),
        })
    }

    async fn network_dashpay_contract(&self) -> WalletResult<DataContract> {
        DataContract::fetch(&self.core.sdk, SystemDataContract::Dashpay.id())
            .await?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "DashPay contract is not available".to_string(),
                )
            })
    }

    async fn validate_payment_address_update(
        &self,
        input: &ProfileUpdate,
    ) -> WalletResult<Option<Arc<DataContract>>> {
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

fn profile_type(contract: &DataContract) -> WalletResult<DocumentTypeRef<'_>> {
    contract
        .document_type_for_name("profile")
        .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
}

#[cfg(test)]
mod address_patch_tests;
