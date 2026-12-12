//! Moderate a data contract's users and documents on `IdentityWallet` (protocol version 14).
//!
//! A contract that declares moderation keeps a banlist, a suspension list and/or a warning
//! list, and its document types may let moderators delete, restore and change the fields of
//! their documents; an elected contract's seated team also deletes settled documents
//! together. Each of these is a `ContractUserModeration` transition, which rs-sdk builds, signs
//! and proves (`dash_sdk::platform::transition::contract_user_moderation`), and Drive decides
//! whether it is allowed. This module sends each one for a signing identity this wallet holds,
//! and answers which of the wallet's identities may act on a contract and what they may offer
//! ([`contract_moderation_offer`]), from the owners of those rules: dpp's
//! [`ContractModerationConfig`], [`ElectedModerators`] and document type accessors, and
//! rs-sdk's [`ModerationTeam`] for an elected contract's seated team.
//!
//! What depends on state Drive reads when the transition executes (whether the target is
//! already banned, carries the most warnings, is protected, whether the document exists, is
//! still inside its window or settled, whether a team action still needs approvals) is left
//! to Platform: its refusal reaches the caller with its consensus error, and the proved result
//! of an accepted transition says where things now stand.

use super::signing_key::SignerRef;
use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::moderation_charters::ModerationTeam;
use dash_sdk::platform::transition::contract_user_moderation::{
    ModerateContractUser, ModeratedUserStatus,
};
use dash_sdk::platform::{DocumentQuery, Fetch};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::moderation::{
    ContractDocumentRemoval, ContractModerationConfig, ContractModerationList,
    ContractModerationReason, ElectedModerators, ModerationAbility, SettledDeletionRule,
};
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::{Document, DocumentV0Getters};
use dpp::group::group_action_status::GroupActionStatus;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, TimestampMillis};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use std::sync::Arc;

use crate::error::PlatformWalletError;

use super::contract_fee_claim::moderators_team;
use super::signing_key::SigningAttempts;
use super::*;

/// One of the six moderations of an identity on a contract's lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContractUserModerationKind {
    /// Put the identity on the banlist.
    Ban,
    /// Take the identity off the banlist.
    Unban,
    /// Put the identity on the suspension list until a block time.
    Suspend,
    /// Take the identity off the suspension list.
    Unsuspend,
    /// Add a warning to the identity's entry on the warning list.
    Warn,
    /// Take the identity off the warning list, every warning with it.
    ClearWarnings,
}

impl ContractUserModerationKind {
    /// Every kind, in the order the lists are kept: the banlist's, the suspension list's, the
    /// warning list's.
    pub const ALL: [ContractUserModerationKind; 6] = [
        ContractUserModerationKind::Ban,
        ContractUserModerationKind::Unban,
        ContractUserModerationKind::Suspend,
        ContractUserModerationKind::Unsuspend,
        ContractUserModerationKind::Warn,
        ContractUserModerationKind::ClearWarnings,
    ];

    /// The list the kind edits.
    pub fn list(self) -> ContractModerationList {
        match self {
            ContractUserModerationKind::Ban | ContractUserModerationKind::Unban => {
                ContractModerationList::Banlist
            }
            ContractUserModerationKind::Suspend | ContractUserModerationKind::Unsuspend => {
                ContractModerationList::Suspensions
            }
            ContractUserModerationKind::Warn | ContractUserModerationKind::ClearWarnings => {
                ContractModerationList::Warnings
            }
        }
    }

    /// The ability a seated team needs to edit the kind's list, putting an identity on it or
    /// taking one off: dpp's [`ContractModerationList::ability`], which Drive checks.
    pub fn ability(self) -> ModerationAbility {
        self.list().ability()
    }

