//! DPNS name registration, resolution, search, and contest queries.

use super::signing_key::{AvailableSigningKey, SignerRef};

use dpp::fee::Credits;

use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::KeyType;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;
use dpp::prelude::Identifier;

use dpp::identity::signer::Signer;

use crate::error::PlatformWalletError;
use crate::wallet::identity::types::key_storage::{DpnsFetch, DpnsNameInfo};

use super::{DPNS_USERNAMES_MAX_PAGES, DPNS_USERNAMES_PAGE_LIMIT};

use super::*;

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

impl IdentityWallet {
    /// Register a DPNS name using an externally-provided identity and signer.
    ///
    /// Unlike
    /// [`register_name_with_external_signer`](Self::register_name_with_external_signer),
    /// this method does **not** look up the identity in the internal
    /// `IdentityManager`. The caller supplies the `Identity`, the
    /// signing key, and a `Signer` directly.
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
        use dash_sdk::platform::dpns_usernames::RegisterDpnsNameInput;

        let input = RegisterDpnsNameInput {
            label: name.to_string(),
            identity,
            identity_public_key,
            signer,
            preorder_callback: None,
            contest_fund,
        };

        let result = self.core.sdk.register_dpns_name(input).await?;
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
        use dash_sdk::platform::dpns_usernames::RegisterDpnsNameInput;

        // Ensure the on-chain DPNS contract is fetched and registered
        // with the SDK's context provider BEFORE broadcasting: the
        // post-broadcast proof of the preorder/domain documents needs it,
        // `Sdk::register_dpns_name` never registers it back, and a host
        // that doesn't pre-seed known contracts (e.g. a headless
        // consumer) would otherwise fail proof verification with
        // "unknown contract ... in document verification" even though
        // the registration landed on-chain.
        self.dpns_contract().await?;

        let (identity, auth_key) = {
            let identity = self.identity_snapshot(identity_id).await?;
            let key = identity
                .available_signing_key(
                    signer,
                    Purpose::AUTHENTICATION,
                    &[SecurityLevel::HIGH, SecurityLevel::CRITICAL],
                    &[KeyType::ECDSA_SECP256K1],
                    false,
                )?
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(
                        "No HIGH or CRITICAL authentication key found on identity \
                         (required for document state transitions)"
                            .to_string(),
                    )
                })?
                .clone();
            (identity, key)
        };

        let input = RegisterDpnsNameInput {
            label: name.to_string(),
            identity,
            identity_public_key: auth_key,
            signer: SignerRef(signer),
            preorder_callback: None,
            contest_fund,
        };

        let (result, owner_balance, metadata) = self
            .core
            .sdk
            .register_dpns_name_with_owner_balance_and_metadata(input)
            .await
            .map_err(|e| {
                crate::error::preserve_signer_key_unavailable_or(e, |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to register DPNS name '{}': {}",
                        name, e
                    ))
                })
            })?;
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;

        let acquired_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .ok();
        let label_to_store = name.to_string();
        {
            let mut wm = self.core.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) {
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
        self.core.sdk.resolve_dpns_name(name).await.map_err(|e| {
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
            .core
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
    /// Returns the number of newly-added labels.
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
            let mut wm = self.core.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) else {
                return Ok(0);
            };
            let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
                return Ok(0);
            };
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
    /// Returns the canonical contested-name labels.
    pub async fn sync_contested_dpns_names(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<String>, PlatformWalletError> {
        let contests = self
            .core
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
            let mut wm = self.core.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.core.wallet_id) {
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
    pub async fn contest_vote_state(
        &self,
        identity_id: &Identifier,
        label: &str,
    ) -> Result<Option<ContestVoteState>, PlatformWalletError> {
        use dpp::voting::vote_info_storage::contested_document_vote_poll_winner_info::ContestedDocumentVotePollWinnerInfo;

        let contests = self
            .core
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
        self.core
            .sdk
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
