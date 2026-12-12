//! Data contract create, update, and update-preview operations on `IdentityWallet`.

use std::collections::BTreeSet;

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_contract::{
    ensure_private_document_entries_fit, PutContract,
};
use dash_sdk::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::full_validation_is_built_in;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::INITIAL_DATA_CONTRACT_VERSION;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, PartialIdentity, Purpose, SecurityLevel};
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned, PLATFORM_VERSIONS};
use dpp::ProtocolError;

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{
    reports_key_unavailable, SigningAttempts, CONTRACT_CREATE_SIGNING_LEVELS,
    CONTRACT_UPDATE_SIGNING_LEVELS,
};
use super::tx_pipeline::SignerRef;
use super::*;

fn contract_signing_key(
    identity: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    transition: &str,
    stopped: &StoppedKeyTypes,
) -> Result<IdentityPublicKey, PlatformWalletError> {
    super::signing_key::contract_signing_key(identity, signer, security_levels, stopped)?
        .cloned()
        .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: identity.id(),
            purposes: vec![Purpose::AUTHENTICATION],
            security_levels: security_levels.to_vec(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a contract-{transition} state transition"),
        })
}

impl IdentityWallet {
    async fn contract_signing_key_now(
        &self,
        owner_identity_id: &Identifier,
        signer: &impl Signer<IdentityPublicKey>,
        security_levels: &[SecurityLevel],
        transition: &str,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = self.clone_identity(owner_identity_id).await?;
        contract_signing_key(
            &identity,
            signer,
            security_levels,
            transition,
            &self.sdk.stopped_key_types(),
        )
    }

