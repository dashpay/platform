//! DPNS name registration, resolution, search, and contest queries.

use super::document::{check_document_signing_key, document_signing_key};
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;

use dpp::fee::Credits;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::{Purpose, SecurityLevel};
use dpp::prelude::Identifier;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::PlatformWalletError;
use crate::wallet::identity::types::key_storage::{DpnsFetch, DpnsNameInfo};

use super::{DPNS_USERNAMES_MAX_PAGES, DPNS_USERNAMES_PAGE_LIMIT};

use super::*;

/// The key that signs both DPNS registration documents, `preorder` then `domain`: an
/// AUTHENTICATION key of one of [`WALLET_SIGNING_KEY_TYPES`] meeting `requirement` whose bounds
/// cover both document types of the DPNS contract `dpns_contract_id`. MASTER is reserved for identity operations and refused on document
/// writes. Both come from the
/// [`DpnsNameRegistration`](dash_sdk::platform::dpns_usernames::DpnsNameRegistration) the key
/// will sign, so the key is judged by the contract the documents are built against.
fn dpns_registration_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    dpns_contract_id: Identifier,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    document_signing_key(
        identity,
        signer,
        requirement,
        dpns_registration_scope(dpns_contract_id),
    )
}

/// Check a key the caller chose to register a DPNS name by the rules
/// [`dpns_registration_signing_key`] applies.
fn check_dpns_registration_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    dpns_contract_id: Identifier,
) -> Result<(), dash_sdk::Error> {
    check_document_signing_key(
        key,
        signer,
        requirement,
        dpns_registration_scope(dpns_contract_id),
    )
}

/// Registration writes `preorder` and then `domain`, so its key must cover both types.
fn dpns_registration_scope(dpns_contract_id: Identifier) -> SigningScope<'static> {
    SigningScope::DocumentTypes {
        contract_id: dpns_contract_id,
        document_type_names: &["preorder", "domain"],
    }
}

// ---------------------------------------------------------------------------
// Contest vote-state public types
// ---------------------------------------------------------------------------

/// Ephemeral snapshot of a DPNS contest's vote state.
///
/// NOT cached on [`ManagedIdentity`](crate::wallet::identity::ManagedIdentity)
/// — contest dynamics (votes accruing, winner resolution) change
/// throughout the voting period, so a cached snapshot would go
/// stale fast. Produced on-demand by
/// [`IdentityWallet::contest_vote_state`] and consumed by the UI
/// layer for an instantaneous read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContestVoteState {
    /// The contested label (e.g., "alice").
    pub label: String,
    /// Voting end time in milliseconds since epoch.
    pub end_time_ms: u64,
    /// Current contenders + their vote tallies.
    pub contenders: Vec<ContestContender>,
    /// Count of abstain votes cast by masternodes.
    pub abstain_votes: u32,
    /// Count of lock votes (contest → no winner, no registration).
    pub lock_votes: u32,
    /// Resolution state. `None` while voting is ongoing.
    pub winner: ContestWinner,
}

/// One contender's summary within a [`ContestVoteState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContestContender {
    /// The contending identity.
    pub identity_id: Identifier,
    /// Masternode vote count supporting this contender. 0 before
    /// any votes are cast.
    pub vote_tally: u32,
}

/// Contest resolution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContestWinner {
    /// Contest is still in the voting period (no winner yet).
    #[default]
    None,
    /// Contest resolved — this identity won the name.
    WonByIdentity(Identifier),
    /// Contest resolved as locked — nobody wins, the label becomes
    /// unavailable.
    Locked,
}

/// The error a DPNS registration ends with. A structured key-unavailable
/// signer failure stays under `Sdk` so the FFI boundary can still restore code
/// 31; other failures are stringified into `InvalidIdentityData`. A
/// registration is two dispatches: once its preorder is placed
/// (`preorder_placed`), a refusal of the domain (the signer had no key for
/// it, say) is never `NotSent`; the diagnostic and code stay.
fn dpns_registration_failure(
    error: dash_sdk::Error,
    name: &str,
    preorder_placed: bool,
) -> PlatformWalletError {
    let error = crate::error::preserve_signer_key_unavailable_or(error, |e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to register DPNS name '{}': {}",
            name, e
        ))
    });
    if preorder_placed {
        error.after_dispatch()
    } else {
        error
    }
}