    /// The transition's action of this kind against `identity_id`. A ban, a suspension and a
    /// warning carry `reason`; the reversals carry none, and ignore it. A suspension lasts
    /// until `suspend_until`, a block time in milliseconds, which every other kind ignores.
    ///
    /// # Errors
    /// [`PlatformWalletError::InvalidParameter`] for a suspension without `suspend_until`.
    pub fn action(
        self,
        identity_id: Identifier,
        suspend_until: Option<TimestampMillis>,
        reason: ContractModerationReason,
    ) -> Result<ContractUserModerationAction, PlatformWalletError> {
        Ok(match self {
            ContractUserModerationKind::Ban => ContractUserModerationAction::Ban {
                identity_id,
                reason,
            },
            ContractUserModerationKind::Unban => {
                ContractUserModerationAction::Unban { identity_id }
            }
            ContractUserModerationKind::Suspend => ContractUserModerationAction::Suspend {
                identity_id,
                until: suspend_until.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "a suspension needs the block time it lasts until".to_string(),
                    )
                })?,
                reason,
            },
            ContractUserModerationKind::Unsuspend => {
                ContractUserModerationAction::Unsuspend { identity_id }
            }
            ContractUserModerationKind::Warn => ContractUserModerationAction::Warn {
                identity_id,
                reason,
            },
            ContractUserModerationKind::ClearWarnings => {
                ContractUserModerationAction::ClearWarnings { identity_id }
            }
        })
    }
}

/// How an identity moderates a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContractModeratorRole {
    /// The contract owner, who moderates a contract whose declaration names the owner, an
    /// appointed set, or an interim that does ([`ContractModerationConfig::may_moderate`]).
    Owner,
    /// A moderator the contract appoints beside its owner.
    AppointedModerator,
    /// A moderator the interim of an elected contract appoints, until a team is seated.
    InterimModerator,
    /// The leader of an elected contract's seated team.
    TeamLeader,
    /// An active member of an elected contract's seated team.
    TeamMember,
}

/// What a moderator may do to the documents of one document type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentTypeModerationOffer {
    /// Delete a document of the type alone, within its window when it has one
    /// (`moderatorAbilities.delete`, and for a seated team `deleteDocuments` on the type).
    pub delete: bool,
    /// The window in seconds after a document's last modification within which a moderator
    /// deletes it alone (`moderatorAbilities.deleteWithin`); `None` when there is no limit, or
    /// when [`Self::delete`] is not offered.
    pub delete_within_seconds: Option<u32>,
    /// Restore a document of the type a moderator deleted, within a week of its deletion:
    /// the type's deletions keep removal records (`moderatorAbilities.deleteKeepsRecord`) and
    /// the moderator may delete its documents.
    pub restore: bool,
    /// The fields of the type only moderators write that this moderator may change
    /// (`moderatorAbilities.changeFields`, and for a seated team `changeDocumentFields` on the
    /// type). Empty when it may change none.
    pub changeable_fields: BTreeSet<String>,
    /// For a member of a seated team, the rule a proposed deletion of a settled document of
    /// the type must meet (`moderatorAbilities.deleteSettled`): how many members approve, the
    /// leader among them or not. `None` when this moderator may propose none.
    pub settled_deletion: Option<SettledDeletionRule>,
}

impl DocumentTypeModerationOffer {
    /// Whether anything is offered on the type.
    pub fn offers_anything(&self) -> bool {
        self.delete
            || self.restore
            || !self.changeable_fields.is_empty()
            || self.settled_deletion.is_some()
    }
}

/// What one identity of a wallet may do on a contract as its moderator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityModerationOffer {
    /// The identity.
    pub identity_id: Identifier,
    /// How it moderates the contract.
    pub role: ContractModeratorRole,
    /// The moderations of an identity it may send: those of the lists the contract keeps,
    /// and for a seated team only those whose ability the declaration gives it.
    pub user_actions: BTreeSet<ContractUserModerationKind>,
    /// What it may do to the documents of each document type, by name: only the types on
    /// which it may do something.
    pub document_types: BTreeMap<String, DocumentTypeModerationOffer>,
    /// Whether it may approve the team actions other members of the seated team proposed.
    pub approve_team_actions: bool,
}

/// Which identities of a wallet may moderate a contract and what each may do, as the contract
/// and, for an elected contract, the moderation charters contract read when this was asked.
///
/// It names who may sign what, from the contract's declaration and the seated team; whether a
/// given target, document or team action admits the moderation is Drive's to check when the
/// transition is sent, and its refusal comes back with its consensus error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractModerationOffer {
    /// The contract asked about.
    pub contract_id: Identifier,
    /// Who moderates the contract: nobody, its declared moderators, the interim of an
    /// elected contract, or the seated team.
    pub moderators: ModeratorsPotTeam,
    /// The wallet's identities that moderate the contract, in identity id order; empty when
    /// none does.
    pub identities: Vec<IdentityModerationOffer>,
}

