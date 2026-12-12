//! Moderate a data contract's users and documents on `IdentityWallet` (protocol version 14).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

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

use crate::error::PlatformWalletError;

use super::contract_fee_claim::moderators_team;
use super::signing_key::SigningAttempts;
use super::tx_pipeline::SignerRef;
use super::*;

/// One of the six moderations of an identity on a contract's lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContractUserModerationKind {
    Ban,
    Unban,
    Suspend,
    Unsuspend,
    Warn,
    ClearWarnings,
}

impl ContractUserModerationKind {
    /// Every kind in list order (banlist, suspension list, warning list).
    pub const ALL: [ContractUserModerationKind; 6] = [
        Self::Ban,
        Self::Unban,
        Self::Suspend,
        Self::Unsuspend,
        Self::Warn,
        Self::ClearWarnings,
    ];

    /// The list this kind edits.
    pub fn list(self) -> ContractModerationList {
        match self {
            Self::Ban | Self::Unban => ContractModerationList::Banlist,
            Self::Suspend | Self::Unsuspend => ContractModerationList::Suspensions,
            Self::Warn | Self::ClearWarnings => ContractModerationList::Warnings,
        }
    }

    /// The ability a seated team needs to edit this kind's list.
    pub fn ability(self) -> ModerationAbility {
        self.list().ability()
    }

    /// Build the transition action for `identity_id`; requires `suspend_until` for `Suspend`.
    pub fn action(
        self,
        identity_id: Identifier,
        suspend_until: Option<TimestampMillis>,
        reason: ContractModerationReason,
    ) -> Result<ContractUserModerationAction, PlatformWalletError> {
        Ok(match self {
            Self::Ban => ContractUserModerationAction::Ban {
                identity_id,
                reason,
            },
            Self::Unban => ContractUserModerationAction::Unban { identity_id },
            Self::Suspend => ContractUserModerationAction::Suspend {
                identity_id,
                until: suspend_until.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "a suspension needs the block time it lasts until".to_string(),
                    )
                })?,
                reason,
            },
            Self::Unsuspend => ContractUserModerationAction::Unsuspend { identity_id },
            Self::Warn => ContractUserModerationAction::Warn {
                identity_id,
                reason,
            },
            Self::ClearWarnings => ContractUserModerationAction::ClearWarnings { identity_id },
        })
    }
}

/// How an identity moderates a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContractModeratorRole {
    Owner,
    AppointedModerator,
    InterimModerator,
    TeamLeader,
    TeamMember,
}

/// What a moderator may do to the documents of one document type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentTypeModerationOffer {
    pub delete: bool,
    pub delete_within_seconds: Option<u32>,
    pub restore: bool,
    pub changeable_fields: BTreeSet<String>,
    pub settled_deletion: Option<SettledDeletionRule>,
}

impl DocumentTypeModerationOffer {
    /// Whether anything is offered on this document type.
    pub fn offers_anything(&self) -> bool {
        self.delete
            || self.restore
            || !self.changeable_fields.is_empty()
            || self.settled_deletion.is_some()
    }
}

/// What one wallet identity may do on a contract as its moderator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityModerationOffer {
    pub identity_id: Identifier,
    pub role: ContractModeratorRole,
    pub user_actions: BTreeSet<ContractUserModerationKind>,
    pub document_types: BTreeMap<String, DocumentTypeModerationOffer>,
    pub approve_team_actions: bool,
}

/// Which wallet identities may moderate a contract and what each may do (role-based, not key-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractModerationOffer {
    pub contract_id: Identifier,
    pub moderators: ModeratorsPotTeam,
    pub identities: Vec<IdentityModerationOffer>,
}

/// Proved result of a moderator's document deletion.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDocumentDeletion {
    pub document_id: Identifier,
    pub removal: Option<(ContractDocumentRemoval, BTreeMap<String, Value>)>,
    /// Pre-deletion document bytes serialized under its type (input to restore).
    pub document_bytes: Vec<u8>,
}

/// Proved removal record marked restored.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDocumentRestore {
    pub document_id: Identifier,
    pub removal: ContractDocumentRemoval,
    pub kept_values: BTreeMap<String, Value>,
}

impl IdentityWallet {
    /// Which of this wallet's signing identities may moderate `contract_id`, and what each may do.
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

    /// Send a user moderation action against `target_identity_id` on `contract_id`.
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
                        &self.sdk,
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