// ---------------------------------------------------------------------------
// DPNS name operations
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Register a DPNS name using an externally-provided identity and signer.
    ///
    /// Unlike
    /// [`register_name_with_external_signer`](Self::register_name_with_external_signer),
    /// this method does **not** look up the identity in the internal
    /// `IdentityManager`. The caller supplies the `Identity`, the
    /// signing key, and a `Signer` directly. The key is checked by the rules the
    /// wallet's own choice follows, against the DPNS contract the network stores now (the
    /// one the registration's documents are built against), before anything is signed; a
    /// key Platform would refuse returns its typed refusal.
    ///
    /// `contest_fund` is the most the registration pays into the contest a contested name
    /// joins (the fund to join doubles once a contest holds 250 contenders and again for every
    /// 50 more); `None` states the fund to join read just before the domain is submitted.
    ///
    /// Returns the full domain name (e.g. "alice.dash").
    pub async fn register_name_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: Identity,
        name: &str,
        identity_public_key: IdentityPublicKey,
        contest_fund: Option<Credits>,
        signer: S,
    ) -> Result<String, dash_sdk::Error> {
        let registration = self
            .sdk
            .prepare_dpns_name_registration(name, identity.id())
            .await?;
        check_dpns_registration_signing_key(
            &identity_public_key,
            &signer,
            registration.signing_security_level_requirement(),
            registration.dpns_contract_id(),
        )?;
        let (result, _owner_balance, _metadata) = self
            .sdk
            .submit_dpns_name_registration(
                registration,
                identity_public_key,
                &signer,
                None,
                contest_fund,
            )
            .await?;
        Ok(result.full_domain_name)
    }

    /// Register a DPNS name for an identity using an
    /// externally-supplied signer.
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity to register the name for.
    /// * `name` - The desired username label (e.g., "alice").
    /// * `contest_fund` - The most the registration pays into the contest a
    ///   contested name joins; `None` states the fund to join read just
    ///   before the domain is submitted.
    /// * `signer` - External `Signer<IdentityPublicKey>` for the
    ///   document state-transition signature — the architecturally
    ///   correct path per `swift-sdk/CLAUDE.md`.
    ///
    /// The identity is looked up from the in-process `IdentityManager`
    /// so we can locate the HIGH/CRITICAL authentication key the
    /// document state transition requires; `signer.sign(...)` is
    /// invoked through the caller-supplied trait object. Works for
    /// watch-only wallets where the seed lives in iOS Keychain
    /// rather than the in-process `WalletManager`.
    ///
    /// On success the just-registered label is appended to
    /// `ManagedIdentity.dpns_names` and an identity changeset is queued.
    /// The identity's balance after the registration is kept when the
    /// domain's proof carries it (from protocol version 14).
    pub async fn register_name_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        name: &str,
        contest_fund: Option<Credits>,
        signer: &S,
    ) -> Result<String, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // The identity is read again for each signing key below; this refuses one the wallet
        // does not hold before anything is read from Platform.
        {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                crate::error::PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            if info.identity_manager.identity(identity_id).is_none() {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }

        // One DPNS contract snapshot, the one the network stores now, decides both the key
        // and the documents it signs. Preparing also registers that contract with the SDK's
        // context provider, which the post-broadcast proof of the documents needs on a host
        // that doesn't pre-seed known contracts.
        let registration = self
            .sdk
            .prepare_dpns_name_registration(name, *identity_id)
            .await
            // Only reads: nothing is signed or sent before the key is chosen.
            .map_err(|e| dpns_registration_failure(e, name, false).before_dispatch())?;
        let requirement = registration.signing_security_level_requirement();
        // A key the signer reports unavailable when asked to sign is passed over and the
        // registration is submitted again with the next eligible key (`SigningAttempts`). A
        // key is passed over only when it produced no signature in the operation, so a key that
        // signed the preorder (or deleted an expiring one) is never replaced for the domain;
        // the SDK signs each document before it broadcasts it, so nothing was sent with a key
        // passed over. A preorder revealed from an earlier registration takes no signature,
        // and any eligible key of the identity reveals it.
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            // The identity as the wallet holds it when the key is chosen, so a key disabled
            // while the host refused the previous one is not chosen. The lock is released
            // before the signer is asked.
            let identity = {
                let wm = self.wallet_manager.read().await;
                wm.get_wallet_info(&self.wallet_id)
                    .ok_or_else(|| {
                        PlatformWalletError::WalletNotFound(
                            "Wallet info not found in wallet manager".to_string(),
                        )
                    })?
                    .identity_manager
                    .identity(identity_id)
                    .map(|managed| managed.identity.clone())
                    .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
            };
            dpns_registration_signing_key(
                &identity,
                &attempts,
                requirement,
                registration.dpns_contract_id(),
            )?
            .cloned()
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: requirement.document_signing_levels(),
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: "a DPNS name registration".to_string(),
            })
        };
        let auth_key = select_signing_key().await?;
        let preorder_placed = Arc::new(AtomicBool::new(false));

        let (registration, attempts_ref, preorder_placed_ref) =
            (&registration, &attempts, &preorder_placed);
        let (result, owner_balance, metadata) = attempts
            .sign_with_a_usable_key_after(auth_key, select_signing_key, |auth_key| {
                let preorder_placed_by_callback = Arc::clone(preorder_placed_ref);
                async move {
                    self.sdk
                        .submit_dpns_name_registration(
                            registration.clone(),
                            auth_key,
                            attempts_ref,
                            // The SDK calls this for a newly confirmed or reused preorder.
                            Some(Box::new(move |_| {
                                preorder_placed_by_callback.store(true, Ordering::Relaxed);
                            })),
                            contest_fund,
                        )
                        .await
                        .map_err(|e| {
                            dpns_registration_failure(
                                e,
                                name,
                                preorder_placed_ref.load(Ordering::Relaxed),
                            )
                        })
                }
            })
            .await?;
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;

        // Same book-keeping as `register_name`: append the just-
        // registered label to `ManagedIdentity.dpns_names` and emit
        // an `IdentityChangeSet` so the Swift persister callback
        // refreshes `PersistentIdentity.dpnsName` automatically.
        // Skip on duplicate to avoid emitting a redundant entry on
        // re-runs.
        let acquired_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .ok();
        let label_to_store = name.to_string();
        {
            let mut wm = self.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
                if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                    if !managed
                        .dpns_names
                        .iter()
                        .any(|existing| existing.label == label_to_store)
                    {
                        managed.add_dpns_name(
                            DpnsNameInfo {
                                label: label_to_store,
                                acquired_at,
                            },
                            &self.persister,
                        );
                    }
                }
            }
        }

        Ok(result.full_domain_name)
    }

    /// Resolve a DPNS name to an identity identifier.
    ///
    /// Accepts both "alice" and "alice.dash" formats.
    pub async fn resolve_name(
        &self,
        name: &str,
    ) -> Result<Option<Identifier>, PlatformWalletError> {
        self.sdk.resolve_dpns_name(name).await.map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to resolve DPNS name '{}': {}",
                name, e
            ))
        })
    }

    /// Every DPNS username `identity_id` owns on Platform, paged, as
    /// [`DpnsNameInfo`]s stamped with `acquired_at`, and whether that is the
    /// whole owned set ([`DpnsFetch::Complete`]) or only a lower bound — see
    /// [`Sdk::get_all_dpns_usernames_by_identity`] for when paging can prove
    /// completeness. Every username fetch that feeds
    /// `ManagedIdentity::apply_fetched_dpns_names` goes through here.
    pub(super) async fn fetch_owned_dpns_names(
        &self,
        identity_id: Identifier,
        acquired_at: Option<u64>,
    ) -> Result<(Vec<DpnsNameInfo>, DpnsFetch), dash_sdk::Error> {
        let (usernames, complete) = self
            .sdk
            .get_all_dpns_usernames_by_identity(
                identity_id,
                DPNS_USERNAMES_PAGE_LIMIT,
                DPNS_USERNAMES_MAX_PAGES,
            )
            .await?;
        let names = usernames
            .into_iter()
            .map(|username| DpnsNameInfo {
                label: username.label,
                acquired_at,
            })
            .collect();
        let fetch = if complete {
            DpnsFetch::Complete
        } else {
            DpnsFetch::Partial
        };
        Ok((names, fetch))
    }

    /// Fetch the DPNS usernames owned by `identity_id` from Platform
    /// and reconcile the local
    /// [`ManagedIdentity.dpns_names`](crate::wallet::identity::ManagedIdentity)
    /// cache with them.
    ///
    /// The query pages until a page comes back short. For an identity the
    /// wallet only watches, that complete owned set replaces the cache (names
    /// that left drop out); a wallet-owned identity only gains labels, since
    /// the marketplace sweep owns its departures. If the page bound is
    /// reached first, or the platform version cannot continue a full page
    /// (protocol version <= 13), the result is only a lower bound and is
    /// merged — see `ManagedIdentity::apply_fetched_dpns_names`. Known labels keep their
    /// timestamp; new labels get an
    /// `acquired_at` timestamp of best-effort wall-clock millis —
    /// DPNS documents carry their own `$createdAt` but
    /// `DpnsUsername` doesn't surface it on the query result today.
    ///
    /// Returns the number of newly-added labels.
    ///
    /// Use this from the iOS load path instead of
    /// [`Sdk::get_dpns_usernames_by_identity`] directly — the wallet
    /// path additionally updates the persister changeset, so
    /// `PersistentIdentity` + in-app views see the refresh via
    /// `on_persist_identities_fn`.
    pub async fn sync_dpns_names(
        &self,
        identity_id: &Identifier,
    ) -> Result<u32, PlatformWalletError> {
        let acquired_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .ok();
        let (names, fetch) = self
            .fetch_owned_dpns_names(*identity_id, acquired_at)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch DPNS usernames for identity {identity_id}: {e}",
                ))
            })?;

        let added;
        {
            let mut wm = self.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return Ok(0);
            };
            let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
                return Ok(0);
            };
            // One snapshot for the whole fetch — see `apply_fetched_dpns_names`.
            added = managed.apply_fetched_dpns_names(names, fetch, &self.persister);
        }
        Ok(added)
    }

    /// Fetch the list of DPNS contests `identity_id` is currently
    /// contending for (still in the voting period, not resolved)
    /// and replace the local
    /// [`ManagedIdentity.contested_dpns_names`](crate::wallet::identity::ManagedIdentity)
    /// list wholesale with the canonical set.
    ///
    /// Uses `set_contested_dpns_names` rather than
    /// `add_contested_dpns_name` so resolved contests
    /// (won / locked) automatically drop out of the local cache —
    /// the sync result IS the authoritative set. Individual add/
    /// remove flows (e.g. "I just contended a name") can still use
    /// `add_contested_dpns_name` for immediate UI reflection; the
    /// next sync round reconciles.
    ///
    /// Returns the canonical contested-name labels.
    pub async fn sync_contested_dpns_names(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<String>, PlatformWalletError> {
        let contests = self
            .sdk
            .get_non_resolved_dpns_contests_for_identity(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contested DPNS names for identity {identity_id}: {e}",
                ))
            })?;

        let labels: Vec<String> = contests.keys().cloned().collect();

        // Drop the write lock before returning the labels. Using
        // `set_contested_dpns_names` means the snapshot-based
        // changeset emits a fresh list — resolved contests that the
        // local cache still carried get dropped on merge/apply.
        {
            let mut wm = self.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
                if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                    managed.set_contested_dpns_names(labels.clone(), &self.persister);
                }
            }
        }
        Ok(labels)
    }

    /// Fetch the current vote state for a contested DPNS label the
    /// identity is contending for.
    ///
    /// Goes via
    /// `Sdk::get_non_resolved_dpns_contests_for_identity` under the
    /// hood so the returned snapshot includes the contest's
    /// `end_time` alongside the contender list + vote tallies +
    /// winner (if any). Returns `None` when `identity_id` isn't a
    /// contender for `label` — either because the contest doesn't
    /// exist, the identity isn't contending, or the contest already
    /// resolved and the identity filter dropped it.
    ///
    /// NOT cached on `ManagedIdentity` — vote state changes
    /// throughout the voting period, so the UI queries this fresh
    /// every time it needs it.
    pub async fn contest_vote_state(
        &self,
        identity_id: &Identifier,
        label: &str,
    ) -> Result<Option<ContestVoteState>, PlatformWalletError> {
        use dpp::voting::vote_info_storage::contested_document_vote_poll_winner_info::ContestedDocumentVotePollWinnerInfo;

        let contests = self
            .sdk
            .get_non_resolved_dpns_contests_for_identity(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contest vote state for identity {identity_id}, \
                     label {label:?}: {e}",
                ))
            })?;

        let Some(contest_info) = contests.get(label) else {
            return Ok(None);
        };

        let contenders: Vec<ContestContender> = contest_info
            .contenders
            .contenders
            .iter()
            .map(|(id, c)| ContestContender {
                identity_id: *id,
                vote_tally: c.vote_tally().unwrap_or(0),
            })
            .collect();

        let winner = match &contest_info.contenders.winner {
            Some((ContestedDocumentVotePollWinnerInfo::WonByIdentity(id), _)) => {
                ContestWinner::WonByIdentity(*id)
            }
            Some((ContestedDocumentVotePollWinnerInfo::Locked, _)) => ContestWinner::Locked,
            Some((ContestedDocumentVotePollWinnerInfo::NoWinner, _)) | None => ContestWinner::None,
        };

        Ok(Some(ContestVoteState {
            label: label.to_string(),
            end_time_ms: contest_info.end_time,
            contenders,
            abstain_votes: contest_info.contenders.abstain_vote_tally.unwrap_or(0),
            lock_votes: contest_info.contenders.lock_vote_tally.unwrap_or(0),
            winner,
        }))
    }

    /// Search for DPNS names by prefix.
    pub async fn search_names(
        &self,
        prefix: &str,
        limit: Option<u32>,
    ) -> Result<Vec<dash_sdk::platform::dpns_usernames::DpnsUsername>, PlatformWalletError> {
        self.sdk
            .search_dpns_names(prefix, limit)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to search DPNS names with prefix '{}': {}",
                    prefix, e
                ))
            })
    }
}