/// What a moderator's document deletion left, as its proof shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDocumentDeletion {
    /// The deleted document's id.
    pub document_id: Identifier,
    /// The removal record the deletion left under the contract, with the values it keeps read
    /// under the document type; `None` on a type whose deletions keep no record
    /// (`moderatorAbilities.deleteKeepsRecord: false`), whose proof shows the document gone.
    pub removal: Option<(ContractDocumentRemoval, BTreeMap<String, Value>)>,
    /// The document as it was just before the deletion, serialized under its type
    /// (`Document::serialize`): what a restore takes back, byte for byte.
    pub document_bytes: Vec<u8>,
}

/// The removal record a restore marked, as its proof shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDocumentRestore {
    /// The restored document's id.
    pub document_id: Identifier,
    /// The removal record, now marked restored.
    pub removal: ContractDocumentRemoval,
    /// The values the record keeps, read under the document type.
    pub kept_values: BTreeMap<String, Value>,
}

impl IdentityWallet {
    /// Which of this wallet's signing identities may moderate `contract_id`, and what each
    /// may do.
    ///
    /// Reads the contract and, when it declares elected moderation, the team of its seated
    /// charter (`Sdk::fetch_moderation_team`), then answers with
    /// [`contract_moderation_offer`]. A host offers a moderation only to the identities named
    /// here; Drive still checks it when it is sent. Like that function, it names roles, not
    /// keys.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::Sdk`] when a read fails.
    pub async fn contract_moderation_offer(
        &self,
        contract_id: &Identifier,
    ) -> Result<ContractModerationOffer, PlatformWalletError> {
        let (contract, seated_team) = self.fetch_contract_and_seated_team(contract_id).await?;
        let wallet_identities = self.wallet_signing_identity_ids().await?;
        Ok(contract_moderation_offer(
            &contract,
            seated_team.as_ref(),
            wallet_identities,
        ))
    }

