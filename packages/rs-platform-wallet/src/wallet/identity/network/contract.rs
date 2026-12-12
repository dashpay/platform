//! Data contract create / update operations on `IdentityWallet`.

use super::signing_key::{AvailableSigningKey, SignerRef};

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::INITIAL_DATA_CONTRACT_VERSION;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, PartialIdentity, Purpose, SecurityLevel};
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
use std::collections::BTreeSet;

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_contract::{
    ensure_private_document_entries_fit, PutContract,
};
use dash_sdk::platform::Fetch;

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::*;

impl IdentityWallet {
    /// Create a new data contract owned by `owner_identity_id` and
    /// broadcast it to Platform.
    ///
    /// The contract content arrives as JSON strings — every field
    /// beyond `documents_schema_json` is optional and absent when
    /// `None`. The function:
    ///   1. Looks up `owner_identity_id` in the in-memory wallet
    ///      manager, picks a CRITICAL + AUTHENTICATION + ECDSA
    ///      key (DPP requires that exact triple for a contract-
    ///      create signature).
    ///   2. Generates the deterministic contract id from
    ///      `(owner_id, identity_nonce)`.
    ///   3. Assembles a V1 serialization-format payload carrying
    ///      every supplied field, deserializes it via the public
    ///      `DataContractInSerializationFormat` enum entry point,
    ///      and validates through `try_from_platform_versioned`.
    ///   4. Broadcasts via
    ///      `DataContract::put_to_platform_and_wait_for_response`
    ///      on the platform-wallet runtime.
    ///   5. Returns the confirmed `DataContract` from Platform.
    ///
    /// # JSON shapes
    ///
    /// - `documents_schema_json`: object keyed by document type
    ///   name, each value a JSON Schema. Pass `"{}"` for token-
    ///   only contracts.
    /// - `tokens_schema_json`: object keyed by stringified slot
    ///   index (`"0"`, `"1"`, …), each value a `TokenConfiguration`
    ///   JSON. The Swift form's three-level `$formatVersion: "0"`
    ///   tags (token / convention / localization) are required —
    ///   the V1 struct's tagged enums fail to deserialize without
    ///   them.
    /// - `groups_schema_json`: object keyed by stringified group
    ///   position, each value a `Group` JSON.
    /// - `keywords_json`: JSON array of strings.
    /// - `description`: plain (non-JSON) string.
    /// - `config_json`: `DataContractConfig` JSON, or `None`. The
    ///   function always tags the assembled config with the
    ///   protocol-required `$formatVersion` (the running
    ///   `PlatformVersion`'s `contract_versions.config
    ///   .default_current_version`) — since protocol v12 the network
    ///   rejects a V0 config, so a hardcoded "0" tag would fail. A
    ///   flags-only or absent config deserializes into a valid V1
    ///   because every `DataContractConfigV1` field has a serde
    ///   default.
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
        let signing_key = {
            let identity = self.identity_snapshot(owner_identity_id).await?;
            identity
                .available_signing_key(
                    signer,
                    Purpose::AUTHENTICATION,
                    &[SecurityLevel::CRITICAL],
                    &[KeyType::ECDSA_SECP256K1],
                    false,
                )?
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(
                        "No CRITICAL authentication key found on owner identity \
                         (required to sign a contract-create state transition)"
                            .to_string(),
                    )
                })?
                .clone()
        };

        let platform_version = self.core.sdk.version();
        let config_format_version = platform_version
            .dpp
            .contract_versions
            .config
            .default_current_version;

        let placeholder_id = Identifier::default();

        let mut format_value = serde_json::Map::new();
        format_value.insert(
            "$formatVersion".to_string(),
            serde_json::Value::String("1".to_string()),
        );
        format_value.insert(
            "id".to_string(),
            serde_json::Value::String(bs58::encode(placeholder_id.to_buffer()).into_string()),
        );
        format_value.insert(
            "ownerId".to_string(),
            serde_json::Value::String(bs58::encode(owner_identity_id.to_buffer()).into_string()),
        );
        format_value.insert(
            "version".to_string(),
            serde_json::Value::Number(serde_json::Number::from(INITIAL_DATA_CONTRACT_VERSION)),
        );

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
            format_value.insert(
                "description".to_string(),
                serde_json::Value::String(s.to_string()),
            );
        }
        let config_obj = build_config_object(config_json, config_format_version)?;
        format_value.insert("config".to_string(), serde_json::Value::Object(config_obj));

        let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(format_value))
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to serialize contract format: {e}"
                ))
            })?;
        let format: DataContractInSerializationFormat =
            serde_json::from_str(&serialized).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to assemble contract format: {e}\n\nAssembled JSON:\n{serialized}"
                ))
            })?;

        let mut errors = vec![];
        let data_contract =
            DataContract::try_from_platform_versioned(format, true, &mut errors, platform_version)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to build contract: {e}\n\nAssembled JSON:\n{serialized}"
                    ))
                })?;

        let confirmed = data_contract
            .put_to_platform_and_wait_for_response(
                &self.core.sdk,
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
            })?;

        Ok(confirmed)
    }

    /// Update an existing data contract owned by `owner_identity_id`
    /// and broadcast the change to Platform.
    ///
    /// Mirrors `create_data_contract_with_signer` but targets an
    /// already-registered contract. Unlike create, the caller-supplied
    /// JSON sections are *merged onto the fetched on-chain contract*
    /// rather than used to build the payload from scratch. A
    /// `DataContractUpdateTransition` broadcasts a complete contract
    /// definition (not a diff), so anything the caller omits would
    /// otherwise be reset to serde defaults — wiping live keywords /
    /// description / config and, worse, dropping document-type / token /
    /// group entries (which DPP rejects as illegal removals). Seeding
    /// from `existing` keeps every untouched section intact. The
    /// function:
    ///   1. Looks up `owner_identity_id` in the in-memory wallet
    ///      manager and picks the CRITICAL + AUTHENTICATION + ECDSA
    ///      key (same triple a contract-create signature requires).
    ///   2. Fetches the *current* contract from Platform and validates
    ///      that it is actually owned by `owner_identity_id` — this
    ///      runs *before* any nonce fetch/bump so a bad (owner,
    ///      contract) pair fails as a local validation error instead of
    ///      consuming nonce state. The bumped version is
    ///      `existing.version() + 1` (DPP rejects an update that doesn't
    ///      strictly increment the version), so the caller doesn't have
    ///      to track local version state.
    ///   3. Serializes `existing` into its canonical
    ///      `DataContractInSerializationFormat` JSON (already a valid V1
    ///      on-chain contract, so the config version is preserved with
    ///      no manual tagging), then overlays the caller's sections:
    ///      `documentSchemas` / `tokens` / `groups` are merged key-by-
    ///      key (add or replace an entry; never drop an existing one),
    ///      and `keywords` / `description` / `config` are overridden
    ///      only when the caller supplies them. The id + owner stay as
    ///      `existing`'s and the version is the bumped value. The merged
    ///      Value is deserialized via the public
    ///      `DataContractInSerializationFormat` enum entry point and
    ///      validated through `try_from_platform_versioned`.
    ///   4. Fetches + bumps the identity-contract nonce, builds a
    ///      `DataContractUpdateTransition`, signs it via the external
    ///      signer, broadcasts, and waits for the confirmed contract.
    ///
    /// `expected_current_version` binds the update to the contract a
    /// caller reviewed (see `preview_data_contract_update`): when it is
    /// `Some` and the contract Platform now holds is at another version,
    /// the update is refused before any nonce is read, and the caller
    /// should review again. `None` updates whatever version is live.
    ///
    /// A broadcast that may have reached Platform but whose result could
    /// not be confirmed comes back as the SDK's
    /// `StateTransitionResultUnconfirmed`: the update may have executed.
    ///
    /// # JSON shapes
    ///
    /// Identical to `create_data_contract_with_signer`, but every
    /// section is *additive / overlay*: an empty `documents_schema_json`
    /// (`"{}"`) or a `None` for an optional section preserves whatever
    /// is already on-chain rather than clearing it. Because the payload
    /// is seeded from the fetched V1 contract, the config keeps its
    /// on-chain `$formatVersion` automatically; a caller-supplied
    /// `config_json` is only used to override it.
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
        let signing_key = {
            let identity = self.identity_snapshot(owner_identity_id).await?;
            identity
                .available_signing_key(
                    signer,
                    Purpose::AUTHENTICATION,
                    &[SecurityLevel::CRITICAL],
                    &[KeyType::ECDSA_SECP256K1],
                    false,
                )?
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(
                        "No CRITICAL authentication key found on owner identity \
                         (required to sign a contract-update state transition)"
                            .to_string(),
                    )
                })?
                .clone()
        };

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
        let platform_version = self.core.sdk.version();

        let new_identity_contract_nonce = self
            .core
            .sdk
            .get_identity_contract_nonce(*owner_identity_id, *contract_id, true, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        let key_id = {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            signing_key.id()
        };
        let partial_identity = PartialIdentity {
            id: *owner_identity_id,
            loaded_public_keys: [(key_id, signing_key.clone())].into_iter().collect(),
            balance: None,
            revision: None,
            not_found_public_keys: Default::default(),
        };

        let transition = DataContractUpdateTransition::new_from_data_contract(
            updated,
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
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to build contract-update transition: {e}"
            ))
        })?;

        let confirmed = transition
            .broadcast_and_wait_for_affected_state::<DataContract>(&self.core.sdk, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        self.register_contract_for_proof_verification(&confirmed);

        Ok(confirmed)
    }

    /// Report what `update_data_contract_with_signer` would change, called
    /// with the same sections, without signing or broadcasting anything.
    ///
    /// Fetches the contract as Platform holds it, checks that
    /// `owner_identity_id` owns it, merges the supplied sections onto it and
    /// builds the updated contract exactly as the update does, then compares
    /// the two. A section the update would refuse to build (JSON that does
    /// not parse, a schema the contract parser rejects, a private document
    /// type whose entries do not fit) is the same error here.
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
        let platform_version = self.core.sdk.version();
        let existing_format = contract_format_json(&draft.existing, "existing", platform_version)?;
        let updated_format = contract_format_json(&draft.updated, "updated", platform_version)?;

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
        let existing = DataContract::fetch(&self.core.sdk, *contract_id)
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

        let platform_version = self.core.sdk.version();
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

