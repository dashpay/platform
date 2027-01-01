//! Giving up a DPNS name a wallet identity holds, from protocol version 15: a delete, which
//! frees the name for anybody to register again, or a tombstone, which removes it and keeps
//! anybody from registering it again.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::documents::transitions::DocumentDeleteResult;
use dash_sdk::platform::dpns_usernames::{convert_to_homograph_safe_chars, normalize_dpns_label};
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::DataContract;
use dpp::prelude::Identifier;
use dpp::ProtocolError;

use crate::changeset::{
    DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry, DpnsNameStateKey,
};
use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};
use crate::write_evidence::{WriteStep, Written};

use super::super::gated_signer::GatedSigner;
use super::super::signing_key::SigningAttempts;
use super::super::{usable_signing_key, SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::{now_ms, DpnsDomainState, IdentityWallet, DPNS_DOCUMENT_TYPE};

const DPNS_TOMBSTONE_DOCUMENT_TYPE: &str = "tombstone";

/// The way the identity holding a DPNS name gives it up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameGiveUpMethod {
    /// The name's `domain` document is deleted: the name is free again, and anybody may
    /// register it.
    Delete,
    /// A `tombstone` document takes the name's place: the name is gone and nobody can
    /// register it again. Nobody can undo it, the identity that created it included.
    Tombstone,
}

/// Which ways the network accepts for giving up one name a wallet identity holds
/// ([`IdentityWallet::dpns_name_give_up_choices`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameGiveUpChoices {
    /// The name's `domain` document id.
    pub document_id: Identifier,
    /// Display label, as the `domain` document carries it (e.g. "Alice").
    pub label: String,
    /// Whether [`DpnsNameGiveUpMethod::Delete`] is accepted. `false` for a contested name.
    pub can_delete: bool,
    /// Whether [`DpnsNameGiveUpMethod::Tombstone`] is accepted.
    pub can_tombstone: bool,
}

impl DpnsNameGiveUpChoices {
    /// Whether the network accepts `method` for this name.
    pub fn allows(&self, method: DpnsNameGiveUpMethod) -> bool {
        match method {
            DpnsNameGiveUpMethod::Delete => self.can_delete,
            DpnsNameGiveUpMethod::Tombstone => self.can_tombstone,
        }
    }
}

/// A name given up, as the network confirmed it ([`IdentityWallet::give_up_dpns_name`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpnsNameGivenUp {
    /// The `domain` document checked before signing.
    pub document_id: Identifier,
    /// Display label of the name given up.
    pub label: String,
    /// How it was given up, as the network confirmed it.
    pub outcome: DpnsNameGiveUpOutcome,
}

/// How a name was given up, as the network confirmed it: a tombstone always carries the id
/// of the tombstone stored, and a delete carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpnsNameGiveUpOutcome {
    /// The name's `domain` document was deleted.
    Deleted,
    /// A tombstone took the name's place.
    Tombstoned {
        /// The id of the tombstone document the network stored.
        tombstone_id: Identifier,
    },
}

impl DpnsNameGiveUpOutcome {
    /// The method that gave the name up.
    pub fn method(&self) -> DpnsNameGiveUpMethod {
        match self {
            Self::Deleted => DpnsNameGiveUpMethod::Delete,
            Self::Tombstoned { .. } => DpnsNameGiveUpMethod::Tombstone,
        }
    }
}

/// Whether a host clears its main-name pick for an identity after the network confirmed that the
/// identity gave up `given_up_name`: true exactly when `main_name` names the same DPNS name.
///
/// The pick is the host's own preference, not wallet state. Kept after a give-up, it would
/// become the main name again, unseen, if the identity ever registered the deleted name anew.
/// Pure, so a host may read it before a give-up (to say the name is its main name); only
/// clearing the pick waits for [`IdentityWallet::give_up_dpns_name`] to return success,
/// never an error: a give-up that is not confirmed leaves the name, and the pick, as they were.
pub fn give_up_clears_main_dpns_name(main_name: &str, given_up_name: &str) -> bool {
    let main = normalize_dpns_label(main_name);
    !main.is_empty() && main == normalize_dpns_label(given_up_name)
}

/// A name the wallet checked before giving it up: what the network accepts for it, and the
/// `domain` document it read, raw and as marketplace state.
pub(super) struct DpnsGiveUpTarget {
    pub(super) choices: DpnsNameGiveUpChoices,
    /// The `domain` document read when the choices were: a delete is built for this very
    /// document, never for one read again by the name.
    pub(super) domain: Document,
    pub(super) state: DpnsDomainState,
}

