//! Giving up a DPNS name a wallet identity holds (protocol version 15):
//! delete (frees the name) or tombstone (retires it permanently).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use dash_sdk::platform::documents::transitions::DocumentDeleteResult;
use dash_sdk::platform::dpns_usernames::{convert_to_homograph_safe_chars, normalize_dpns_label};
use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::ProtocolError;

use crate::changeset::{DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry};
use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};
use crate::util::{lock_unpoisoned, now_ms};

use super::super::contact_requests::GatedSigner;
use super::super::signing_key::SigningAttempts;
use super::super::{usable_signing_key, SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::{DpnsDomainState, IdentityWallet, DPNS_DOCUMENT_TYPE};

const DPNS_TOMBSTONE_DOCUMENT_TYPE: &str = "tombstone";

/// How the holder gives up a DPNS name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameGiveUpMethod {
    Delete,
    Tombstone,
}

/// Which give-up methods the network accepts for a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameGiveUpChoices {
    pub document_id: Identifier,
    pub label: String,
    pub can_delete: bool,
    pub can_tombstone: bool,
}

impl DpnsNameGiveUpChoices {
    pub fn allows(&self, method: DpnsNameGiveUpMethod) -> bool {
        match method {
            DpnsNameGiveUpMethod::Delete => self.can_delete,
            DpnsNameGiveUpMethod::Tombstone => self.can_tombstone,
        }
    }
}

/// Confirmed give-up result returned by [`IdentityWallet::give_up_dpns_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameGivenUp {
    pub document_id: Identifier,
    pub label: String,
    pub outcome: DpnsNameGiveUpOutcome,
}

/// Confirmed outcome of giving up a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameGiveUpOutcome {
    Deleted,
    Tombstoned { tombstone_id: Identifier },
}

impl DpnsNameGiveUpOutcome {
    pub fn method(&self) -> DpnsNameGiveUpMethod {
        match self {
            Self::Deleted => DpnsNameGiveUpMethod::Delete,
            Self::Tombstoned { .. } => DpnsNameGiveUpMethod::Tombstone,
        }
    }
}

/// Whether a host should clear its main-name preference after `given_up_name`
/// is confirmed gone (compared by normalized DPNS label; empty labels never match).
pub fn give_up_clears_main_dpns_name(main_name: &str, given_up_name: &str) -> bool {
    let main = normalize_dpns_label(main_name);
    !main.is_empty() && main == normalize_dpns_label(given_up_name)
}

pub(super) struct DpnsGiveUpTarget {
    pub(super) choices: DpnsNameGiveUpChoices,
    pub(super) domain: Document,
    pub(super) state: DpnsDomainState,
}

/// Serializes DPNS marketplace mutations and sync passes for one wallet and
/// tracks unconfirmed give-ups to prevent conflicting retries.
#[derive(Debug, Default)]
pub(crate) struct DpnsOperationGate {
    gate: tokio::sync::Mutex<()>,
    unresolved_give_ups: Mutex<BTreeMap<(Identifier, String), u64>>,
    attempts: AtomicU64,
}

impl DpnsOperationGate {
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }

    fn unresolved(&self) -> MutexGuard<'_, BTreeMap<(Identifier, String), u64>> {
        lock_unpoisoned(&self.unresolved_give_ups)
    }

    pub(super) fn hold(&self, key: (Identifier, String)) -> u64 {
        let attempt = self.attempts.fetch_add(1, Ordering::Relaxed) + 1;
        self.unresolved().insert(key, attempt);
        attempt
    }

    pub(super) fn holder(&self, key: &(Identifier, String)) -> Option<u64> {
        self.unresolved().get(key).copied()
    }

    pub(super) fn release(&self, key: &(Identifier, String), attempt: Option<u64>) {
        let mut unresolved = self.unresolved();
        if attempt.is_some() && unresolved.get(key).copied() == attempt {
            unresolved.remove(key);
        }
    }

    #[cfg(test)]
    pub(super) fn holds_nothing(&self) -> bool {
        self.unresolved().is_empty()
    }
}

/// Invokes `hold` once a signature succeeds so an in-flight or dropped give-up
/// remains held until confirmed or observed gone.
pub(super) struct HoldWhenSigned<'a, S: ?Sized> {
    pub(super) signer: &'a S,
    pub(super) hold: &'a (dyn Fn() + Send + Sync),
}