    /// Ask the network's protocol version when DPP lacks built-in full schema validation at `refused_at`.
    async fn version_validating_a_new_contract(
        &self,
        refused_at: &PlatformVersion,
    ) -> Result<&'static PlatformVersion, PlatformWalletError> {
        let Some(validated_from) = PLATFORM_VERSIONS.iter().find(|later| {
            later.protocol_version > refused_at.protocol_version
                && full_validation_is_built_in(later)
        }) else {
            return Ok(self.sdk.version());
        };
        self.sdk
            .ensure_protocol_requirement(ProtocolRequirement {
                protocol_version: validated_from.protocol_version,
                method: "broadcast_state_transition",
                feature: Some("a data contract validated before it is signed"),
            })
            .await?;
        Ok(self.sdk.version())
    }

    /// Create a new data contract owned by `owner_identity_id` from JSON sections and broadcast it.
    ///
    /// Tags `config` with the active protocol version's `default_current_version`, validates via
    /// `DataContract::try_from_platform_versioned` (probing the network protocol version once if
    /// legacy schema validation is not compiled in), and broadcasts via `PutContract`.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_data_contract_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        documents_schema_json: &str,
        tokens_schema_json: Option<&str>,
        groups_schema_json: Option<&str>,
        keywords_json: Option<&str>,
        description: Option<&str>,
        config_json: Option<&str>,
        signer: &S,
    ) -> Result<DataContract, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        let first_key = self
            .contract_signing_key_now(
                owner_identity_id,
                signer,
                &CONTRACT_CREATE_SIGNING_LEVELS,
                "create",
            )
            .await?;

        let mut platform_version = self.sdk.version();
        let mut asked_the_network = false;
        let data_contract = loop {
            let config_format_version = platform_version
                .dpp
                .contract_versions
                .config
                .default_current_version;

            // Placeholder id: PutContract fetches/bumps the nonce and overwrites the contract id.
            let mut format_value = serde_json::Map::new();
            format_value.insert("$formatVersion".to_string(), "1".into());
            format_value.insert(
                "id".to_string(),
                bs58::encode(Identifier::default().to_buffer())
                    .into_string()
                    .into(),
            );
            format_value.insert(
                "ownerId".to_string(),
                bs58::encode(owner_identity_id.to_buffer())
                    .into_string()
                    .into(),
            );
            format_value.insert("version".to_string(), INITIAL_DATA_CONTRACT_VERSION.into());
            format_value.insert(
                "documentSchemas".to_string(),
                parse_required_json("documents_schema_json", documents_schema_json)?,
            );
            if let Some(v) = parse_optional_json("tokens_schema_json", tokens_schema_json)? {
                format_value.insert("tokens".to_string(), v);
            }
            if let Some(v) = parse_optional_json("groups_schema_json", groups_schema_json)? {
                format_value.insert("groups".to_string(), v);
            }
            if let Some(v) = parse_optional_json("keywords_json", keywords_json)? {
                format_value.insert("keywords".to_string(), v);
            }
            if let Some(s) = description.filter(|s| !s.is_empty()) {
                format_value.insert("description".to_string(), s.into());
            }
            format_value.insert(
                "config".to_string(),
                serde_json::Value::Object(build_config_object(config_json, config_format_version)?),
            );

            // Round-trip through JSON text so serde's tagged-enum dispatch preserves field order.
            let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(format_value))
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to serialize contract format: {e}"
                    ))
                })?;
            let format: DataContractInSerializationFormat = serde_json::from_str(&serialized)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to assemble contract format: {e}\n\nAssembled JSON:\n{serialized}"
                    ))
                })?;

            let mut errors = vec![];
            match DataContract::try_from_platform_versioned(
                format,
                true,
                &mut errors,
                platform_version,
            ) {
                Ok(data_contract) => break data_contract,
                Err(ProtocolError::NotSupported(_))
                    if !asked_the_network && !full_validation_is_built_in(platform_version) =>
                {
                    asked_the_network = true;
                    platform_version = self
                        .version_validating_a_new_contract(platform_version)
                        .await?;
                }
                Err(e) => {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to build contract: {e}\n\nAssembled JSON:\n{serialized}"
                    )))
                }
            }
        };

        let data_contract = &data_contract;
        signer
            .sign_with_a_usable_key_after(
                first_key,
                || {
                    self.contract_signing_key_now(
                        owner_identity_id,
                        signer,
                        &CONTRACT_CREATE_SIGNING_LEVELS,
                        "create",
                    )
                },
                |signing_key| async move {
                    data_contract
                        .put_to_platform_and_wait_for_response(
                            &self.sdk,
                            signing_key,
                            &SignerRef(signer),
                            None,
                        )
                        .await
                        .map_err(|e| {
                            preserve_signer_key_unavailable_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to put data contract to platform: {e}"
                                ))
                            })
                        })
                },
            )
            .await
    }

    /// Update an existing data contract owned by `owner_identity_id` by additively merging the
    /// supplied JSON sections onto the live on-chain contract and broadcasting the update.
    ///
    /// If `expected_current_version` is `Some`, refuses before reading a nonce when the live
    /// contract version differs.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_data_contract_with_signer<S>(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        documents_schema_json: &str,
        tokens_schema_json: Option<&str>,
        groups_schema_json: Option<&str>,
        keywords_json: Option<&str>,
        description: Option<&str>,
        config_json: Option<&str>,
        expected_current_version: Option<u32>,
        signer: &S,
    ) -> Result<DataContract, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        let first_key = self
            .contract_signing_key_now(
                owner_identity_id,
                signer,
                &CONTRACT_UPDATE_SIGNING_LEVELS,
                "update",
            )
            .await?;

        let ContractUpdateDraft { updated, .. } = self
            .draft_data_contract_update(
                owner_identity_id,
                contract_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                expected_current_version,
            )
            .await?;
        let platform_version = self.sdk.version();

        let new_identity_contract_nonce = self
            .sdk
            .get_identity_contract_nonce(*owner_identity_id, *contract_id, true, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        let updated = &updated;
        let transition = signer
            .sign_with_a_usable_key_after(
                first_key,
                || {
                    self.contract_signing_key_now(
                        owner_identity_id,
                        signer,
                        &CONTRACT_UPDATE_SIGNING_LEVELS,
                        "update",
                    )
                },
                |signing_key| async move {
                    let key_id = signing_key.id();
                    let partial_identity = PartialIdentity {
                        id: *owner_identity_id,
                        loaded_public_keys: [(key_id, signing_key)].into_iter().collect(),
                        balance: None,
                        revision: None,
                        not_found_public_keys: Default::default(),
                    };

                    DataContractUpdateTransition::new_from_data_contract(
                        updated.clone(),
                        &partial_identity,
                        key_id,
                        new_identity_contract_nonce,
                        0,
                        &SignerRef(signer),
                        platform_version,
                        None,
                    )
                    .await
                    .map_err(|e| {
                        if reports_key_unavailable(&e) {
                            PlatformWalletError::Sdk(e.into())
                        } else {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to build contract-update transition: {e}"
                            ))
                        }
                    })
                },
            )
            .await?;

        let confirmed = transition
            .broadcast_and_wait_for_affected_state::<DataContract>(&self.sdk, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        self.register_contract_for_proof_verification(&confirmed);
        Ok(confirmed)
    }

    /// Preview what `update_data_contract_with_signer` would change without signing or broadcasting.
    #[allow(clippy::too_many_arguments)]
    pub async fn preview_data_contract_update(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        documents_schema_json: &str,
        tokens_schema_json: Option<&str>,
        groups_schema_json: Option<&str>,
        keywords_json: Option<&str>,
        description: Option<&str>,
        config_json: Option<&str>,
    ) -> Result<DataContractUpdatePreview, PlatformWalletError> {
        let draft = self
            .draft_data_contract_update(
                owner_identity_id,
                contract_id,
                documents_schema_json,
                tokens_schema_json,
                groups_schema_json,
                keywords_json,
                description,
                config_json,
                None,
            )
            .await?;
        let pv = self.sdk.version();
        let existing_format = contract_format_json(&draft.existing, "existing", pv)?;
        let updated_format = contract_format_json(&draft.updated, "updated", pv)?;

        let mut preview = DataContractUpdatePreview::between(
            draft.existing.version(),
            draft.updated.version(),
            &existing_format,
            &updated_format,
        );
        let (added, removed) = moderator_changes(
            &named_moderators(&draft.existing),
            &named_moderators(&draft.updated),
        );
        preview.moderators_added = added;
        preview.moderators_removed = removed;
        Ok(preview)
    }

    #[allow(clippy::too_many_arguments)]
    async fn draft_data_contract_update(
        &self,
        owner_identity_id: &Identifier,
        contract_id: &Identifier,
        documents_schema_json: &str,
        tokens_schema_json: Option<&str>,
        groups_schema_json: Option<&str>,
        keywords_json: Option<&str>,
        description: Option<&str>,
        config_json: Option<&str>,
        expected_current_version: Option<u32>,
    ) -> Result<ContractUpdateDraft, PlatformWalletError> {
        let existing = DataContract::fetch(&self.sdk, *contract_id)
            .await
            .map_err(PlatformWalletError::Sdk)?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Data contract {contract_id} not found on Platform; cannot update"
                ))
            })?;

        if existing.owner_id() != *owner_identity_id {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Data contract {contract_id} is owned by {}, not {owner_identity_id}; \
                 cannot update with this identity",
                existing.owner_id()
            )));
        }

        if let Some(expected) = expected_current_version {
            if existing.version() != expected {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Data contract {contract_id} is at version {}, not the reviewed version \
                     {expected}; review the update again",
                    existing.version()
                )));
            }
        }

        let new_version = existing.version().checked_add(1).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Contract version overflow; cannot update".to_string(),
            )
        })?;

        let platform_version = self.sdk.version();
        let base_value = contract_format_json(&existing, "existing", platform_version)?;
        let merged_value = merge_contract_update_payload(
            base_value,
            new_version,
            parse_required_json("documents_schema_json", documents_schema_json)?,
            parse_optional_json("tokens_schema_json", tokens_schema_json)?,
            parse_optional_json("groups_schema_json", groups_schema_json)?,
            parse_optional_json("keywords_json", keywords_json)?,
            description.filter(|s| !s.is_empty()),
            parse_optional_json("config_json", config_json)?,
        )?;

        let serialized = serde_json::to_string_pretty(&merged_value).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to serialize updated contract format: {e}"
            ))
        })?;
        let format: DataContractInSerializationFormat =
            serde_json::from_str(&serialized).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to assemble updated contract format: {e}\n\nAssembled JSON:\n{serialized}"
                ))
            })?;

        let mut errors = vec![];
        let updated =
            DataContract::try_from_platform_versioned(format, true, &mut errors, platform_version)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to build updated contract: {e}\n\nAssembled JSON:\n{serialized}"
                    ))
                })?;

        ensure_private_document_entries_fit(&updated, Some(&existing))
            .map_err(PlatformWalletError::Sdk)?;

        Ok(ContractUpdateDraft { existing, updated })
    }
}