    /// Delete `document_id` of `document_type_name` on `contract_id` as a moderator, returning
    /// the pre-deletion serialized bytes so the caller can later restore it.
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
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = self.fetch_and_register_contract(*contract_id).await?;
        let document_type = moderated_document_type(&contract, document_type_name)?;
        let query = DocumentQuery::new(Arc::clone(&contract), document_type_name)
            .map_err(|error| {
                PlatformWalletError::InvalidParameter(format!(
                    "cannot read document {document_id} of {document_type_name}: {error}"
                ))
            })?
            .with_document_id(document_id);
        let document = Document::fetch(&self.sdk, query).await?.ok_or_else(|| {
            PlatformWalletError::DocumentNotFound {
                contract_id: *contract_id,
                document_type_name: document_type_name.to_string(),
                document_id: *document_id,
            }
        })?;
        let document_bytes = document
            .serialize(document_type, &contract, self.sdk.version())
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
                            &self.sdk,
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
        let removal = removal
            .map(|r| {
                let kept = r
                    .kept_values_with_default_budget(document_type)
                    .map_err(dash_sdk::Error::from)?;
                Ok::<_, PlatformWalletError>((r, kept))
            })
            .transpose()?;
        Ok(ContractDocumentDeletion {
            document_id: *document_id,
            removal,
            document_bytes,
        })
    }

    /// Restore a moderator-deleted document from `document_bytes`.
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
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = self.fetch_and_register_contract(*contract_id).await?;
        let document_type = moderated_document_type(&contract, document_type_name)?;
        let document = Document::from_bytes(document_bytes, document_type, self.sdk.version())
            .map_err(|error| {
                PlatformWalletError::InvalidParameter(format!(
                    "the bytes are not a {document_type_name} document: {error}"
                ))
            })?;
        let document_id = document.id();
        let attempts = SigningAttempts::new(signer);
        let (attempts, contract_ref, document_ref) = (&attempts, contract.as_ref(), &document);
        let removal = self
            .sign_with_a_moderation_key(
                moderator_identity_id,
                attempts,
                |moderator_ref, key| async move {
                    Ok(moderator_ref
                        .restore_contract_document(
                            &self.sdk,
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

    /// Update moderator-changeable fields (`fields_json`) on `document_id`.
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
        self.wallet_signing_identity(moderator_identity_id).await?;
        let contract = self.fetch_and_register_contract(*contract_id).await?;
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
                        &self.sdk,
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

    /// Propose deletion of settled document `document_id` as a seated-team member.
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
                        &self.sdk,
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

    /// Approve a seated-team action `action_id` proposed by another member.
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
                        &self.sdk,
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
}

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

enum Authority<'a> {
    Declared,
    Seated(&'a ElectedModerators),
}

impl Authority<'_> {
    fn holds(&self, ability: ModerationAbility, document_type_name: Option<&str>) -> bool {
        match (self, document_type_name) {
            (Authority::Declared, _) => true,
            (Authority::Seated(elected), Some(name)) => elected.allows(name, ability),
            (Authority::Seated(elected), None) => elected.allows_on_any_type(ability),
        }
    }
}

/// Role-based moderation offer for `candidates` on `contract` given its optional seated team.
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
            let dt = document_type.as_ref();
            let delete = dt.documents_can_be_deleted_by_moderators()
                && authority.holds(ModerationAbility::DeleteDocuments, Some(name));
            let changeable_fields =
                if authority.holds(ModerationAbility::ChangeDocumentFields, Some(name)) {
                    dt.moderator_changeable_fields().clone()
                } else {
                    BTreeSet::new()
                };
            let delete_within_seconds = delete
                .then(|| dt.documents_can_be_deleted_by_moderators_for())
                .flatten();
            let settled_deletion = (seated && delete && delete_within_seconds.is_some())
                .then(|| dt.moderator_settled_deletion())
                .flatten();
            let offer = DocumentTypeModerationOffer {
                delete,
                delete_within_seconds,
                restore: delete && dt.moderator_deletions_keep_records(),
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
mod tests {
    use super::super::decision_proposal::tests::{owner, proposals_sdk};
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, lock_checking_signer,
        wallet_and_signer_disabling_key_2, wallet_and_signer_replacing_the_wallet,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::*;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::dapi_grpc::platform::v0::{BroadcastStateTransitionRequest, GetDocumentsRequest};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dash_sdk::platform::Query;
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dash_sdk::Sdk;
    use dpp::consensus::state::contract_moderation::ContractUserAlreadyBannedError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::config::moderation::elected::InterimModerators;
    use dpp::data_contract::config::moderation::ContractModerators;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::DataContractFactory;
    use dpp::document::DocumentV0;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::platform_value::platform_value;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::state_transition::contract_user_moderation_transition::methods::ContractUserModerationTransitionMethodsV0;
    use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
    use dpp::version::PlatformVersion;

    const STORED_NONCE: u64 = 9;
    const OWNER: u8 = 0x0A;

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }
    fn ids(bytes: &[u8]) -> BTreeSet<Identifier> {
        bytes.iter().copied().map(id).collect()
    }

    fn post_schemas(with_settled: bool) -> Value {
        let mut abilities =
            platform_value!({ "delete": true, "deleteWithin": 86400, "changeFields": ["flag"] });
        if with_settled {
            abilities
                .insert(
                    "deleteSettled".into(),
                    platform_value!({ "leader": true, "approvals": 1 }),
                )
                .unwrap();
        }
        platform_value!({
            "post": {
                "type": "object",
                "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 }, "flag": { "type": "string", "maxLength": 20, "position": 1 } },
                "additionalProperties": false, "required": ["$createdAt", "$updatedAt"], "moderatorAbilities": abilities,
            },
            "note": { "type": "object", "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } }, "additionalProperties": false },
        })
    }

    fn changeable_schemas() -> Value {
        platform_value!({
            "post": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "maxLength": 50, "position": 0 },
                    "flag": { "type": "string", "maxLength": 20, "position": 1 },
                    "curator": { "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32, "contentMediaType": "application/x.dash.dpp.identifier", "position": 2 },
                    "digest": { "type": "array", "byteArray": true, "minItems": 4, "maxItems": 4, "position": 3 },
                },
                "additionalProperties": false, "required": ["$createdAt", "$updatedAt"],
                "moderatorAbilities": { "delete": true, "changeFields": ["flag", "curator", "digest"] },
            },
        })
    }

    fn contract_of(
        owner: Identifier,
        moderation: Option<ContractModerationConfig>,
        schemas: Value,
    ) -> DataContract {
        let pv = PlatformVersion::latest();
        let config = DataContractConfig::default_for_version(pv)
            .unwrap()
            .with_moderation(moderation);
        DataContractFactory::new(pv.protocol_version)
            .unwrap()
            .create(owner, 1, schemas, Some(config), None)
            .unwrap()
            .data_contract_owned()
    }

    fn lists(moderators: ContractModerators) -> ContractModerationConfig {
        ContractModerationConfig {
            banlist: true,
            suspensions: true,
            moderators,
            warnings: false,
        }
    }

    fn elected(
        interim: InterimModerators,
        abilities: &[ModerationAbility],
    ) -> ContractModerationConfig {
        lists(ContractModerators::Elected(Box::new(ElectedModerators {
            join_window: 0,
            vote_window: 0,
            challenge_cool_down: None,
            election_delay: None,
            max_added_moderators: 0,
            moderated_document_types: BTreeMap::from([(
                "post".into(),
                abilities.iter().copied().collect(),
            )]),
            interim,
            owner_protected: false,
        })))
    }

    fn seated(leader: u8, members: &[u8]) -> ModerationTeam {
        ModerationTeam {
            elected_charter_id: id(0xC1),
            submitted_charter_id: id(0xC2),
            leader_id: id(leader),
            members: ids(members),
            elected_members: members.iter().copied().map(id).collect(),
        }
    }

    fn offered(offer: &ContractModerationOffer) -> BTreeSet<Identifier> {
        offer.identities.iter().map(|i| i.identity_id).collect()
    }
    fn of(offer: &ContractModerationOffer, byte: u8) -> &IdentityModerationOffer {
        offer
            .identities
            .iter()
            .find(|i| i.identity_id == id(byte))
            .unwrap()
    }
    fn owned_contract() -> DataContract {
        contract_of(
            owner(),
            Some(lists(ContractModerators::ContractOwner)),
            post_schemas(false),
        )
    }

    fn stored_post() -> Document {
        DocumentV0 {
            id: id(3),
            owner_id: id(2),
            properties: BTreeMap::from([("text".into(), Value::Text("hello".into()))]),
            revision: Some(1),
            created_at: Some(1_700_000_000_000),
            updated_at: Some(1_700_000_000_000),
            ..Default::default()
        }
        .into()
    }

    fn post_query(contract: &DataContract) -> DocumentQuery {
        DocumentQuery::new(Arc::new(contract.clone()), "post")
            .unwrap()
            .with_document_id(&id(3))
    }

    async fn moderation_sdk(contract_id: Identifier, contract: Option<DataContract>) -> Sdk {
        let mut sdk = proposals_sdk();
        if let Some(c) = contract {
            sdk.mock().expect_fetch(contract_id, Some(c)).await.unwrap();
        }
        sdk.mock()
            .expect_fetch(
                (owner(), contract_id),
                Some(IdentityContractNonceFetcher(STORED_NONCE)),
            )
            .await
            .unwrap();
        sdk
    }

    async fn moderation_broadcast(
        identity: &IdentityWallet,
        contract_id: Identifier,
        action: ContractUserModerationAction,
    ) -> BroadcastStateTransitionRequest {
        let moderator = identity.wallet_signing_identity(&owner()).await.unwrap();
        let first_key_id = *moderator.public_keys().keys().next().unwrap();
        ContractUserModerationTransition::try_from_identity_with_signer(
            &moderator,
            &first_key_id,
            contract_id,
            action,
            STORED_NONCE + 1,
            0,
            &ScriptedIdentitySigner::fixed(),
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap()
        .broadcast_request_for_state_transition()
        .unwrap()
    }

    #[test]
    fn should_compute_moderation_offers_actions_and_consensus_errors() {
        let none = contract_of(
            id(OWNER),
            None,
            platform_value!({ "note": { "type": "object", "properties": { "text": { "type": "string", "maxLength": 5, "position": 0 } }, "additionalProperties": false } }),
        );
        let offer = contract_moderation_offer(&none, None, [id(OWNER), id(2)]);
        assert!(
            offer.moderators == ModeratorsPotTeam::NoModeration
                && offer.identities.is_empty()
                && offer.contract_id == none.id()
        );

        let declared = contract_of(
            id(OWNER),
            Some(lists(ContractModerators::AppointedModerators(ids(&[2])))),
            post_schemas(false),
        );
        let offer = contract_moderation_offer(&declared, None, [id(OWNER), id(2), id(3)]);
        assert!(
            offer.moderators == ModeratorsPotTeam::Declared
                && offered(&offer) == ids(&[OWNER, 2])
                && of(&offer, OWNER).role == ContractModeratorRole::Owner
        );
        let appointed = of(&offer, 2);
        assert_eq!(appointed.role, ContractModeratorRole::AppointedModerator);
        assert_eq!(
            appointed.user_actions,
            BTreeSet::from([
                ContractUserModerationKind::Ban,
                ContractUserModerationKind::Unban,
                ContractUserModerationKind::Suspend,
                ContractUserModerationKind::Unsuspend
            ])
        );
        let post_type = declared.document_type_for_name("post").unwrap();
        let post = &appointed.document_types["post"];
        assert!(
            !appointed.approve_team_actions
                && post.delete
                && post.delete_within_seconds == Some(86400)
                && post.restore == post_type.moderator_deletions_keep_records()
                && post.changeable_fields == BTreeSet::from(["flag".into()])
                && post.settled_deletion.is_none()
                && !appointed.document_types.contains_key("note")
        );

        let interim_c = contract_of(
            id(OWNER),
            Some(elected(
                InterimModerators::AppointedModerators(ids(&[2])),
                &[ModerationAbility::DeleteDocuments],
            )),
            post_schemas(true),
        );
        let offer = contract_moderation_offer(&interim_c, None, [id(OWNER), id(2), id(5)]);
        assert!(
            offer.moderators == ModeratorsPotTeam::ElectedInterim
                && offered(&offer) == ids(&[OWNER, 2])
        );
        let interim = of(&offer, 2);
        assert!(
            interim.role == ContractModeratorRole::InterimModerator
                && interim.user_actions.len() == 4
                && interim.document_types["post"].delete
                && interim.document_types["post"].changeable_fields
                    == BTreeSet::from(["flag".into()])
                && interim.document_types["post"].settled_deletion.is_none()
                && !interim.approve_team_actions
        );

        let nobody = contract_of(
            id(OWNER),
            Some(elected(
                InterimModerators::NoModeration,
                &[ModerationAbility::DeleteDocuments],
            )),
            post_schemas(true),
        );
        assert!(contract_moderation_offer(&nobody, None, [id(OWNER)])
            .identities
            .is_empty());

        let seated_c = contract_of(
            id(OWNER),
            Some(elected(
                InterimModerators::ContractOwner,
                &[ModerationAbility::DeleteDocuments, ModerationAbility::Ban],
            )),
            post_schemas(true),
        );
        let team = seated(5, &[6]);
        let offer =
            contract_moderation_offer(&seated_c, Some(&team), [id(OWNER), id(5), id(6), id(7)]);
        assert!(
            offer.moderators == ModeratorsPotTeam::ElectedSeated
                && offered(&offer) == ids(&[5, 6])
                && of(&offer, 5).role == ContractModeratorRole::TeamLeader
        );
        let member = of(&offer, 6);
        assert!(
            member.role == ContractModeratorRole::TeamMember
                && member.user_actions
                    == BTreeSet::from([
                        ContractUserModerationKind::Ban,
                        ContractUserModerationKind::Unban
                    ])
                && member.approve_team_actions
        );
        let post = &member.document_types["post"];
        assert!(
            post.delete
                && post.changeable_fields.is_empty()
                && post.settled_deletion
                    == seated_c
                        .document_type_for_name("post")
                        .unwrap()
                        .moderator_settled_deletion()
                && post.settled_deletion.is_some()
        );

        let fields_only = contract_of(
            id(OWNER),
            Some(elected(
                InterimModerators::ContractOwner,
                &[ModerationAbility::ChangeDocumentFields],
            )),
            post_schemas(true),
        );
        let offer = contract_moderation_offer(&fields_only, Some(&team), [id(6)]);
        let post = &of(&offer, 6).document_types["post"];
        assert!(
            !post.delete
                && post.delete_within_seconds.is_none()
                && !post.restore
                && post.settled_deletion.is_none()
                && post.changeable_fields == BTreeSet::from(["flag".into()])
        );

        let owner_only = contract_of(
            id(OWNER),
            Some(lists(ContractModerators::ContractOwner)),
            post_schemas(false),
        );
        let offer = contract_moderation_offer(&owner_only, Some(&team), [id(OWNER), id(5)]);
        assert!(
            offer.moderators == ModeratorsPotTeam::Declared && offered(&offer) == ids(&[OWNER])
        );

        // User actions & consensus error preservation
        let reason = ContractModerationReason::from_text("spam");
        assert_eq!(
            ContractUserModerationKind::Suspend
                .action(id(2), Some(1_000), reason.clone())
                .unwrap(),
            ContractUserModerationAction::Suspend {
                identity_id: id(2),
                until: 1_000,
                reason: reason.clone()
            }
        );
        assert!(matches!(
            ContractUserModerationKind::Suspend.action(id(2), None, reason.clone()),
            Err(PlatformWalletError::InvalidParameter(_))
        ));
        assert_eq!(
            ContractUserModerationKind::ClearWarnings
                .action(id(2), Some(1_000), reason)
                .unwrap(),
            ContractUserModerationAction::ClearWarnings { identity_id: id(2) }
        );
        for kind in ContractUserModerationKind::ALL {
            let expected = match kind.list() {
                ContractModerationList::Banlist => ModerationAbility::Ban,
                ContractModerationList::Suspensions => ModerationAbility::Suspend,
                ContractModerationList::Warnings => ModerationAbility::Warn,
            };
            assert_eq!(kind.ability(), expected);
        }
        let cause = ConsensusError::StateError(StateError::ContractUserAlreadyBannedError(
            ContractUserAlreadyBannedError::new(id(0xEE), id(2)),
        ));
        let err = PlatformWalletError::from(dash_sdk::Error::StateTransitionBroadcastError(
            StateTransitionBroadcastError {
                code: 41103,
                message: cause.to_string(),
                cause: Some(cause),
            },
        ));
        assert!(matches!(
            err.consensus_error(),
            Some(ConsensusError::StateError(
                StateError::ContractUserAlreadyBannedError(_)
            ))
        ));
    }

    #[tokio::test]
    async fn should_offer_owner_and_refuse_invalid_moderation_calls() {
        let owned = owned_contract();
        let owned_id = owned.id();
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(owned_id, Some(owned.clone()))
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let offer = wallet
            .identity()
            .contract_moderation_offer(&owned_id)
            .await
            .unwrap();
        assert!(
            offer.contract_id == owned_id
                && offered(&offer) == BTreeSet::from([owner()])
                && offer.identities[0].role == ContractModeratorRole::Owner
        );

        let missing_id = id(0xEE);
        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(missing_id, None::<DataContract>)
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(
            matches!(wallet.identity().contract_moderation_offer(&missing_id).await, Err(PlatformWalletError::ContractNotFound { contract_id }) if contract_id == missing_id)
        );

        // Unknown moderator, bad JSON, lock release, missing doc type
        let wallet =
            wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
        let iw = wallet.identity();
        let (stranger, cid, signer) = (id(5), id(0xEE), ScriptedIdentitySigner::fixed());
        let reason = ContractModerationReason::from_text("spam");
        for res in [
            iw.moderate_contract_user_with_signer(
                &stranger,
                &cid,
                &id(2),
                ContractUserModerationKind::Ban,
                None,
                reason.clone(),
                &signer,
            )
            .await
            .map(drop),
            iw.delete_contract_document_with_signer(
                &stranger,
                &cid,
                "post",
                &id(3),
                reason.clone(),
                &signer,
            )
            .await
            .map(drop),
            iw.restore_contract_document_with_signer(&stranger, &cid, "post", &[1, 2, 3], &signer)
                .await
                .map(drop),
            iw.change_contract_document_fields_with_signer(
                &stranger,
                &cid,
                "post",
                &id(3),
                "{\"flag\": null}",
                reason.clone(),
                &signer,
            )
            .await
            .map(drop),
            iw.propose_settled_contract_document_deletion_with_signer(
                &stranger,
                &cid,
                "post",
                &id(3),
                reason.clone(),
                &signer,
            )
            .await
            .map(drop),
            iw.approve_contract_team_action_with_signer(&stranger, &cid, &id(4), &signer)
                .await
                .map(drop),
        ] {
            assert!(
                matches!(res, Err(PlatformWalletError::IdentityNotFound(m)) if m == stranger),
                "{res:?}"
            );
        }
        for fields in ["[1, 2]", "not json", "\"flag\""] {
            assert!(matches!(
                iw.change_contract_document_fields_with_signer(
                    &owner(),
                    &cid,
                    "post",
                    &id(3),
                    fields,
                    ContractModerationReason::default(),
                    &signer
                )
                .await,
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        }
        assert!(
            matches!(iw.approve_contract_team_action_with_signer(&owner(), &cid, &id(4), &lock_checking_signer(iw)).await, Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref m))) if m.contains("CRITICAL authentication key"))
        );

        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(owned_id, Some(owned))
            .await
            .unwrap();
        let w = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(matches!(
            w.identity()
                .restore_contract_document_with_signer(
                    &owner(),
                    &owned_id,
                    "comment",
                    &[0; 64],
                    &signer
                )
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));
    }

    macro_rules! assert_broadcast {
        ($sdk:expr, $cid:expr, $action:expr, |$iw:ident| $call:expr) => {{
            let mut sdk = $sdk;
            let wallet =
                wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
            let $iw = wallet.identity();
            assert!(matches!(
                Box::pin($call).await.map(drop),
                Err(PlatformWalletError::Sdk(_))
            ));
            let b = Box::pin(moderation_broadcast($iw, $cid, $action)).await;
            assert!(sdk.mock().request_count(&b).await > 0);
        }};
    }

    #[tokio::test]
    async fn should_broadcast_ban_and_document_deletion_moderation_actions() {
        let owned = owned_contract();
        let owned_id = owned.id();
        let signer = ScriptedIdentitySigner::fixed();
        let reason = ContractModerationReason::from_text("spam");

        // 1. Ban
        assert_broadcast!(
            moderation_sdk(owned_id, Some(owned.clone())).await,
            owned_id,
            ContractUserModerationAction::Ban {
                identity_id: id(2),
                reason: reason.clone()
            },
            |iw| iw.moderate_contract_user_with_signer(
                &owner(),
                &owned_id,
                &id(2),
                ContractUserModerationKind::Ban,
                None,
                reason.clone(),
                &signer
            )
        );

        // 2. Delete reads doc first; 3. Absent doc refused before nonce
        let doc_query = post_query(&owned);
        let mut sdk = moderation_sdk(owned_id, Some(owned.clone())).await;
        sdk.mock()
            .expect_fetch(doc_query.clone(), Some(stored_post()))
            .await
            .unwrap();
        let mut check_sdk = sdk.clone();
        assert_broadcast!(
            sdk,
            owned_id,
            ContractUserModerationAction::DeleteDocument {
                document_type_name: "post".into(),
                document_id: id(3),
                reason: reason.clone()
            },
            |iw| iw.delete_contract_document_with_signer(
                &owner(),
                &owned_id,
                "post",
                &id(3),
                reason.clone(),
                &signer
            )
        );
        let req: GetDocumentsRequest =
            Query::<GetDocumentsRequest>::query(&doc_query, &check_sdk.query_settings()).unwrap();
        assert_eq!(check_sdk.mock().request_count(&req).await, 1);

        let mut sdk = proposals_sdk();
        sdk.mock()
            .expect_fetch(owned_id, Some(owned.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(post_query(&owned), None::<Document>)
            .await
            .unwrap();
        let w = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        assert!(
            matches!(w.identity().delete_contract_document_with_signer(&owner(), &owned_id, "post", &id(3), reason.clone(), &signer).await, Err(PlatformWalletError::DocumentNotFound { contract_id: mc, ref document_type_name, document_id }) if mc == owned_id && document_type_name == "post" && document_id == id(3))
        );
    }

    #[tokio::test]
    async fn should_broadcast_field_changes_restore_settled_deletion_and_team_approval() {
        let owned = owned_contract();
        let owned_id = owned.id();
        let (cid, signer) = (id(0xEE), ScriptedIdentitySigner::fixed());
        let reason = ContractModerationReason::from_text("spam");

        // 4. Change fields coerces base58 identifier & hex bytes and keeps null
        let ch = contract_of(
            owner(),
            Some(lists(ContractModerators::ContractOwner)),
            changeable_schemas(),
        );
        let (ch_id, ch_reason) = (ch.id(), ContractModerationReason::from_text("mislabelled"));
        let fields_json = format!(
            r#"{{"curator": "{}", "digest": "deadbeef", "flag": null}}"#,
            id(7).to_string(Encoding::Base58)
        );
        let fields = BTreeMap::from([
            ("curator".into(), Value::Identifier(id(7).to_buffer())),
            ("digest".into(), Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef])),
            ("flag".into(), Value::Null),
        ])
        .into_iter()
        .map(|(k, v)| (k, ContractUserModerationAction::canonical_field_value(v)))
        .collect();
        assert_broadcast!(
            moderation_sdk(ch_id, Some(ch)).await,
            ch_id,
            ContractUserModerationAction::ChangeDocumentFields {
                document_type_name: "post".into(),
                document_id: id(3),
                fields,
                reason: ch_reason.clone()
            },
            |iw| iw.change_contract_document_fields_with_signer(
                &owner(),
                &ch_id,
                "post",
                &id(3),
                &fields_json,
                ch_reason.clone(),
                &signer
            )
        );

        // 5. Restore; 6. Propose settled deletion; 7. Approve team action
        let document_bytes = stored_post()
            .serialize(
                owned.document_type_for_name("post").unwrap(),
                &owned,
                PlatformVersion::latest(),
            )
            .unwrap();
        assert_broadcast!(
            moderation_sdk(owned_id, Some(owned)).await,
            owned_id,
            ContractUserModerationAction::RestoreDocument {
                document_type_name: "post".into(),
                document: document_bytes.clone().into()
            },
            |iw| iw.restore_contract_document_with_signer(
                &owner(),
                &owned_id,
                "post",
                &document_bytes,
                &signer
            )
        );
        let settled_reason = reason.with_reason_document(id(8));
        assert_broadcast!(
            moderation_sdk(cid, None).await,
            cid,
            ContractUserModerationAction::DeleteSettledDocument {
                document_type_name: "post".into(),
                document_id: id(3),
                reason: settled_reason.clone()
            },
            |iw| iw.propose_settled_contract_document_deletion_with_signer(
                &owner(),
                &cid,
                "post",
                &id(3),
                settled_reason.clone(),
                &signer
            )
        );
        assert_broadcast!(
            moderation_sdk(cid, None).await,
            cid,
            ContractUserModerationAction::ApproveTeamAction { action_id: id(4) },
            |iw| iw.approve_contract_team_action_with_signer(&owner(), &cid, &id(4), &signer)
        );
    }

    #[tokio::test]
    async fn should_sign_each_moderation_with_next_key_and_recheck_on_retry() {
        #[derive(Debug, Clone, Copy)]
        enum Write {
            Ban,
            Delete,
            Restore,
            ChangeFields,
            ProposeSettledDeletion,
            ApproveTeamAction,
        }

        for write in [
            Write::Ban,
            Write::Delete,
            Write::Restore,
            Write::ChangeFields,
            Write::ProposeSettledDeletion,
            Write::ApproveTeamAction,
        ] {
            let (signer, reason) = (
                MismatchedStoredKeys::new(&[1]),
                ContractModerationReason::from_text("spam"),
            );
            let (sdk, cid, bytes) = match write {
                Write::ProposeSettledDeletion | Write::ApproveTeamAction => {
                    let cid = id(0xEE);
                    (moderation_sdk(cid, None).await, cid, Vec::new())
                }
                _ => {
                    let c = if matches!(write, Write::ChangeFields) {
                        contract_of(
                            owner(),
                            Some(lists(ContractModerators::ContractOwner)),
                            changeable_schemas(),
                        )
                    } else {
                        owned_contract()
                    };
                    let (cid, doc_query) = (c.id(), post_query(&c));
                    let bytes = stored_post()
                        .serialize(
                            c.document_type_for_name("post").unwrap(),
                            &c,
                            PlatformVersion::latest(),
                        )
                        .unwrap();
                    let mut sdk = moderation_sdk(cid, Some(c)).await;
                    sdk.mock()
                        .expect_fetch(doc_query, Some(stored_post()))
                        .await
                        .unwrap();
                    (sdk, cid, bytes)
                }
            };
            let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
            let iw = wallet.identity();
            let err = match write {
                Write::Ban => iw
                    .moderate_contract_user_with_signer(
                        &owner(),
                        &cid,
                        &id(2),
                        ContractUserModerationKind::Ban,
                        None,
                        reason,
                        &signer,
                    )
                    .await
                    .map(drop),
                Write::Delete => iw
                    .delete_contract_document_with_signer(
                        &owner(),
                        &cid,
                        "post",
                        &id(3),
                        reason,
                        &signer,
                    )
                    .await
                    .map(drop),
                Write::Restore => iw
                    .restore_contract_document_with_signer(&owner(), &cid, "post", &bytes, &signer)
                    .await
                    .map(drop),
                Write::ChangeFields => iw
                    .change_contract_document_fields_with_signer(
                        &owner(),
                        &cid,
                        "post",
                        &id(3),
                        r#"{"digest": "deadbeef"}"#,
                        reason,
                        &signer,
                    )
                    .await
                    .map(drop),
                Write::ProposeSettledDeletion => iw
                    .propose_settled_contract_document_deletion_with_signer(
                        &owner(),
                        &cid,
                        "post",
                        &id(3),
                        reason.with_reason_document(id(8)),
                        &signer,
                    )
                    .await
                    .map(drop),
                Write::ApproveTeamAction => iw
                    .approve_contract_team_action_with_signer(&owner(), &cid, &id(4), &signer)
                    .await
                    .map(drop),
            }
            .unwrap_err();
            assert_sent_once_with_the_next_key(&signer, &[1], 2, &(write, err));
        }

        let contract = owned_contract();
        let cid = contract.id();
        let (wallet, signer) =
            wallet_and_signer_disabling_key_2(moderation_sdk(cid, Some(contract.clone())).await)
                .await;
        let err = wallet
            .identity()
            .moderate_contract_user_with_signer(
                &owner(),
                &cid,
                &id(2),
                ContractUserModerationKind::Ban,
                None,
                ContractModerationReason::from_text("spam"),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(
            *signer.asked.lock().unwrap() == vec![1, 3]
                && format!("{err:?}").contains("BroadcastStateTransitionRequest"),
            "{err:?}"
        );

        let (wallet, signer) =
            wallet_and_signer_replacing_the_wallet(moderation_sdk(cid, Some(contract)).await).await;
        let err = wallet
            .identity()
            .moderate_contract_user_with_signer(
                &owner(),
                &cid,
                &id(2),
                ContractUserModerationKind::Ban,
                None,
                ContractModerationReason::from_text("spam"),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(
            *signer.asked.lock().unwrap() == vec![1]
                && !format!("{err:?}").contains("BroadcastStateTransitionRequest"),
            "{err:?}"
        );
    }
}
