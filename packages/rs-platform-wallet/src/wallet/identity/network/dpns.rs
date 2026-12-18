//! DPNS name registration, resolution, search, and contest queries.

use super::document::{check_document_signing_key, document_signing_key};
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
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

fn dpns_registration_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    requirement: SecurityLevel,
    dpns_contract_id: Identifier,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    document_signing_key(
        identity,
        signer,
        requirement,
        dpns_registration_scope(dpns_contract_id),
        stopped,
    )
}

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

/// Ephemeral snapshot of a DPNS contest's vote state.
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

/// The error a DPNS registration ends with. A structured key-unavailable signer failure stays under
/// `Sdk` so the FFI boundary can still restore code 31; other failures are stringified into
/// `InvalidIdentityData`. A registration is two dispatches: once its preorder is placed
/// (`preorder_placed`), a refusal of the domain (the signer had no key for it, say) is never
/// `NotSent`; the diagnostic and code stay.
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

impl IdentityWallet {
    /// Register a DPNS name using an externally-provided identity and signer.
    /// Before signing, the wallet checks the key against the prepared DPNS contract by the rules
    /// of [`check_signing_key`](crate::check_signing_key); Platform checks that the key belongs
    /// to `identity`, group membership and the remaining budget.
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
    /// The identity is looked up from the in-process `IdentityManager` so we can locate the
    /// HIGH/CRITICAL authentication key the document state transition requires; `signer.sign(...)`
    /// is invoked through the caller-supplied trait object. Works for watch-only wallets where the
    /// seed lives in iOS Keychain rather than the in-process `WalletManager`.
    ///
    /// On success the just-registered label is appended to `ManagedIdentity.dpns_names` and an
    /// identity changeset is queued. The identity's balance after the registration is kept when the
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

        let registration = self
            .sdk
            .prepare_dpns_name_registration(name, *identity_id)
            .await
            .map_err(|e| dpns_registration_failure(e, name, false).before_dispatch())?;
        let requirement = registration.signing_security_level_requirement();
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = {
                let wm = self.wallet_manager.read().await;
                self.current_wallet_info(&wm)?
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
                &self.sdk.stopped_key_types(),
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
            added = managed.apply_fetched_dpns_names(names, fetch, &self.persister);
        }
        Ok(added)
    }

    /// Fetch the list of DPNS contests `identity_id` is currently contending for (still in the
    /// voting period, not resolved) and replace the local
    /// [`ManagedIdentity.contested_dpns_names`](crate::wallet::identity::ManagedIdentity) list
    /// wholesale with the canonical set.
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
mod signing_key_tests;

#[cfg(test)]
mod tests;