    /// Send one moderation of `target_identity_id` on `contract_id`, signed by
    /// `moderator_identity_id`, an identity this wallet holds, and return the target's status
    /// on the list it edited as the proof shows it (a ban proves every barring list the
    /// contract keeps).
    ///
    /// rs-sdk signs with the moderator's first CRITICAL authentication key without contract
    /// bounds that `signer` can sign with, and waits for the proved status. A ban, a suspension
    /// and a warning store `reason`; a suspension lasts until `suspend_until`, a block time in
    /// milliseconds. The signer is called with the wallet manager lock released.
    ///
    /// # Errors
    /// * [`PlatformWalletError::InvalidParameter`] for a suspension without `suspend_until`;
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures. Platform's refusals keep
    ///   their consensus error: a list the contract does not keep, a signer that does not
    ///   moderate it or a seated team without the ability, a protected or missing target, a
    ///   status the moderation does not fit (already banned, not suspended, the most warnings
    ///   reached, a suspension end not in the future), a seated team's reason its proposal
    ///   does not list.
    #[allow(clippy::too_many_arguments)]
    pub async fn moderate_contract_user_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        target_identity_id: &Identifier,
        kind: ContractUserModerationKind,
        suspend_until: Option<TimestampMillis>,
        reason: ContractModerationReason,
        signer: &S,
    ) -> Result<ModeratedUserStatus, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let action = kind.action(*target_identity_id, suspend_until, reason)?;
        let attempts = SigningAttempts::new(signer);
        let (attempts, action) = (&attempts, &action);
        self.sign_with_a_moderation_key(
            moderator_identity_id,
            attempts,
            |moderator, key| async move {
                Ok(moderator
                    .moderate_contract_user(
                        &self.core.sdk,
                        *contract_id,
                        action.clone(),
                        Some(&key),
                        SignerRef(attempts),
                        None,
                    )
                    .await?)
            },
        )
        .await
    }

    /// Delete document `document_id` of `document_type_name` on `contract_id` as a moderator,
    /// whoever owns it, for `reason`, signed by `moderator_identity_id`, an identity this
    /// wallet holds.
    ///
    /// Reads the contract, and the document as it stands, which it returns serialized so the
    /// caller can keep it for a restore (the removal record holds only its hash). A document
    /// that read proves absent is refused there, before anything is signed: sent, the deletion
    /// would only be a paid refusal. Then rs-sdk signs, broadcasts and waits for the proved
    /// removal record, whose kept values are read under the document type, or, on a type that
    /// keeps no record, the proved absence.
    ///
    /// The read and the broadcast are not atomic. A document deleted between them is refused
    /// by Platform with its consensus error, as before; one created between them under the id
    /// read as absent is not deleted, and the moderator asks again. Both are accepted: the
    /// window is one round trip, and neither loses anything.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::InvalidParameter`] when the contract has no such type;
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::DocumentNotFound`] when the read proves the document absent;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures, Platform's refusals with
    ///   their consensus error: a type moderators may not delete from, a signer that does not
    ///   moderate the contract, a protected owner, a document gone since the read, one past
    ///   the type's window (`DocumentModerationWindowElapsedError`).
    #[allow(clippy::too_many_arguments)]
    pub async fn delete_contract_document_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        reason: ContractModerationReason,
        signer: &S,
    ) -> Result<ContractDocumentDeletion, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // The moderator is read again for each key below; this refuses one the wallet does not
        // hold before anything is read from Platform.
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = Arc::new(self.fetch_moderated_contract(contract_id).await?);
        let document_type = moderated_document_type(&contract, document_type_name)?;
        let query = DocumentQuery::new(Arc::clone(&contract), document_type_name)
            .map_err(|error| {
                PlatformWalletError::InvalidParameter(format!(
                    "cannot read document {document_id} of {document_type_name}: {error}"
                ))
            })?
            .with_document_id(document_id);
        let document = Document::fetch(&self.core.sdk, query)
            .await?
            .ok_or_else(|| PlatformWalletError::DocumentNotFound {
                contract_id: *contract_id,
                document_type_name: document_type_name.to_string(),
                document_id: *document_id,
            })?;
        let document_bytes = document
            .serialize(document_type, &contract, self.core.sdk.version())
            .map_err(dash_sdk::Error::from)?;

        let attempts = SigningAttempts::new(signer);
        let (attempts, reason) = (&attempts, &reason);
        let removal = self
            .sign_with_a_moderation_key(
                moderator_identity_id,
                attempts,
                |moderator_ref, key| async move {
                    Ok(moderator_ref
                        .delete_contract_document(
                            &self.core.sdk,
                            *contract_id,
                            document_type_name.to_string(),
                            *document_id,
                            reason.clone(),
                            Some(&key),
                            SignerRef(attempts),
                            None,
                        )
                        .await?)
                },
            )
            .await?;
        let removal = match removal {
            Some(removal) => {
                let kept_values = removal
                    .kept_values_with_default_budget(document_type)
                    .map_err(dash_sdk::Error::from)?;
                Some((removal, kept_values))
            }
            None => None,
        };
        Ok(ContractDocumentDeletion {
            document_id: *document_id,
            removal,
            document_bytes,
        })
    }

    /// Restore a document of `document_type_name` on `contract_id` that a moderator deleted,
    /// signed by `moderator_identity_id`, an identity this wallet holds: `document_bytes` is
    /// the document as it was, serialized under its type, as
    /// [`Self::delete_contract_document_with_signer`] returns it.
    ///
    /// Reads the contract as it is now, under whose document type the bytes are decoded and
    /// the restore is serialized and proved, then rs-sdk signs, broadcasts and waits for the
    /// removal record, now marked restored.
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::InvalidParameter`] when the contract has no such type or the
    ///   bytes are not a document of it;
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures, Platform's refusals with
    ///   their consensus error: no removal record, one already restored, a restore past the
    ///   week, a document that is not the one deleted, a deletion the seated team approved
    ///   together (`SettledDeletionNotRestorableError`), a unique value taken meanwhile.
    pub async fn restore_contract_document_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_bytes: &[u8],
        signer: &S,
    ) -> Result<ContractDocumentRestore, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // Read again for each key below; refused here before anything is read from Platform.
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = self.fetch_moderated_contract(contract_id).await?;
        let document_type = moderated_document_type(&contract, document_type_name)?;
        let document = Document::from_bytes(document_bytes, document_type, self.core.sdk.version())
            .map_err(|error| {
                PlatformWalletError::InvalidParameter(format!(
                    "the bytes are not a {document_type_name} document: {error}"
                ))
            })?;
        let document_id = document.id();
        let attempts = SigningAttempts::new(signer);
        let (attempts, contract_ref, document_ref) = (&attempts, &contract, &document);
        let removal = self
            .sign_with_a_moderation_key(
                moderator_identity_id,
                attempts,
                |moderator_ref, key| async move {
                    Ok(moderator_ref
                        .restore_contract_document(
                            &self.core.sdk,
                            contract_ref,
                            document_type_name.to_string(),
                            document_ref,
                            Some(&key),
                            SignerRef(attempts),
                            None,
                        )
                        .await?)
                },
            )
            .await?;
        let kept_values = removal
            .kept_values_with_default_budget(document_type)
            .map_err(dash_sdk::Error::from)?;
        Ok(ContractDocumentRestore {
            document_id,
            removal,
            kept_values,
        })
    }

    /// Set the fields `fields_json` names on document `document_id` of `document_type_name` on
    /// `contract_id`, whoever owns it, for `reason`, signed by `moderator_identity_id`, an
    /// identity this wallet holds, and return the document as it now stands.
    ///
    /// `fields_json` is a JSON object keyed by top-level property name, a `null` removing the
    /// field; its values are read as a document create reads its properties (identifiers as
    /// base58, byte arrays as base64 or hex), under the document type of the contract read
    /// here.
    ///
    /// # Errors
    /// * [`PlatformWalletError::InvalidParameter`] for `fields_json` that is not a JSON object,
    ///   or a contract without such a type;
    /// * [`PlatformWalletError::ContractNotFound`] when Platform holds no such contract;
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures, Platform's refusals with
    ///   their consensus error: a field the type does not keep for its moderators, a signer
    ///   that does not moderate the contract, a seated team without `changeDocumentFields`, a
    ///   change that leaves the document outside its schema.
    #[allow(clippy::too_many_arguments)]
    pub async fn change_contract_document_fields_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        fields_json: &str,
        reason: ContractModerationReason,
        signer: &S,
    ) -> Result<Document, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let mut fields: BTreeMap<String, Value> =
            serde_json::from_str::<serde_json::Value>(fields_json)
                .and_then(serde_json::from_value)
                .map_err(|error| {
                    PlatformWalletError::InvalidParameter(format!(
                        "the fields must be a JSON object keyed by property name: {error}"
                    ))
                })?;
        // Read again for each key below; refused here before the contract is read.
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = self.fetch_moderated_contract(contract_id).await?;
        moderated_document_type(&contract, document_type_name)?
            .sanitize_document_properties(&mut fields);
        let attempts = SigningAttempts::new(signer);
        let (attempts, fields, reason) = (&attempts, &fields, &reason);
        self.sign_with_a_moderation_key(
            moderator_identity_id,
            attempts,
            |moderator, key| async move {
                Ok(moderator
                    .change_contract_document_fields(
                        &self.core.sdk,
                        *contract_id,
                        document_type_name.to_string(),
                        *document_id,
                        fields.clone(),
                        reason.clone(),
                        Some(&key),
                        SignerRef(attempts),
                        None,
                    )
                    .await?)
            },
        )
        .await
    }

    /// Propose, as a member of the seated team of `contract_id`, the deletion of settled
    /// document `document_id` of `document_type_name`, for `reason`, signed by
    /// `moderator_identity_id`, an identity this wallet holds. Returns the team action's id,
    /// which the other members approve, and its status as the proof shows it: active while
    /// the approvals fall short of the type's rule, closed once the document is gone.
    ///
    /// # Errors
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures, Platform's refusals with
    ///   their consensus error: a type without `deleteSettled`, no seated team, a signer not on
    ///   it, a reason the team's proposal does not list, a document not settled yet, one
    ///   created before a member the leader added (`ContractTeamMemberAddedAfterDocumentError`).
    #[allow(clippy::too_many_arguments)]
    pub async fn propose_settled_contract_document_deletion_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        document_type_name: &str,
        document_id: &Identifier,
        reason: ContractModerationReason,
        signer: &S,
    ) -> Result<(Identifier, GroupActionStatus), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = SigningAttempts::new(signer);
        let (attempts, reason) = (&attempts, &reason);
        self.sign_with_a_moderation_key(
            moderator_identity_id,
            attempts,
            |moderator, key| async move {
                Ok(moderator
                    .delete_settled_contract_document(
                        &self.core.sdk,
                        *contract_id,
                        document_type_name.to_string(),
                        *document_id,
                        reason.clone(),
                        Some(&key),
                        SignerRef(attempts),
                        None,
                    )
                    .await?)
            },
        )
        .await
    }

    /// Approve, as a member of the seated team of `contract_id`, team action `action_id`
    /// another member proposed, signed by `moderator_identity_id`, an identity this wallet
    /// holds. Returns the action's status as the proof shows it: active while the approvals
    /// still fall short of the rule, closed once the action ran.
    ///
    /// # Errors
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `moderator_identity_id`;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures, Platform's refusals with
    ///   their consensus error: no such action, one this member already approved, one already
    ///   closed, a document changed since the proposal, a member added after the document.
    pub async fn approve_contract_team_action_with_signer<S>(
        &self,
        moderator_identity_id: &Identifier,
        contract_id: &Identifier,
        action_id: &Identifier,
        signer: &S,
    ) -> Result<GroupActionStatus, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = SigningAttempts::new(signer);
        let attempts = &attempts;
        self.sign_with_a_moderation_key(
            moderator_identity_id,
            attempts,
            |moderator, key| async move {
                Ok(moderator
                    .approve_contract_team_action(
                        &self.core.sdk,
                        *contract_id,
                        *action_id,
                        Some(&key),
                        SignerRef(attempts),
                        None,
                    )
                    .await?)
            },
        )
        .await
    }

    /// `contract_id` as Platform holds it now, registered with the SDK's context provider for
    /// the proof of the moderation that follows.
    async fn fetch_moderated_contract(
        &self,
        contract_id: &Identifier,
    ) -> Result<DataContract, PlatformWalletError> {
        let contract = DataContract::fetch(&self.core.sdk, *contract_id)
            .await?
            .ok_or(PlatformWalletError::ContractNotFound {
                contract_id: *contract_id,
            })?;
        self.register_contract_for_proof_verification(&contract);
        Ok(contract)
    }
}