impl<S: ?Sized> std::fmt::Debug for HoldWhenSigned<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HoldWhenSigned")
    }
}

#[async_trait::async_trait]
impl<S> Signer<IdentityPublicKey> for HoldWhenSigned<'_, S>
where
    S: Signer<IdentityPublicKey> + ?Sized + Send + Sync,
{
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let signature = self.signer.sign(key, data).await?;
        (self.hold)();
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await?;
        (self.hold)();
        Ok(witness)
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.signer.can_sign_with(key)
    }
}

fn give_up_error(error: dash_sdk::Error, name: &str) -> PlatformWalletError {
    if matches!(error, dash_sdk::Error::ProtocolVersionNotActive { .. }) {
        return PlatformWalletError::Sdk(error);
    }
    promote_identity_insufficient_balance_or(error, |error| {
        if error.consensus_error().is_some() {
            PlatformWalletError::Sdk(error)
        } else {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to give up DPNS name {name:?}: {error}"
            ))
        }
    })
}

fn earlier_give_up_unconfirmed(name: &str) -> PlatformWalletError {
    PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
        dash_sdk::Error::Generic(format!(
            "an earlier give-up of DPNS name {name:?} was sent and is not confirmed yet: it \
             may still execute, so no other give-up of the name is signed until a read shows \
             it gone"
        )),
    )))
}

fn reregistered_error(
    name: &str,
    actual: Identifier,
    expected: &Identifier,
) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(format!(
        "DPNS name {name:?} was registered again since it was checked (document {actual} \
         instead of {expected}): check it again before giving it up"
    ))
}

impl IdentityWallet {
    /// Query which give-up methods the network accepts for `name` held by `owner_identity_id`.
    pub async fn dpns_name_give_up_choices(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
    ) -> Result<DpnsNameGiveUpChoices, PlatformWalletError> {
        self.dpns_give_up_target(owner_identity_id, name)
            .await
            .map(|target| target.choices)
    }