struct ContractUpdateDraft {
    existing: DataContract,
    updated: DataContract,
}

/// Added and changed entries of one keyed contract section (updates never remove entries).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractSectionChanges {
    pub added: Vec<String>,
    pub changed: Vec<String>,
}

impl ContractSectionChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty()
    }
}

/// Summary of what a contract update would change against the live contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataContractUpdatePreview {
    pub current_version: u32,
    pub new_version: u32,
    pub document_types: ContractSectionChanges,
    pub tokens: ContractSectionChanges,
    pub groups: ContractSectionChanges,
    pub keywords_changed: bool,
    pub description_changed: bool,
    pub config_changed: bool,
    pub config_changed_fields: Vec<String>,
    pub moderators_added: Vec<String>,
    pub moderators_removed: Vec<String>,
}

impl DataContractUpdatePreview {
    pub fn has_changes(&self) -> bool {
        !self.document_types.is_empty()
            || !self.tokens.is_empty()
            || !self.groups.is_empty()
            || self.keywords_changed
            || self.description_changed
            || self.config_changed
    }

    fn between(
        current_version: u32,
        new_version: u32,
        existing: &serde_json::Value,
        updated: &serde_json::Value,
    ) -> Self {
        let differs = |field: &str| existing.get(field) != updated.get(field);
        Self {
            current_version,
            new_version,
            document_types: section_changes(existing, updated, "documentSchemas"),
            tokens: section_changes(existing, updated, "tokens"),
            groups: section_changes(existing, updated, "groups"),
            keywords_changed: differs("keywords"),
            description_changed: differs("description"),
            config_changed: differs("config"),
            config_changed_fields: object_member_changes(
                existing.get("config"),
                updated.get("config"),
            ),
            moderators_added: Vec::new(),
            moderators_removed: Vec::new(),
        }
    }
}

fn object_member_changes(
    existing: Option<&serde_json::Value>,
    updated: Option<&serde_json::Value>,
) -> Vec<String> {
    let empty = serde_json::Map::new();
    let existing = existing
        .and_then(serde_json::Value::as_object)
        .unwrap_or(&empty);
    let updated = updated
        .and_then(serde_json::Value::as_object)
        .unwrap_or(&empty);
    let names: BTreeSet<&String> = existing.keys().chain(updated.keys()).collect();
    names
        .into_iter()
        .filter(|name| existing.get(*name) != updated.get(*name))
        .cloned()
        .collect()
}

fn named_moderators(contract: &DataContract) -> BTreeSet<Identifier> {
    contract
        .config()
        .moderation()
        .and_then(|m| m.moderators.identity_ids())
        .cloned()
        .unwrap_or_default()
}

fn moderator_changes(
    existing: &BTreeSet<Identifier>,
    updated: &BTreeSet<Identifier>,
) -> (Vec<String>, Vec<String>) {
    let base58 = |ids: std::collections::btree_set::Difference<'_, Identifier>| {
        let mut names: Vec<String> = ids
            .map(|id| bs58::encode(id.to_buffer()).into_string())
            .collect();
        names.sort();
        names
    };
    (
        base58(updated.difference(existing)),
        base58(existing.difference(updated)),
    )
}