#[cfg(test)]
mod signing_key_tests {
    use super::super::key_selection::tests::{bound_key, identity, key, signature_refusal_of};
    use super::super::signing_key::tests::{wallet_with_identity_on, KeyFilter};
    use super::*;
    use dpp::consensus::signature::SignatureError;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::KeyType;
    use dpp::platform_value::Value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::{PlatformVersion, TryFromPlatformVersioned};

    /// Platform checks the preorder and the domain each as its own document type, so a key
    /// bound to a contract group needs DPNS to hold those two types in the group (or the whole
    /// contract), not the whole contract alone.
    #[test]
    fn should_ask_a_group_bound_key_only_for_the_memberships_platform_checks() {
        use dpp::contract_group::ContractGroupMember;

        let dpns = SystemDataContract::DPNS.id();
        let group_id = Identifier::from([0x77; 32]);
        let group_bound = bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::ContractGroup { id: group_id }),
        );
        assert_eq!(
            dpns_registration_scope(dpns).bounds_check(&group_bound),
            SigningBoundsCheck::RequiresContractGroupMemberships {
                contract_group_id: group_id,
                contract_id: dpns,
                members: vec![
                    ContractGroupMember::DocumentType("preorder".to_string()),
                    ContractGroupMember::DocumentType("domain".to_string()),
                ],
            }
        );
    }

    #[test]
    fn should_register_with_a_key_that_covers_both_dpns_document_types() {
        let dpns = SystemDataContract::DPNS.id();
        let identity = identity(vec![
            key(0, SecurityLevel::MASTER),
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: dpns,
                    document_type_name: "domain".to_string(),
                }),
            ),
            bound_key(
                2,
                SecurityLevel::HIGH,
                Some(ContractBounds::SingleContract { id: dpns }),
            ),
        ]);
        let chosen = dpns_registration_signing_key(
            &identity,
            &KeyFilter(|_| true),
            SecurityLevel::HIGH,
            dpns,
        )
        .unwrap();
        assert_eq!(
            chosen.map(|key| key.id()),
            Some(2),
            "a key bound to `domain` cannot sign the `preorder` document"
        );
    }

    /// A mock SDK on a network that stores `dpns` as its DPNS contract.
    async fn sdk_storing_dpns(dpns: &DataContract) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(dpns.id(), Some(dpns.clone()))
            .await
            .unwrap();
        sdk
    }

    /// The DPNS contract the SDK bundles for the latest protocol version.
    fn bundled_dpns() -> DataContract {
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("bundled DPNS contract")
    }

    /// The latest DPNS contract with `domain` and its consumer `tombstone` requiring
    /// CRITICAL, while `preorder` stays HIGH: what a network upgrade could store.
    fn dpns_with_critical_domain() -> DataContract {
        let platform_version = PlatformVersion::latest();
        let mut format = DataContractInSerializationFormat::try_from_platform_versioned(
            bundled_dpns(),
            platform_version,
        )
        .expect("serialization format")
        .into_schema_form();
        for document_type in ["domain", "tombstone"] {
            format
                .document_schemas_mut()
                .expect("schema form")
                .get_mut(document_type)
                .expect("document type schema")
                .set_value(
                    "signatureSecurityLevelRequirement",
                    Value::U8(SecurityLevel::CRITICAL as u8),
                )
                .expect("schema is a map");
        }
        DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
            .expect("a valid contract")
    }

    #[tokio::test]
    async fn should_refuse_an_explicit_registration_key_before_signing() {
        let identity = identity(vec![key(0, SecurityLevel::MASTER)]);
        let wallet =
            wallet_with_identity_on(sdk_storing_dpns(&bundled_dpns()).await, identity.clone())
                .await;
        let bound_to_domain = bound_key(
            1,
            SecurityLevel::HIGH,
            Some(ContractBounds::SingleContractDocumentType {
                id: SystemDataContract::DPNS.id(),
                document_type_name: "domain".to_string(),
            }),
        );
        // `KeyFilter` panics if anything is signed
        let register = |key: IdentityPublicKey| {
            wallet.identity().register_name_with_signer(
                identity.clone(),
                "alice",
                key,
                None,
                KeyFilter(|_| true),
            )
        };
        let error = register(bound_to_domain).await.unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&error),
                Some(SignatureError::ContractBoundedKeyOutOfBoundsError(_))
            ),
            "a key bound to `domain` cannot sign the `preorder` document: {error:?}"
        );
        let error = register(key(0, SecurityLevel::MASTER)).await.unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&error),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "MASTER is refused on document writes: {error:?}"
        );
        let mut hash160 = key(2, SecurityLevel::HIGH);
        hash160.set_key_type(KeyType::ECDSA_HASH160);
        let error = register(hash160).await.unwrap_err();
        assert!(
            matches!(error, dash_sdk::Error::DapiClientError(_)),
            "Platform verifies an ECDSA_HASH160 signature, so the request goes out: {error:?}"
        );
    }

    #[tokio::test]
    async fn should_check_the_registration_key_against_the_contract_the_registration_submits() {
        // The SDK bundles a DPNS contract requiring HIGH; the network stores one whose
        // `domain` requires CRITICAL, which the registration's documents are built against
        let identity = identity(vec![key(0, SecurityLevel::MASTER)]);
        let wallet = wallet_with_identity_on(
            sdk_storing_dpns(&dpns_with_critical_domain()).await,
            identity.clone(),
        )
        .await;
        let error = wallet
            .identity()
            .register_name_with_signer(
                identity,
                "alice",
                key(1, SecurityLevel::HIGH),
                None,
                KeyFilter(|_| true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&error),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "a HIGH key cannot sign a `domain` the stored contract requires CRITICAL for: \
             {error:?}"
        );
    }

    /// The DPNS contract read fails before the key is chosen or anything is signed, so the
    /// registration sent nothing.
    #[tokio::test]
    async fn should_class_a_failed_dpns_contract_read_as_not_sent() {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let wallet = wallet_with_identity_on(
            sdk,
            identity(vec![
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::HIGH),
            ]),
        )
        .await;
        let error = wallet
            .identity()
            .register_name_with_external_signer(
                &Identifier::from([1; 32]),
                "alice",
                None,
                &KeyFilter(|_| true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_select_the_registration_key_by_the_contract_the_registration_submits() {
        let wallet = wallet_with_identity_on(
            sdk_storing_dpns(&dpns_with_critical_domain()).await,
            identity(vec![
                key(0, SecurityLevel::MASTER),
                key(1, SecurityLevel::HIGH),
            ]),
        )
        .await;
        let identity_id = Identifier::from([1; 32]);
        let error = wallet
            .identity()
            .register_name_with_external_signer(&identity_id, "alice", None, &KeyFilter(|_| true))
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                PlatformWalletError::NoUsableSigningKey { security_levels, .. }
                    if *security_levels
                        == SecurityLevel::CRITICAL.document_signing_levels()
            ),
            "only a CRITICAL key can sign a `domain` the stored contract requires CRITICAL \
             for: {error:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaymentDelivery;
    use async_trait::async_trait;
    use dpp::address_funds::AddressWitness;
    use dpp::platform_value::BinaryData;
    use dpp::ProtocolError;

    fn key_unavailable() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
            "{}no key for the domain",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        )))
    }

    /// The signer refusing before the preorder went out sent nothing; after
    /// the preorder it refuses the domain of a registration already under
    /// way, so the failure is not `NotSent`. Either way the error keeps the
    /// key-unavailable diagnostic under `Sdk` (FFI code 31).
    #[test]
    fn should_class_a_domain_refusal_after_the_preorder_as_dispatched() {
        let before = dpns_registration_failure(key_unavailable(), "alice", false);
        assert_eq!(before.payment_delivery(), PaymentDelivery::NotSent);

        let after = dpns_registration_failure(key_unavailable(), "alice", true);
        assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!after.is_retryable());
        assert!(matches!(
            after.dispatched_source(),
            PlatformWalletError::Sdk(_)
        ));
        assert_eq!(after.to_string(), before.to_string());

        let transport =
            dpns_registration_failure(dash_sdk::Error::Generic("transport".into()), "alice", false);
        assert!(matches!(
            transport,
            PlatformWalletError::InvalidIdentityData(_)
        ));
    }

    /// A signer with no key for anything it is asked to sign: the SDK's
    /// "key unavailable" refusal, `NotSent` on its own.
    #[derive(Debug)]
    struct KeylessSigner;

    #[async_trait]
    impl Signer<IdentityPublicKey> for KeylessSigner {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            Err(ProtocolError::Generic(format!(
                "{}no key for the domain",
                crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
            )))
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("a DPNS registration signs no witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// The wallet's registration watches the SDK's preorder callback: here
    /// the SDK finds the identity's pending preorder of the name (on Platform,
    /// paid for earlier) and reveals it, then the signer refuses the domain.
    /// That refusal ends a registration already under way, so it is not
    /// `NotSent`; a registration that stopped watching the callback would
    /// report the bare signer refusal as `NotSent`.
    #[tokio::test]
    async fn should_class_a_domain_refusal_after_a_revealed_preorder_as_dispatched() {
        use super::super::signing_key::tests::wallet_with_signing_keys_on;
        use crate::wallet::persister::NoPlatformPersistence;
        use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
        use dash_sdk::platform::documents::document_query::DocumentQuery;
        use dash_sdk::query_types::IdentityContractNonceFetcher;
        use dashcore::hashes::sha256d;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contracts::SystemDataContract;
        use dpp::document::DocumentV0;
        use dpp::document::DocumentV0Getters;
        use dpp::platform_value::Value;
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeMap;

        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads");
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the DPNS fetch is expected");

        // The identity `wallet_with_signing_keys_on` registers, and a label
        // that is not contested (it holds a digit other than 0 and 1).
        let owner = Identifier::default();
        let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
        let pending = dpp::document::Document::V0(DocumentV0 {
            id: Identifier::new([7u8; 32]),
            owner_id: owner,
            properties: BTreeMap::from([("nameHash".to_string(), name_hash.clone())]),
            ..Default::default()
        });
        let dpns_id = contract.id();
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: Arc::new(contract),
            document_type_name: "preorder".to_string(),
            where_clauses: vec![
                WhereClause {
                    field: "$ownerId".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(owner.to_buffer()),
                },
                WhereClause {
                    field: "nameHash".to_string(),
                    operator: WhereOperator::Equal,
                    value: name_hash,
                },
            ],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: 1,
            offset: None,
            start: None,
        };
        let mut documents = dash_sdk::query_types::Documents::new();
        documents.insert(pending.id(), Some(pending));
        sdk.mock()
            .expect_fetch_many::<Identifier, dpp::document::Document, _, dash_sdk::query_types::Documents>(
                query,
                Some(documents),
            )
            .await
            .expect("the pending-preorder query is expected");
        // The domain's create transition is built at the next identity
        // contract nonce, then signed.
        sdk.mock()
            .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
            .await
            .expect("the nonce read is expected");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

        let error = wallet
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &KeylessSigner)
            .await
            .expect_err("the signer refuses the domain");

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(m)))
                    if m.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
    }

    /// A registration whose first signing key the host reports unavailable when asked to sign
    /// its preorder is submitted with the next eligible key (#6588): one preorder is signed,
    /// with the second key, so one is sent (see `assert_sent_once_with_the_next_key`), and the
    /// mock's refusal of that broadcast ends the registration before its domain.
    #[tokio::test]
    async fn should_register_with_the_next_key_the_signer_holds() {
        use super::super::signing_key::tests::{
            assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
        };
        use crate::wallet::persister::NoPlatformPersistence;
        use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
        use dash_sdk::platform::documents::document_query::DocumentQuery;
        use dash_sdk::query_types::IdentityContractNonceFetcher;
        use dashcore::hashes::sha256d;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contracts::SystemDataContract;
        use dpp::platform_value::Value;
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;

        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads");
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the DPNS fetch is expected");
        // No preorder of the name is pending, so the registration preorders it.
        let owner = Identifier::default();
        let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
        let dpns_id = contract.id();
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: Arc::new(contract),
            document_type_name: "preorder".to_string(),
            where_clauses: vec![
                WhereClause {
                    field: "$ownerId".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(owner.to_buffer()),
                },
                WhereClause {
                    field: "nameHash".to_string(),
                    operator: WhereOperator::Equal,
                    value: name_hash,
                },
            ],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: 1,
            offset: None,
            start: None,
        };
        sdk.mock()
            .expect_fetch_many::<Identifier, dpp::document::Document, _, dash_sdk::query_types::Documents>(
                query,
                Some(dash_sdk::query_types::Documents::new()),
            )
            .await
            .expect("the pending-preorder query is expected");
        sdk.mock()
            .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
            .await
            .expect("the nonce read is expected");
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);

        let error = wallet
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &signer)
            .await
            .expect_err("the mock answers no broadcast");

        assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    }

    /// The next key is chosen from the identity as the wallet holds it then: key 2, disabled
    /// while the host refused key 1 for the preorder, is not asked, and key 3 signs the one
    /// preorder sent.
    #[tokio::test]
    async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
        use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;
        use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
        use dash_sdk::platform::documents::document_query::DocumentQuery;
        use dash_sdk::query_types::IdentityContractNonceFetcher;
        use dashcore::hashes::sha256d;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contracts::SystemDataContract;
        use dpp::platform_value::Value;
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;

        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads");
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the DPNS fetch is expected");
        let owner = Identifier::default();
        let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
        let dpns_id = contract.id();
        let query = DocumentQuery {
            select: SelectProjection::documents(),
            data_contract: Arc::new(contract),
            document_type_name: "preorder".to_string(),
            where_clauses: vec![
                WhereClause {
                    field: "$ownerId".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(owner.to_buffer()),
                },
                WhereClause {
                    field: "nameHash".to_string(),
                    operator: WhereOperator::Equal,
                    value: name_hash,
                },
            ],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![],
            limit: 1,
            offset: None,
            start: None,
        };
        sdk.mock()
            .expect_fetch_many::<Identifier, dpp::document::Document, _, dash_sdk::query_types::Documents>(
                query,
                Some(dash_sdk::query_types::Documents::new()),
            )
            .await
            .expect("the pending-preorder query is expected");
        sdk.mock()
            .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
            .await
            .expect("the nonce read is expected");
        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

        let error = wallet
            .identity()
            .register_name_with_external_signer(&owner, "abc2025", None, &signer)
            .await
            .expect_err("the mock answers no broadcast");

        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
        assert!(
            format!("{error:?}").contains("BroadcastStateTransitionRequest"),
            "expected the mock's refusal of the one broadcast, got {error:?}"
        );
    }
}