/// Serializes DPNS marketplace mutations and sync reconciliation for one wallet, across its
/// cloned handles, and remembers the give-ups that were sent but not confirmed.
#[derive(Debug, Default)]
pub(crate) struct DpnsOperationGate {
    gate: tokio::sync::Mutex<()>,
    unresolved_give_ups: std::sync::Mutex<BTreeMap<(Identifier, String), u64>>,
    attempts: std::sync::atomic::AtomicU64,
}

impl DpnsOperationGate {
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }

    fn unresolved(&self) -> std::sync::MutexGuard<'_, BTreeMap<(Identifier, String), u64>> {
        self.unresolved_give_ups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn hold(&self, key: (Identifier, String)) -> u64 {
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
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

/// The host's signer for a give-up (already gated on the wallet's generation), calling
/// `hold` once a signature returns: from then the signed transition can leave the wallet, so
/// the give-up must be held as unresolved even if the call is dropped before its result.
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

/// The outcome of a give-up by delete, with what the delete's wait established. The result's
/// type fixes the step: only the delete of a `domain` document returns it.
pub(super) fn name_deleted(
    waited: TypedWaitResult<DocumentDeleteResult>,
) -> Written<DpnsNameGiveUpOutcome> {
    Written::waited(WriteStep::DpnsNameDelete, waited)
        .map(|DocumentDeleteResult::Deleted(_)| DpnsNameGiveUpOutcome::Deleted)
}

/// The outcome of a give-up by tombstone, with what the wait for the tombstone established.
/// The result's type fixes the step: only the create of a tombstone returns the stored
/// document.
pub(super) fn name_tombstoned(waited: TypedWaitResult<Document>) -> Written<DpnsNameGiveUpOutcome> {
    Written::waited(WriteStep::DpnsNameTombstone, waited).map(|tombstone| {
        DpnsNameGiveUpOutcome::Tombstoned {
            tombstone_id: tombstone.id(),
        }
    })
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

/// The security levels the one key signing a give-up acting on `document_type_names` of
/// `contract` may have: those of the strongest requirement among the types, as Platform takes
/// for the batch.
pub(super) fn give_up_signing_levels(
    contract: &DataContract,
    document_type_names: &[&str],
) -> Result<Vec<SecurityLevel>, PlatformWalletError> {
    let requirements = document_type_names
        .iter()
        .map(|document_type_name| {
            contract
                .document_type_for_name(document_type_name)
                .map(|document_type| document_type.security_level_requirement())
                .map_err(|error| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "DPNS contract has no {document_type_name:?} document type: {error}"
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SecurityLevel::strongest(requirements).document_signing_levels())
}

impl IdentityWallet {
    /// Which ways the network accepts for `owner_identity_id` to give up `name` ("alice" or
    /// "alice.dash"): a delete, a tombstone, or either. Nothing is signed or broadcast.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::Sdk`] holding the SDK's protocol version refusal when a
    ///   verified answer shows the network below protocol version 15, where no name can be
    ///   given up, or when the network's version could not be learned.
    /// - [`PlatformWalletError::DpnsNameNotFound`] when the name is not registered.
    /// - [`PlatformWalletError::InvalidParameter`] when another identity holds the name.
    pub async fn dpns_name_give_up_choices(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
    ) -> WalletResult<DpnsNameGiveUpChoices> {
        self.dpns_give_up_target(owner_identity_id, name)
            .await
            .map(|target| target.choices)
    }

    async fn dpns_give_up_target(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
    ) -> WalletResult<DpnsGiveUpTarget> {
        let key = (*owner_identity_id, normalize_dpns_label(name));
        let seen = self.operations.dpns_operation_gate.holder(&key);
        let options = self
            .core
            .sdk
            .dpns_name_give_up_options(name)
            .await
            .map_err(|error| {
                let error = give_up_error(error, name);
                // An earlier give-up of the name that is still held may execute.
                if self.operations.dpns_operation_gate.holder(&key).is_some() {
                    error
                } else {
                    error.before_dispatch()
                }
            })?;
        let Some(options) = options else {
            self.operations.dpns_operation_gate.release(&key, seen);
            return Err(PlatformWalletError::DpnsNameNotFound {
                name: name.to_string(),
            });
        };
        let state = DpnsDomainState::from_document(&options.domain)?;
        let owner_id = options.domain.owner_id();
        if owner_id != *owner_identity_id {
            self.operations.dpns_operation_gate.release(&key, seen);
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} is owned by {owner_id}, not by {owner_identity_id}"
            )));
        }
        if self.operations.dpns_operation_gate.holder(&key).is_some() {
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

    /// Give up `name` ("alice" or "alice.dash"), held by the wallet identity
    /// `owner_identity_id`, by `method`. `expected_document_id` is the `domain` document the
    /// caller showed its user, from [`Self::dpns_name_give_up_choices`].
    ///
    /// Before anything is signed the name is read again: the network must serve the feature
    /// (protocol version 15, and an SDK not pinned below it), the name must be registered, held by
    /// `owner_identity_id` and still be `expected_document_id` (a replacement registration this
    /// read detects is refused before signing; see below for what a tombstone consumes at
    /// execution), and the network must accept `method` for it (a contested name can only be
    /// tombstoned). The signing key is selected on the owner, as for the other DPNS writes.
    ///
    /// One call sends one state transition: the delete of the name's `domain` document, or the
    /// create of a tombstone, which removes the domain when it executes. The evidence is what
    /// its wait established, under [`WriteStep::DpnsNameDelete`] or
    /// [`WriteStep::DpnsNameTombstone`].
    pub async fn give_up_dpns_name<S>(
        &self,
        owner_identity_id: &Identifier,
        name: &str,
        expected_document_id: &Identifier,
        method: DpnsNameGiveUpMethod,
        signer: &S,
    ) -> WalletResult<Written<DpnsNameGivenUp>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _operation = self.operations.dpns_operation_gate.lock().await;
        let target = self.dpns_give_up_target(owner_identity_id, name).await?;
        if target.choices.document_id != *expected_document_id {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "DPNS name {name:?} was registered again since it was checked (document {} \
                 instead of {expected_document_id}): check it again before giving it up",
                target.choices.document_id
            )));
        }
        if !target.choices.allows(method) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the network does not accept {method:?} for DPNS name {name:?}: a contested \
                 name can only be tombstoned"
            )));
        }
        let current_contract = self
            .core
            .sdk
            .fetch_current_dpns_contract()
            .await
            .map_err(|error| give_up_error(error, name).before_dispatch())?;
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
                            "DPNS contract has no {DPNS_TOMBSTONE_DOCUMENT_TYPE:?} document \
                             type: {error}"
                        ))
                        .before_dispatch()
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
        let first_signing_key = select_signing_key()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        let unresolved_key = (*owner_identity_id, target.state.normalized_label.clone());
        let gated = GatedSigner::new(&attempts, self);
        let attempt = std::sync::atomic::AtomicU64::new(0);
        let own_attempt =
            || Some(attempt.load(std::sync::atomic::Ordering::Relaxed)).filter(|n| *n != 0);
        let hold = || {
            attempt.store(
                self.operations
                    .dpns_operation_gate
                    .hold(unresolved_key.clone()),
                std::sync::atomic::Ordering::Relaxed,
            );
        };
        let held = HoldWhenSigned {
            signer: &gated,
            hold: &hold,
        };
        let sent_error = |error: dash_sdk::Error| {
            if !error.is_state_transition_result_unconfirmed() || gated.removed() {
                self.operations
                    .dpns_operation_gate
                    .release(&unresolved_key, own_attempt());
            }
            if gated.removed() {
                return PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.core.wallet_id,
                ));
            }
            attempts.before_dispatch_unless_signed(give_up_error(error, name))
        };
        let (held, sent_error, checked) = (&held, &sent_error, &target);
        let fallback = &std::sync::atomic::AtomicBool::new(false);
        let Written {
            value: outcome,
            evidence,
        } = attempts
            .sign_with_a_usable_key_after(
                first_signing_key,
                select_signing_key,
                |signing_key| async move {
                    let is_fallback = fallback.swap(true, std::sync::atomic::Ordering::Relaxed);
                    if is_fallback && method == DpnsNameGiveUpMethod::Tombstone {
                        let now = self.dpns_give_up_target(owner_identity_id, name).await?;
                        if now.choices.document_id != *expected_document_id {
                            return Err(PlatformWalletError::InvalidParameter(format!(
                                "DPNS name {name:?} was registered again since it was checked \
                                 (document {} instead of {expected_document_id}): check it \
                                 again before giving it up",
                                now.choices.document_id
                            )));
                        }
                    }
                    Ok(match method {
                        DpnsNameGiveUpMethod::Delete => name_deleted(
                            self.core
                                .sdk
                                .delete_dpns_domain_with_wait_result(
                                    checked.domain.clone(),
                                    &signing_key,
                                    held,
                                )
                                .await
                                .map_err(sent_error)?,
                        ),
                        DpnsNameGiveUpMethod::Tombstone => name_tombstoned(
                            self.core
                                .sdk
                                .tombstone_dpns_name_with_wait_result(
                                    name,
                                    *owner_identity_id,
                                    signing_key,
                                    held,
                                )
                                .await
                                .map_err(sent_error)?,
                        ),
                    })
                },
            )
            .await?;
        self.operations
            .dpns_operation_gate
            .release(&unresolved_key, own_attempt());
        self.forget_given_up_dpns_name(owner_identity_id, &target)
            .await;
        self.refresh_identity_after_trade(owner_identity_id, "name give-up")
            .await;
        drop(gated);
        Ok(Written {
            value: DpnsNameGivenUp {
                document_id: target.choices.document_id,
                label: target.choices.label,
                outcome,
            },
            evidence,
        })
    }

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
        let Ok(mut info) = self.core.ledger().write().await else {
            return;
        };
        let mut removed: BTreeSet<DpnsNameStateKey> = info
            .dpns_name_states
            .values()
            .filter(|entry| same_name(entry))
            .map(DpnsNameStateEntry::key)
            .collect();
        let target_key = (*owner_identity_id, target.choices.document_id);
        removed.insert(target_key);
        let rows = DpnsNameStateChangeSet {
            removed: removed.clone(),
            ..Default::default()
        };
        if let Err(error) = self.persister.store(rows.into()) {
            tracing::error!(
                identity = %owner_identity_id,
                document = %target.choices.document_id,
                "failed to persist the row removal of a confirmed DPNS name give-up; keeping \
                 the label and a row of the name so the next marketplace sync removes both: \
                 {error:?}"
            );
            info.dpns_name_states.entry(target_key).or_insert_with(|| {
                target
                    .state
                    .to_entry(*owner_identity_id, DpnsNameSaleStatus::Owned, now_ms())
            });
            return;
        }
        for key in &removed {
            info.dpns_name_states.remove(key);
        }

        let mut keep_label = true;
        for _ in 0..STORED_ROW_LOOKUPS {
            match self.persister.get_dpns_name_state(owner_identity_id, label) {
                Ok(Some(entry)) if same_name(&entry) && !removed.contains(&entry.key()) => {
                    let row = DpnsNameStateChangeSet {
                        removed: BTreeSet::from([entry.key()]),
                        ..Default::default()
                    };
                    if let Err(error) = self.persister.store(row.into()) {
                        tracing::error!(
                            identity = %owner_identity_id,
                            document = %entry.document_id,
                            "failed to remove a stored row of a given-up DPNS name; keeping \
                             the label for the next marketplace sync: {error:?}"
                        );
                        break;
                    }
                    removed.insert(entry.key());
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
                        "could not read the stored rows of a confirmed DPNS name give-up; \
                         keeping the label so the next marketplace sync finishes the removal: \
                         {error}"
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
            .wallet_identity_mut(&self.core.wallet_id, owner_identity_id)
        else {
            return;
        };
        let previous_names = managed.dpns_names.clone();
        managed.dpns_names.retain(|known| {
            convert_to_homograph_safe_chars(&known.label) != target.state.normalized_label
        });
        if let Err(error) = self.persister.store(managed.snapshot_changeset().into()) {
            tracing::error!(
                identity = %owner_identity_id,
                document = %target.choices.document_id,
                "failed to persist the label removal of a confirmed DPNS name give-up; \
                 keeping the label so the next marketplace sync removes the name: {error:?}"
            );
            managed.dpns_names = previous_names;
            return;
        }
        managed.note_snapshot_stored();
    }

    async fn select_give_up_signing_key(
        &self,
        identity_id: &Identifier,
        contract: &DataContract,
        document_type_names: &[&str],
        scope: SigningScope<'_>,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> WalletResult<IdentityPublicKey> {
        let security_levels = give_up_signing_levels(contract, document_type_names)?;
        let identity = {
            self.core
                .ledger()
                .read()
                .await?
                .identity_manager
                .wallet_identity(&self.core.wallet_id, identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };
        usable_signing_key(
            &identity,
            signer,
            Purpose::AUTHENTICATION,
            &security_levels,
            &WALLET_SIGNING_KEY_TYPES,
            scope,
            &self.core.sdk.stopped_key_types(),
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