    async fn dpns_give_up_target(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
    ) -> Result<DpnsGiveUpTarget, PlatformWalletError> {
        let key = (*owner_identity_id, normalize_dpns_label(name));
        let seen = self.dpns_operation_gate.holder(&key);
        let options = self
            .sdk
            .dpns_name_give_up_options(name)
            .await
            .map_err(|error| give_up_error(error, name))?;
        let Some(options) = options else {
            self.dpns_operation_gate.release(&key, seen);
            return Err(PlatformWalletError::DpnsNameNotFound {
                name: name.to_string(),
            });
        };
        let state = DpnsDomainState::from_document(&options.domain)?;
        let owner_id = options.domain.owner_id();
        if owner_id != *owner_identity_id {
            self.dpns_operation_gate.release(&key, seen);
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} is owned by {owner_id}, not by {owner_identity_id}"
            )));
        }
        if self.dpns_operation_gate.holder(&key).is_some() {
            return Err(earlier_give_up_unconfirmed(name));
        }
        Ok(DpnsGiveUpTarget {
            choices: DpnsNameGiveUpChoices {
                document_id: state.document_id,
                label: state.label.clone(),
                can_delete: options.can_delete,
                can_tombstone: options.can_tombstone,
            },
            domain: options.domain,
            state,
        })
    }

    /// Give up `name` held by `owner_identity_id` via `method` (delete or tombstone).
    pub async fn give_up_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        expected_document_id: &Identifier,
        method: DpnsNameGiveUpMethod,
        signer: &S,
    ) -> Result<DpnsNameGivenUp, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.dpns_operation_gate.lock().await;
        let target = self.dpns_give_up_target(owner_identity_id, name).await?;
        if target.choices.document_id != *expected_document_id {
            return Err(reregistered_error(
                name,
                target.choices.document_id,
                expected_document_id,
            ));
        }
        if !target.choices.allows(method) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the network does not accept {method:?} for DPNS name {name:?}: a contested \
                 name can only be tombstoned"
            )));
        }

        let current_contract = self
            .sdk
            .fetch_current_dpns_contract()
            .await
            .map_err(|error| give_up_error(error, name))?;
        let (document_types, scope): (Vec<&str>, SigningScope<'_>) = match method {
            DpnsNameGiveUpMethod::Delete => (
                vec![DPNS_DOCUMENT_TYPE],
                SigningScope::DocumentType {
                    contract_id: current_contract.id(),
                    document_type_name: DPNS_DOCUMENT_TYPE,
                },
            ),
            DpnsNameGiveUpMethod::Tombstone => {
                let tombstone_type = current_contract
                    .document_type_for_name(DPNS_TOMBSTONE_DOCUMENT_TYPE)
                    .map_err(|error| {
                        PlatformWalletError::InvalidIdentityData(format!(
                            "DPNS contract has no {DPNS_TOMBSTONE_DOCUMENT_TYPE:?} document type: {error}"
                        ))
                    })?;
                (
                    std::iter::once(DPNS_TOMBSTONE_DOCUMENT_TYPE)
                        .chain(tombstone_type.consumable_document_type_names())
                        .collect(),
                    SigningScope::DocumentCreate {
                        document_type: tombstone_type,
                    },
                )
            }
        };

        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || {
            self.select_give_up_signing_key(
                owner_identity_id,
                &current_contract,
                &document_types,
                scope,
                &attempts,
            )
        };
        let first_signing_key = select_signing_key().await?;

        let unresolved_key = (*owner_identity_id, target.state.normalized_label.clone());
        let gated = GatedSigner::new(&attempts, self);
        let attempt = AtomicU64::new(0);
        let own_attempt = || Some(attempt.load(Ordering::Relaxed)).filter(|&n| n != 0);
        let hold = || {
            attempt.store(
                self.dpns_operation_gate.hold(unresolved_key.clone()),
                Ordering::Relaxed,
            );
        };
        let held = HoldWhenSigned {
            signer: &gated,
            hold: &hold,
        };
        let sent_error = |error: dash_sdk::Error| {
            if !error.is_state_transition_result_unconfirmed() || gated.removed() {
                self.dpns_operation_gate
                    .release(&unresolved_key, own_attempt());
            }
            if gated.removed() {
                return PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id));
            }
            give_up_error(error, name)
        };

        let (held, sent_error, checked) = (&held, &sent_error, &target);
        let fallback = &AtomicBool::new(false);
        let outcome = attempts
            .sign_with_a_usable_key_after(
                first_signing_key,
                select_signing_key,
                |signing_key| async move {
                    if fallback.swap(true, Ordering::Relaxed)
                        && method == DpnsNameGiveUpMethod::Tombstone
                    {
                        let now = self.dpns_give_up_target(owner_identity_id, name).await?;
                        if now.choices.document_id != *expected_document_id {
                            return Err(reregistered_error(
                                name,
                                now.choices.document_id,
                                expected_document_id,
                            ));
                        }
                    }
                    Ok(match method {
                        DpnsNameGiveUpMethod::Delete => {
                            let DocumentDeleteResult::Deleted(_) = self
                                .sdk
                                .delete_dpns_domain(checked.domain.clone(), &signing_key, held)
                                .await
                                .map_err(sent_error)?;
                            DpnsNameGiveUpOutcome::Deleted
                        }
                        DpnsNameGiveUpMethod::Tombstone => {
                            let tombstone = self
                                .sdk
                                .tombstone_dpns_name(name, *owner_identity_id, signing_key, held)
                                .await
                                .map_err(sent_error)?;
                            DpnsNameGiveUpOutcome::Tombstoned {
                                tombstone_id: tombstone.id(),
                            }
                        }
                    })
                },
            )
            .await?;
        self.dpns_operation_gate
            .release(&unresolved_key, own_attempt());
        self.forget_given_up_dpns_name(owner_identity_id, &target)
            .await;
        self.refresh_identity_after_trade(owner_identity_id, "name give-up")
            .await;
        drop(gated);
        Ok(DpnsNameGivenUp {
            document_id: target.choices.document_id,
            label: target.choices.label,
            outcome,
        })
    }

    /// Durably drop marketplace rows (in-memory then cold-storage lookups) and
    /// finally the identity label for a confirmed give-up.
    pub(super) async fn forget_given_up_dpns_name(
        &self,
        owner_identity_id: &Identifier,
        target: &DpnsGiveUpTarget,
    ) {
        const STORED_ROW_LOOKUPS: usize = 8;

        let label = &target.state.normalized_label;
        let parent = &target.state.normalized_parent_domain_name;
        let same_name = |entry: &DpnsNameStateEntry| {
            entry.wallet_identity_id == *owner_identity_id
                && entry.normalized_label == *label
                && entry.normalized_parent_domain_name == *parent
                && matches!(entry.status, DpnsNameSaleStatus::Owned)
        };

        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let mut removed: BTreeSet<Identifier> = info
            .dpns_name_states
            .values()
            .filter(|entry| same_name(entry))
            .map(|entry| entry.document_id)
            .collect();
        removed.insert(target.choices.document_id);
        let rows = DpnsNameStateChangeSet {
            removed: removed.clone(),
            ..Default::default()
        };
        if let Err(error) = self.persister.withdraw_durably(rows.into()) {
            tracing::error!(
                identity = %owner_identity_id,
                document = %target.choices.document_id,
                "failed to persist row removal of confirmed DPNS give-up; keeping label for sync: {error:?}"
            );
            info.dpns_name_states
                .entry(target.choices.document_id)
                .or_insert_with(|| {
                    target
                        .state
                        .to_entry(*owner_identity_id, DpnsNameSaleStatus::Owned, now_ms())
                });
            return;
        }
        for document_id in &removed {
            info.dpns_name_states.remove(document_id);
        }

        let mut keep_label = true;
        for _ in 0..STORED_ROW_LOOKUPS {
            match self.persister.get_dpns_name_state(owner_identity_id, label) {
                Ok(Some(entry)) if same_name(&entry) && !removed.contains(&entry.document_id) => {
                    let row = DpnsNameStateChangeSet {
                        removed: BTreeSet::from([entry.document_id]),
                        ..Default::default()
                    };
                    if let Err(error) = self.persister.withdraw_durably(row.into()) {
                        tracing::error!(
                            identity = %owner_identity_id,
                            document = %entry.document_id,
                            "failed to remove stored row of given-up DPNS name: {error:?}"
                        );
                        break;
                    }
                    removed.insert(entry.document_id);
                }
                Ok(Some(entry))
                    if matches!(entry.status, DpnsNameSaleStatus::Owned)
                        && entry.normalized_parent_domain_name != *parent =>
                {
                    break;
                }
                Ok(_) => {
                    keep_label = false;
                    break;
                }
                Err(error) => {
                    tracing::warn!(
                        identity = %owner_identity_id,
                        document = %target.choices.document_id,
                        "could not read stored rows of confirmed DPNS give-up: {error}"
                    );
                    break;
                }
            }
        }

        let other_parent_owned = info.dpns_name_states.values().any(|entry| {
            entry.wallet_identity_id == *owner_identity_id
                && entry.normalized_label == *label
                && entry.normalized_parent_domain_name != *parent
                && matches!(entry.status, DpnsNameSaleStatus::Owned)
        });
        if keep_label || other_parent_owned {
            return;
        }

        let Some(managed) = info
            .identity_manager
            .wallet_identity_mut(&self.wallet_id, owner_identity_id)
        else {
            return;
        };
        let previous_names = managed.dpns_names.clone();
        managed.dpns_names.retain(|known| {
            convert_to_homograph_safe_chars(&known.label) != target.state.normalized_label
        });
        if let Err(error) = self
            .persister
            .store_durably(managed.snapshot_changeset().into())
        {
            tracing::error!(
                identity = %owner_identity_id,
                document = %target.choices.document_id,
                "failed to persist label removal of confirmed DPNS give-up: {error:?}"
            );
            managed.dpns_names = previous_names;
        }
    }

    async fn select_give_up_signing_key(
        &self,
        identity_id: &Identifier,
        contract: &DataContract,
        document_type_names: &[&str],
        scope: SigningScope<'_>,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let mut security_levels: Option<Vec<SecurityLevel>> = None;
        for document_type_name in document_type_names {
            let allowed = contract
                .document_type_for_name(document_type_name)
                .map_err(|error| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "DPNS contract has no {document_type_name:?} document type: {error}"
                    ))
                })?
                .security_level_requirement()
                .document_signing_levels();
            security_levels = Some(match security_levels {
                None => allowed,
                Some(levels) => levels.into_iter().filter(|l| allowed.contains(l)).collect(),
            });
        }
        let security_levels = security_levels.unwrap_or_default();
        let identity = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)?
                .identity_manager
                .wallet_identity(&self.wallet_id, identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };
        usable_signing_key(
            &identity,
            signer,
            Purpose::AUTHENTICATION,
            &security_levels,
            &WALLET_SIGNING_KEY_TYPES,
            scope,
            &self.sdk.stopped_key_types(),
        )?
        .cloned()
        .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: *identity_id,
            purposes: vec![Purpose::AUTHENTICATION],
            security_levels,
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a DPNS {} transition", document_type_names.join(" + ")),
        })
    }
}