/// The document type `document_type_name` of `contract`.
fn moderated_document_type<'a>(
    contract: &'a DataContract,
    document_type_name: &str,
) -> Result<DocumentTypeRef<'a>, PlatformWalletError> {
    contract
        .document_type_for_name(document_type_name)
        .map_err(|error| {
            PlatformWalletError::InvalidParameter(format!(
                "contract {} has no document type {document_type_name}: {error}",
                contract.id()
            ))
        })
}

/// How one candidate moderates, and with what authority: the declared moderators hold every
/// ability the contract backs, a seated team only those its declaration gives it.
enum Authority<'a> {
    Declared,
    Seated(&'a ElectedModerators),
}

impl Authority<'_> {
    /// Whether the authority holds `ability` on `document_type_name`, or on some moderated
    /// type when `None` (the lists are contract-wide): [`ElectedModerators::allows`] and
    /// [`ElectedModerators::allows_on_any_type`] for a seated team.
    fn holds(&self, ability: ModerationAbility, document_type_name: Option<&str>) -> bool {
        match (self, document_type_name) {
            (Authority::Declared, _) => true,
            (Authority::Seated(elected), Some(name)) => elected.allows(name, ability),
            (Authority::Seated(elected), None) => elected.allows_on_any_type(ability),
        }
    }
}