/// The contract Platform holds and the contract an update would put in its
/// place, as `IdentityWallet::draft_data_contract_update` builds them.
struct ContractUpdateDraft {
    existing: DataContract,
    updated: DataContract,
}

/// The entries of one keyed section of a contract (document types by name,
/// tokens or groups by position) that an update adds or changes. An update
/// never removes an entry: the sections it supplies are merged onto the
/// contract Platform holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractSectionChanges {
    /// Keys the contract does not have yet.
    pub added: Vec<String>,
    /// Keys the contract has, with a different definition.
    pub changed: Vec<String>,
}

impl ContractSectionChanges {
    /// Whether the update leaves the section as it is.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty()
    }
}

/// What an update would change in a data contract, read against the contract
/// as Platform holds it. Built by
/// `IdentityWallet::preview_data_contract_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataContractUpdatePreview {
    /// The version of the contract Platform holds.
    pub current_version: u32,
    /// The version the update would give it.
    pub new_version: u32,
    /// Document types, by name.
    pub document_types: ContractSectionChanges,
    /// Tokens, by contract position.
    pub tokens: ContractSectionChanges,
    /// Groups, by contract position.
    pub groups: ContractSectionChanges,
    /// Whether the keywords would differ.
    pub keywords_changed: bool,
    /// Whether the description would differ.
    pub description_changed: bool,
    /// Whether the contract configuration would differ.
    pub config_changed: bool,
    /// The members of the contract configuration that would differ (for
    /// example `readonly` or `moderation`), sorted.
    pub config_changed_fields: Vec<String>,
    /// Identities the configuration would newly name as moderators, base58,
    /// sorted: the appointed set, or the interim set of an elected contract.
    pub moderators_added: Vec<String>,
    /// Identities the configuration would no longer name as moderators.
    pub moderators_removed: Vec<String>,
}