fn canonical_schema_json(definition: &serde_json::Value) -> String {
    let mut definition = definition.clone();
    if let Some(serde_json::Value::Array(indices)) = definition.get_mut("indices") {
        indices.sort_by(|a, b| {
            let name = |idx: &serde_json::Value| {
                idx.get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            name(a).cmp(&name(b))
        });
    }
    definition.to_string()
}

fn section_changes(
    existing: &serde_json::Value,
    updated: &serde_json::Value,
    section: &str,
) -> ContractSectionChanges {
    let existing_entries = existing.get(section).and_then(serde_json::Value::as_object);
    let mut changes = ContractSectionChanges::default();
    let Some(updated_entries) = updated.get(section).and_then(serde_json::Value::as_object) else {
        return changes;
    };
    // Compare document schemas as serialized text so member reordering counts as a change.
    let differs = |a: &serde_json::Value, b: &serde_json::Value| {
        if section == "documentSchemas" {
            canonical_schema_json(a) != canonical_schema_json(b)
        } else {
            a != b
        }
    };
    for (key, definition) in updated_entries {
        match existing_entries.and_then(|entries| entries.get(key)) {
            None => changes.added.push(key.clone()),
            Some(prev) if differs(prev, definition) => changes.changed.push(key.clone()),
            Some(_) => {}
        }
    }
    let sort_key = |key: &String| match key.parse::<u64>() {
        Ok(pos) => (0, pos, String::new()),
        Err(_) => (1, 0, key.clone()),
    };
    changes.added.sort_by_cached_key(sort_key);
    changes.changed.sort_by_cached_key(sort_key);
    changes
}

fn contract_format_json(
    contract: &DataContract,
    which: &str,
    platform_version: &PlatformVersion,
) -> Result<serde_json::Value, PlatformWalletError> {
    let format =
        DataContractInSerializationFormat::try_from_platform_versioned(contract, platform_version)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to convert {which} contract to serialization format: {e}"
                ))
            })?;
    serde_json::to_value(&format).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to serialize {which} contract format: {e}"
        ))
    })
}

fn parse_required_json(
    field_name: &str,
    s: &str,
) -> Result<serde_json::Value, PlatformWalletError> {
    serde_json::from_str(s).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Invalid {field_name} JSON: {e}"))
    })
}

fn parse_optional_json(
    field_name: &str,
    s: Option<&str>,
) -> Result<Option<serde_json::Value>, PlatformWalletError> {
    let Some(s) = s.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    serde_json::from_str(s).map(Some).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Invalid {field_name} JSON: {e}"))
    })
}

#[allow(clippy::too_many_arguments)]
fn merge_contract_update_payload(
    mut base: serde_json::Value,
    new_version: u32,
    documents: serde_json::Value,
    tokens: Option<serde_json::Value>,
    groups: Option<serde_json::Value>,
    keywords: Option<serde_json::Value>,
    description: Option<&str>,
    config: Option<serde_json::Value>,
) -> Result<serde_json::Value, PlatformWalletError> {
    let obj = base.as_object_mut().ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(
            "Existing contract did not serialize to a JSON object".to_string(),
        )
    })?;

    obj.insert("version".to_string(), new_version.into());
    merge_map_section(obj, "documentSchemas", documents)?;
    if let Some(v) = tokens {
        merge_map_section(obj, "tokens", canonical_position_keys("tokens", v)?)?;
    }
    if let Some(v) = groups {
        merge_map_section(obj, "groups", canonical_position_keys("groups", v)?)?;
    }
    if let Some(v) = keywords {
        obj.insert("keywords".to_string(), v);
    }
    if let Some(s) = description {
        obj.insert("description".to_string(), s.into());
    }
    if let Some(mut v) = config {
        if let Some(supplied) = v.as_object_mut() {
            if !supplied.contains_key("$formatVersion") {
                if let Some(existing_tag) = obj
                    .get("config")
                    .and_then(|c| c.get("$formatVersion"))
                    .cloned()
                {
                    supplied.insert("$formatVersion".to_string(), existing_tag);
                }
            }
        }
        obj.insert("config".to_string(), v);
    }
    Ok(base)
}

fn canonical_position_keys(
    section: &str,
    supplied: serde_json::Value,
) -> Result<serde_json::Value, PlatformWalletError> {
    let serde_json::Value::Object(entries) = supplied else {
        return Ok(supplied);
    };
    let mut canonical = serde_json::Map::new();
    for (key, definition) in entries {
        let position: u16 = key.trim().parse().map_err(|_| {
            PlatformWalletError::InvalidIdentityData(format!(
                "{section} update payload key {key:?} is not a contract position (0 to {})",
                u16::MAX
            ))
        })?;
        if canonical.insert(position.to_string(), definition).is_some() {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "{section} update payload names position {position} more than once"
            )));
        }
    }
    Ok(serde_json::Value::Object(canonical))
}

fn merge_map_section(
    base: &mut serde_json::Map<String, serde_json::Value>,
    section: &str,
    addition: serde_json::Value,
) -> Result<(), PlatformWalletError> {
    let addition = match addition {
        serde_json::Value::Object(map) => map,
        serde_json::Value::Null => return Ok(()),
        _ => {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "{section} update payload must be a JSON object keyed by entry name"
            )))
        }
    };
    match base.get_mut(section) {
        Some(serde_json::Value::Object(existing)) => existing.extend(addition),
        _ => {
            base.insert(section.to_string(), serde_json::Value::Object(addition));
        }
    }
    Ok(())
}

fn build_config_object(
    config_json: Option<&str>,
    config_format_version: u16,
) -> Result<serde_json::Map<String, serde_json::Value>, PlatformWalletError> {
    let mut config_obj = match parse_optional_json("config_json", config_json)? {
        Some(serde_json::Value::Object(map)) => map,
        Some(other) => {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "config_json must be a JSON object, got: {other}"
            )));
        }
        None => serde_json::Map::new(),
    };
    config_obj.insert(
        "$formatVersion".to_string(),
        config_format_version.to_string().into(),
    );
    Ok(config_obj)
}

#[cfg(test)]
mod tests {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, available, wallet_and_signer_disabling_key_2,
        wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::{
        ExtendedEpochInfos, IdentityContractNonceFetcher, IdentityNonceFetcher,
    };
    use dash_sdk::SdkBuilder;
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::factory::DataContractFactory;
    use dpp::data_contract::TokenConfiguration;
    use dpp::platform_value::platform_value;
    use dpp::version::LATEST_VERSION;
    use serde_json::json;
    use std::sync::Arc;