/// Which of `candidates` may moderate `contract` and what each may do, given the team of the
/// contract's seated charter (`seated_team`, read only for a contract that declares elected
/// moderation; ignored for any other).
///
/// Who moderates is the choice Drive makes: the leader and the active members of a seated
/// team ([`ModerationTeam::contains`]) once an elected contract has one, otherwise whoever the
/// declaration lets moderate ([`ContractModerationConfig::may_moderate`]). Then:
/// * the moderations of an identity are those of the lists the contract keeps
///   ([`ContractModerationConfig::keeps`]), for a seated team only with the list's ability
///   on some moderated type ([`ElectedModerators::allows_on_any_type`]);
/// * a document type offers deletion when its moderators may delete its documents
///   (`documents_can_be_deleted_by_moderators`) and, for a seated team, it holds
///   `deleteDocuments` on the type ([`ElectedModerators::allows`]); restoring when it also
///   keeps removal records (`moderator_deletions_keep_records`); the fields it keeps for its
///   moderators (`moderator_changeable_fields`) with `changeDocumentFields` for a seated team;
///   and, to a seated team holding `deleteDocuments` on it, the proposal of a settled
///   document's deletion under its rule (`moderator_settled_deletion`, beside a
///   `deleteWithin` window);
/// * only a seated team's members approve team actions.
///
/// It is role-based, not key-based: a candidate is named by how it moderates the contract,
/// whether or not the wallet's signer holds a key it can sign with. A moderation needs a
/// CRITICAL authentication key without contract bounds; a named identity without one fails
/// when the moderation is sent, and a host shows that error where it was asked for.
pub fn contract_moderation_offer(
    contract: &DataContract,
    seated_team: Option<&ModerationTeam>,
    candidates: impl IntoIterator<Item = Identifier>,
) -> ContractModerationOffer {
    let candidates: BTreeSet<Identifier> = candidates.into_iter().collect();
    let moderators = moderators_team(contract, seated_team);
    let identities = match contract.config().moderation() {
        None => Vec::new(),
        Some(moderation) => candidates
            .into_iter()
            .filter_map(|candidate| identity_offer(contract, moderation, seated_team, candidate))
            .collect(),
    };
    ContractModerationOffer {
        contract_id: contract.id(),
        moderators,
        identities,
    }
}