impl DataContractUpdatePreview {
    /// Whether the update would change anything besides the version, which
    /// every update raises.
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
        .and_then(|moderation| moderation.moderators.identity_ids())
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

fn with_indices_by_name(definition: &serde_json::Value) -> serde_json::Value {
    let mut definition = definition.clone();
    if let Some(serde_json::Value::Array(indices)) = definition.get_mut("indices") {
        indices.sort_by(|a, b| {
            let name = |index: &serde_json::Value| {
                index
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            name(a).cmp(&name(b))
        });
    }
    definition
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
    let differs = |existing: &serde_json::Value, updated: &serde_json::Value| {
        if section == "documentSchemas" {
            let existing_text = with_indices_by_name(existing).to_string();
            let updated_text = with_indices_by_name(updated).to_string();
            existing_text != updated_text
        } else {
            existing != updated
        }
    };
    for (key, definition) in updated_entries {
        match existing_entries.and_then(|entries| entries.get(key)) {
            None => changes.added.push(key.clone()),
            Some(existing_definition) if differs(existing_definition, definition) => {
                changes.changed.push(key.clone())
            }
            Some(_) => {}
        }
    }
    let positions_then_names = |key: &String| match key.parse::<u64>() {
        Ok(position) => (0, position, String::new()),
        Err(_) => (1, 0, key.clone()),
    };
    changes.added.sort_by_cached_key(positions_then_names);
    changes.changed.sort_by_cached_key(positions_then_names);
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

/// Overlay the caller-supplied update sections onto `base` — the
/// serialization-format JSON of the *fetched* on-chain contract.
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

    obj.insert(
        "version".to_string(),
        serde_json::Value::Number(serde_json::Number::from(new_version)),
    );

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
        obj.insert(
            "description".to_string(),
            serde_json::Value::String(s.to_string()),
        );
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

/// Merge a caller-supplied keyed map (`addition`, e.g. document
/// schemas keyed by type name, or tokens keyed by stringified slot)
/// into the same section already present in `base`. Adds or replaces
/// each key; never drops an existing one. Inserts the section if the
/// base didn't carry it. `addition` must be a JSON object.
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
        Some(serde_json::Value::Object(existing)) => {
            for (k, v) in addition {
                existing.insert(k, v);
            }
        }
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
        serde_json::Value::String(config_format_version.to_string()),
    );
    Ok(config_obj)
}

#[cfg(test)]
mod tests;