    const NOTE_SCHEMA_JSON: &str = r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#;
    const COMMENT_SCHEMA_JSON: &str = r#"{"comment": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#;

    fn latest_config_version() -> u16 {
        PlatformVersion::latest()
            .dpp
            .contract_versions
            .config
            .default_current_version
    }

    fn base_contract() -> serde_json::Value {
        json!({
            "$formatVersion": "1",
            "id": "11111111111111111111111111111111",
            "ownerId": "22222222222222222222222222222222",
            "version": 1,
            "documentSchemas": { "note": { "type": "object" } },
            "tokens": { "0": { "conventions": {} } },
            "groups": {},
            "keywords": ["alpha", "beta"],
            "description": "original description",
            "config": { "$formatVersion": "1", "canBeDeleted": false }
        })
    }

    fn build_contract(format: serde_json::Value) -> DataContract {
        let format: DataContractInSerializationFormat =
            serde_json::from_str(&format.to_string()).expect("format deserializes");
        let mut errors = vec![];
        DataContract::try_from_platform_versioned(
            format,
            true,
            &mut errors,
            PlatformVersion::latest(),
        )
        .expect("contract builds")
    }

    fn registered_contract_for(owner: Identifier) -> DataContract {
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .unwrap()
            .create_with_value_config(
                owner,
                1,
                platform_value!({
                    "note": {
                        "type": "object",
                        "properties": { "message": { "type": "string", "maxLength": 63, "position": 0 } },
                        "additionalProperties": false
                    }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned()
    }

    fn mock_latest_sdk() -> dash_sdk::Sdk {
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap()
    }

    async fn wallet_answering_only_the_fetch_of(contract: &DataContract) -> Arc<PlatformWallet> {
        let mut sdk = mock_latest_sdk();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
    }

    #[test]
    fn should_merge_contract_update_payloads_additively_with_canonical_keys() {
        // Add doc type, preserve omitted sections
        let merged = merge_contract_update_payload(
            base_contract(),
            2,
            json!({ "comment": { "type": "object" } }),
            None,
            None,
            None,
            None,
            None,
        )
        .expect("merge");
        assert_eq!(merged["version"], json!(2));
        let docs = merged["documentSchemas"].as_object().unwrap();
        assert_eq!(docs.len(), 2);
        assert!(docs.contains_key("note") && docs.contains_key("comment"));
        assert_eq!(merged["keywords"], json!(["alpha", "beta"]));
        assert_eq!(merged["description"], json!("original description"));
        assert_eq!(merged["tokens"], json!({ "0": { "conventions": {} } }));
        assert_eq!(
            merged["config"],
            json!({ "$formatVersion": "1", "canBeDeleted": false })
        );
        assert_eq!(merged["id"], json!("11111111111111111111111111111111"));
        assert_eq!(merged["ownerId"], json!("22222222222222222222222222222222"));

        // Replace existing doc type by key
        let replaced = merge_contract_update_payload(
            base_contract(),
            2,
            json!({ "note": { "type": "object", "revised": true } }),
            None,
            None,
            None,
            None,
            None,
        )
        .expect("merge");
        assert_eq!(replaced["documentSchemas"].as_object().unwrap().len(), 1);
        assert_eq!(
            replaced["documentSchemas"]["note"],
            json!({ "type": "object", "revised": true })
        );

        // Empty documents is a no-op overlay; canonicalizes token/group positions
        let canonical = merge_contract_update_payload(
            base_contract(),
            2,
            json!({}),
            Some(json!({ "01": { "conventions": {} } })),
            Some(json!({ " 2 ": { "requiredPower": 1 } })),
            None,
            None,
            None,
        )
        .expect("merge");
        assert!(canonical["documentSchemas"]
            .as_object()
            .unwrap()
            .contains_key("note"));
        let tokens = canonical["tokens"].as_object().unwrap();
        assert!(tokens.contains_key("0") && tokens.contains_key("1") && !tokens.contains_key("01"));
        assert!(canonical["groups"].as_object().unwrap().contains_key("2"));

        // Override keywords, description, config (inheriting $formatVersion)
        let overridden = merge_contract_update_payload(
            base_contract(),
            2,
            json!({}),
            None,
            None,
            Some(json!(["gamma"])),
            Some("new description"),
            Some(json!({ "canBeDeleted": true })),
        )
        .expect("merge");
        assert_eq!(overridden["keywords"], json!(["gamma"]));
        assert_eq!(overridden["description"], json!("new description"));
        assert_eq!(overridden["config"]["$formatVersion"], json!("1"));
        assert_eq!(overridden["config"]["canBeDeleted"], json!(true));

        // Refuse duplicate and invalid positions
        for (tokens, groups) in [
            (Some(json!({ "0": {}, "00": {} })), None),
            (
                None,
                Some(json!({ "3": { "requiredPower": 1 }, "03": { "requiredPower": 2 } })),
            ),
        ] {
            let err = merge_contract_update_payload(
                base_contract(),
                2,
                json!({}),
                tokens,
                groups,
                None,
                None,
                None,
            )
            .expect_err("duplicate position");
            assert!(err.to_string().contains("more than once"), "{err}");
        }
        for key in ["group", "-1", "65536"] {
            let err = merge_contract_update_payload(
                base_contract(),
                2,
                json!({}),
                None,
                Some(json!({ key: { "requiredPower": 1 } })),
                None,
                None,
                None,
            )
            .expect_err("bad position");
            assert!(
                err.to_string().contains("is not a contract position"),
                "{err}"
            );
        }
    }

    #[test]
    fn should_diff_sections_indices_member_order_config_fields_and_moderators() {
        let existing = base_contract();
        let updated = merge_contract_update_payload(
            existing.clone(),
            2,
            json!({ "note": { "type": "object", "revised": true }, "comment": { "type": "object" } }),
            Some(json!({ "0": { "conventions": {} }, "10": {}, "2": {} })),
            Some(json!({ "0": { "requiredPower": 1 } })),
            None,
            None,
            None,
        )
        .expect("merge");
        let p = DataContractUpdatePreview::between(1, 2, &existing, &updated);
        assert_eq!((p.current_version, p.new_version), (1, 2));
        assert_eq!(p.document_types.added, vec!["comment"]);
        assert_eq!(p.document_types.changed, vec!["note"]);
        assert_eq!(p.tokens.added, vec!["2", "10"]);
        assert!(p.tokens.changed.is_empty());
        assert_eq!(p.groups.added, vec!["0"]);
        assert!(
            !p.keywords_changed && !p.description_changed && !p.config_changed && p.has_changes()
        );

        // Keywords, description, config changed
        let changed = merge_contract_update_payload(
            existing.clone(),
            2,
            json!({}),
            None,
            None,
            Some(json!(["gamma"])),
            Some("new description"),
            Some(json!({ "canBeDeleted": true })),
        )
        .expect("merge");
        let p = DataContractUpdatePreview::between(1, 2, &existing, &changed);
        assert!(p.document_types.is_empty() && p.tokens.is_empty() && p.groups.is_empty());
        assert!(p.keywords_changed && p.description_changed && p.config_changed && p.has_changes());

        // Identical sections -> no changes
        let same = merge_contract_update_payload(
            existing.clone(),
            2,
            json!({ "note": { "type": "object" } }),
            Some(json!({ "0": { "conventions": {} } })),
            None,
            Some(json!(["alpha", "beta"])),
            Some("original description"),
            Some(json!({ "canBeDeleted": false })),
        )
        .expect("merge");
        let p = DataContractUpdatePreview::between(1, 2, &existing, &same);
        assert_eq!(p.new_version, 2);
        assert!(!p.has_changes(), "{p:?}");

        // Index reordering is ignored; index change is detected
        let note = |indices: serde_json::Value| json!({ "note": { "type": "object", "properties": {}, "indices": indices } });
        let by_a = json!({ "name": "byA", "properties": [{ "a": "asc" }] });
        let by_b = json!({ "name": "byB", "properties": [{ "b": "asc" }] });
        let idx_base = json!({ "documentSchemas": note(json!([by_a.clone(), by_b.clone()])) });
        let idx_reordered = json!({ "documentSchemas": note(json!([by_b, by_a.clone()])) });
        assert!(section_changes(&idx_base, &idx_reordered, "documentSchemas").is_empty());
        let idx_changed = json!({ "documentSchemas": note(json!([by_a, { "name": "byB", "properties": [{ "b": "desc" }] }])) });
        assert_eq!(
            section_changes(&idx_base, &idx_changed, "documentSchemas").changed,
            vec!["note"]
        );

        // Object member reordering counts as a change
        let a: serde_json::Value = serde_json::from_str(
            r#"{"documentSchemas":{"note":{"type":"object","properties":{"z":{"type":"string","position":0},"a":{"type":"string","position":1}}}}}"#,
        ).unwrap();
        let b: serde_json::Value = serde_json::from_str(
            r#"{"documentSchemas":{"note":{"type":"object","properties":{"a":{"type":"string","position":1},"z":{"type":"string","position":0}}}}}"#,
        ).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            section_changes(&a, &b, "documentSchemas").changed,
            vec!["note"]
        );
        assert!(section_changes(&a, &a.clone(), "documentSchemas").is_empty());

        // Config member diff & moderator diff
        let cfg_a =
            json!({ "config": { "$formatVersion": "2", "readonly": false, "moderation": null } });
        let cfg_b = json!({ "config": { "$formatVersion": "2", "readonly": false, "moderation": { "moderators": { "$type": "contractOwner" } } } });
        let p = DataContractUpdatePreview::between(1, 2, &cfg_a, &cfg_b);
        assert!(p.config_changed && p.config_changed_fields == vec!["moderation"]);

        let (kept, revoked, granted) = (
            Identifier::from([1; 32]),
            Identifier::from([2; 32]),
            Identifier::from([3; 32]),
        );
        let (added, removed) = moderator_changes(
            &BTreeSet::from([kept, revoked]),
            &BTreeSet::from([kept, granted]),
        );
        assert_eq!(added, vec![bs58::encode(granted.to_buffer()).into_string()]);
        assert_eq!(
            removed,
            vec![bs58::encode(revoked.to_buffer()).into_string()]
        );
        assert_eq!(
            moderator_changes(&BTreeSet::from([kept]), &BTreeSet::from([kept])),
            (vec![], vec![])
        );
    }

    #[test]
    fn should_report_only_supplied_document_type_after_contract_rebuild_and_validate_config_object()
    {
        let pv = PlatformVersion::latest();
        let version = latest_config_version();
        let id = bs58::encode(Identifier::default().to_buffer()).into_string();
        let existing = build_contract(json!({
            "$formatVersion": "1",
            "id": id,
            "ownerId": id,
            "version": INITIAL_DATA_CONTRACT_VERSION,
            "documentSchemas": { "note": {
                "type": "object",
                "properties": { "message": { "type": "string", "position": 0, "maxLength": 63 } },
                "additionalProperties": false
            } },
            "keywords": ["alpha"],
            "description": "original description",
            "config": { "$formatVersion": version.to_string() }
        }));
        let existing_format = contract_format_json(&existing, "existing", pv).expect("format");
        let rebuild = |docs: serde_json::Value| {
            let merged = merge_contract_update_payload(
                existing_format.clone(),
                existing.version() + 1,
                docs,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("merge");
            let updated = build_contract(merged);
            let updated_format = contract_format_json(&updated, "updated", pv).expect("format");
            DataContractUpdatePreview::between(
                existing.version(),
                updated.version(),
                &existing_format,
                &updated_format,
            )
        };
        let untouched = rebuild(json!({}));
        assert!(!untouched.has_changes() && untouched.new_version == untouched.current_version + 1);
        let added = rebuild(json!({
            "comment": {
                "type": "object",
                "properties": { "text": { "type": "string", "position": 0, "maxLength": 63 } },
                "additionalProperties": false
            }
        }));
        assert_eq!(added.document_types.added, vec!["comment"]);
        assert!(added.document_types.changed.is_empty());
        assert!(!added.keywords_changed && !added.description_changed && !added.config_changed);

        // build_config_object cases
        let v_str = serde_json::Value::String(version.to_string());
        for empty in [None, Some("")] {
            let obj = build_config_object(empty, version).expect("empty config");
            assert_eq!(obj.get("$formatVersion"), Some(&v_str));
            assert_eq!(obj.len(), 1);
        }
        let flags = build_config_object(Some(r#"{"canBeDeleted":true}"#), version).expect("flags");
        assert_eq!(
            flags.get("canBeDeleted"),
            Some(&serde_json::Value::Bool(true))
        );
        assert_eq!(flags.get("$formatVersion"), Some(&v_str));

        let overwritten =
            build_config_object(Some(r#"{"$formatVersion":"0"}"#), version).expect("overwrite");
        assert_eq!(overwritten.get("$formatVersion"), Some(&v_str));

        for bad in ["[]", "\"x\"", "5"] {
            assert!(matches!(
                build_config_object(Some(bad), version),
                Err(PlatformWalletError::InvalidIdentityData(_))
            ));
        }

        // Round-trip built config validates at latest platform version
        let assembled = json!({
            "$formatVersion": "1",
            "id": id,
            "ownerId": id,
            "version": INITIAL_DATA_CONTRACT_VERSION,
            "documentSchemas": { "note": {
                "type": "object",
                "properties": { "message": { "type": "string", "position": 0, "maxLength": 63 } },
                "additionalProperties": false
            } },
            "config": serde_json::Value::Object(flags),
        });
        let format: DataContractInSerializationFormat =
            serde_json::from_str(&assembled.to_string()).expect("deserializes");
        let mut errors = vec![];
        assert!(DataContract::try_from_platform_versioned(format, true, &mut errors, pv).is_ok());
    }

    #[tokio::test]
    async fn should_preview_contract_updates_and_refuse_wrong_owner_or_stale_version() {
        let owner_id = Identifier::from([1; 32]);
        let contract = registered_contract_for(owner_id);
        let wallet = wallet_answering_only_the_fetch_of(&contract).await;
        let preview = wallet
            .identity()
            .preview_data_contract_update(
                &owner_id,
                &contract.id(),
                COMMENT_SCHEMA_JSON,
                None,
                None,
                Some(r#"["notes"]"#),
                None,
                None,
            )
            .await
            .expect("preview");
        assert_eq!(
            (preview.current_version, preview.new_version),
            (contract.version(), contract.version() + 1)
        );
        assert_eq!(preview.document_types.added, vec!["comment"]);
        assert!(
            preview.document_types.changed.is_empty()
                && preview.keywords_changed
                && !preview.description_changed
                && preview.has_changes()
        );

        // Wrong owner & stale reviewed version refused
        let wallet = wallet_answering_only_the_fetch_of(&contract).await;
        let err = wallet
            .identity()
            .preview_data_contract_update(
                &Identifier::from([9; 32]),
                &contract.id(),
                "{}",
                None,
                None,
                None,
                Some("new description"),
                None,
            )
            .await
            .expect_err("wrong owner");
        assert!(err.to_string().contains("cannot update with this identity"));

        let wallet = wallet_answering_only_the_fetch_of(&contract).await;
        let err = wallet
            .identity()
            .draft_data_contract_update(
                &owner_id,
                &contract.id(),
                r#"{"broken":{"type":"not-a-type"}}"#,
                None,
                None,
                None,
                None,
                None,
                Some(contract.version() + 7),
            )
            .await
            .err()
            .expect("stale");
        assert!(err.to_string().contains("not the reviewed version"));

        let def_c = registered_contract_for(Identifier::default());
        let wallet = wallet_answering_only_the_fetch_of(&def_c).await;
        let err = wallet
            .identity()
            .update_data_contract_with_signer(
                &Identifier::default(),
                &def_c.id(),
                r#"{"broken":{"type":"not-a-type"}}"#,
                None,
                None,
                None,
                None,
                None,
                Some(def_c.version() + 7),
                &available(&[1, 2]),
            )
            .await
            .expect_err("stale");
        assert!(err.to_string().contains("not the reviewed version"));

        // Moderator appointments through public preview
        let base58 = |id: Identifier| bs58::encode(id.to_buffer()).into_string();
        let (kept, revoked, granted) = (
            Identifier::from([0x11; 32]),
            Identifier::from([0x22; 32]),
            Identifier::from([0x33; 32]),
        );
        let cfg_v = latest_config_version().to_string();
        let mod_c = build_contract(json!({
            "$formatVersion": "1", "id": base58(Identifier::from([9; 32])), "ownerId": base58(owner_id),
            "version": INITIAL_DATA_CONTRACT_VERSION,
            "documentSchemas": { "note": { "type": "object", "properties": { "message": { "type": "string", "position": 0, "maxLength": 63 } }, "additionalProperties": false } },
            "config": { "$formatVersion": cfg_v, "moderation": { "moderators": { "$type": "appointedModerators", "identities": [base58(kept), base58(revoked)] } } }
        }));
        assert_eq!(named_moderators(&mod_c), BTreeSet::from([kept, revoked]));
        let wallet = wallet_answering_only_the_fetch_of(&mod_c).await;
        let cfg_json = json!({ "$formatVersion": cfg_v, "moderation": { "moderators": { "$type": "appointedModerators", "identities": [base58(kept), base58(granted)] } } }).to_string();
        let preview = wallet
            .identity()
            .preview_data_contract_update(
                &owner_id,
                &mod_c.id(),
                "{}",
                None,
                None,
                None,
                None,
                Some(&cfg_json),
            )
            .await
            .expect("preview");
        assert_eq!(
            (preview.moderators_added, preview.moderators_removed),
            (vec![base58(granted)], vec![base58(revoked)])
        );
        assert!(preview.config_changed && preview.config_changed_fields == vec!["moderation"]);
    }

    #[tokio::test]
    async fn should_fallback_to_next_signing_key_on_contract_create_and_update() {
        // Key fallback on create, update, exhausted keys, and disabled key
        let owner = Identifier::default();
        let sdk_with_nonce = || async {
            let mut sdk = mock_latest_sdk();
            sdk.mock()
                .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
                .await
                .unwrap();
            sdk
        };
        let sdk_with_contract_and_nonce = |c: &DataContract| {
            let c = c.clone();
            async move {
                let mut sdk = mock_latest_sdk();
                sdk.mock()
                    .expect_fetch(c.id(), Some(c.clone()))
                    .await
                    .unwrap();
                sdk.mock()
                    .expect_fetch((owner, c.id()), Some(IdentityContractNonceFetcher(3)))
                    .await
                    .unwrap();
                sdk
            }
        };

        let wallet =
            wallet_with_signing_keys_on(sdk_with_nonce().await, Arc::new(NoPlatformPersistence))
                .await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                NOTE_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no broadcast");
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", err));

        let c = registered_contract_for(owner);
        let wallet = wallet_with_signing_keys_on(
            sdk_with_contract_and_nonce(&c).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let err = wallet
            .identity()
            .update_data_contract_with_signer(
                &owner,
                &c.id(),
                COMMENT_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no broadcast");
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", err));

        let wallet = wallet_with_signing_keys_on(
            sdk_with_contract_and_nonce(&c).await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[1, 2]);
        let err = wallet
            .identity()
            .update_data_contract_with_signer(
                &owner,
                &c.id(),
                COMMENT_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no key");
        assert_eq!(signer.asked(), vec![1, 2]);
        assert!(
            matches!(&err, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(m))) if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) && m.contains("the stored private key is not key 2's"))
        );

        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk_with_nonce().await).await;
        let err = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                NOTE_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .unwrap_err();
        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3]);
        assert!(format!("{err:?}").contains("BroadcastStateTransitionRequest"));
    }

    #[tokio::test]
    async fn should_probe_protocol_version_when_creating_data_contract() {
        let owner = Identifier::default();
        // Protocol version probing on create: (1) probes & succeeds, (2) unprobed returns ProtocolVersionNotActive, (3) token-only builds at v14
        let started_at = PlatformVersion::get(14).unwrap();
        let mut sdk = SdkBuilder::new_mock()
            .with_initial_version(started_at)
            .build()
            .unwrap();
        let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
            index: 0,
            first_block_time: 0,
            first_block_height: 0,
            first_core_block_height: 0,
            fee_multiplier_permille: 0,
            protocol_version: LATEST_VERSION,
        });
        sdk.mock()
            .expect_fetch::<ExtendedEpochInfo, _>(
                LimitQuery {
                    query: EpochQuery::genesis(),
                    limit: Some(1),
                    start_info: None,
                },
                Some(epoch.clone()),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
                LimitQuery {
                    query: EpochQuery::ascending_from(0),
                    limit: Some(2),
                    start_info: None,
                },
                Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[]);
        let err = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                NOTE_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no broadcast");
        assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &err));

        let wallet = wallet_with_signing_keys_on(
            SdkBuilder::new_mock()
                .with_initial_version(started_at)
                .build()
                .unwrap(),
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[]);
        let err = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                NOTE_SCHEMA_JSON,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("nothing");
        let not_active = matches!(&err, PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required, .. }) if *required > 14);
        assert_eq!(
            not_active,
            !dpp::BUILT_WITH_LEGACY_SCHEMA_VALIDATION,
            "{err:?}"
        );
        if not_active {
            assert!(signer.asked().is_empty());
        }

        let mut sdk = SdkBuilder::new_mock()
            .with_initial_version(started_at)
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[]);
        let tokens = serde_json::to_string(&json!({ "0": TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()) })).unwrap();
        assert_eq!(
            wallet.identity().sdk.version().protocol_version,
            started_at.protocol_version
        );
        let err = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                "{}",
                Some(&tokens),
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no broadcast");
        assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &err));
    }
}