/// What `candidate` may do on `contract`, which declares `moderation`; `None` when it does
/// not moderate the contract.
fn identity_offer(
    contract: &DataContract,
    moderation: &ContractModerationConfig,
    seated_team: Option<&ModerationTeam>,
    candidate: Identifier,
) -> Option<IdentityModerationOffer> {
    let owner_id = contract.owner_id();
    let elected = moderation.moderators.elected();
    let (role, authority) = match (elected, seated_team) {
        (Some(elected), Some(team)) => {
            if !team.contains(&candidate) {
                return None;
            }
            let role = if candidate == team.leader_id {
                ContractModeratorRole::TeamLeader
            } else {
                ContractModeratorRole::TeamMember
            };
            (role, Authority::Seated(elected))
        }
        _ => {
            if !moderation.may_moderate(&owner_id, &candidate) {
                return None;
            }
            let role = if candidate == owner_id {
                ContractModeratorRole::Owner
            } else if elected.is_some() {
                ContractModeratorRole::InterimModerator
            } else {
                ContractModeratorRole::AppointedModerator
            };
            (role, Authority::Declared)
        }
    };
    let seated = matches!(authority, Authority::Seated(_));

    let user_actions = ContractUserModerationKind::ALL
        .into_iter()
        .filter(|kind| moderation.keeps(kind.list()) && authority.holds(kind.ability(), None))
        .collect();

    let document_types = contract
        .document_types()
        .iter()
        .filter_map(|(name, document_type)| {
            let document_type = document_type.as_ref();
            let deletes = document_type.documents_can_be_deleted_by_moderators()
                && authority.holds(ModerationAbility::DeleteDocuments, Some(name));
            let changeable_fields =
                if authority.holds(ModerationAbility::ChangeDocumentFields, Some(name)) {
                    document_type.moderator_changeable_fields().clone()
                } else {
                    BTreeSet::new()
                };
            // The window bounds a deletion, so it is offered only beside one
            let delete_within_seconds = if deletes {
                document_type.documents_can_be_deleted_by_moderators_for()
            } else {
                None
            };
            let settled_deletion = if seated && deletes && delete_within_seconds.is_some() {
                document_type.moderator_settled_deletion()
            } else {
                None
            };
            let offer = DocumentTypeModerationOffer {
                delete: deletes,
                delete_within_seconds,
                restore: deletes && document_type.moderator_deletions_keep_records(),
                changeable_fields,
                settled_deletion,
            };
            offer.offers_anything().then(|| (name.clone(), offer))
        })
        .collect();

    Some(IdentityModerationOffer {
        identity_id: candidate,
        role,
        user_actions,
        document_types,
        approve_team_actions: seated,
    })
}

#[cfg(test)]
mod tests;
