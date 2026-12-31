//! Data contract create / update operations on `IdentityWallet`.

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::SignerRef;
use crate::WalletResult;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::ContractFeeShares;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::config::{property as config_property, DataContractConfig};
use dpp::data_contract::document_type::permissions::{
    registers_document_permissions, PERMISSIONS as DOCUMENT_PERMISSIONS,
};
use dpp::data_contract::full_validation_is_built_in;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::INITIAL_DATA_CONTRACT_VERSION;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, PartialIdentity, Purpose, SecurityLevel};
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned, PLATFORM_VERSIONS};
use dpp::ProtocolError;
use std::collections::BTreeSet;

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use dash_sdk::platform::transition::fee_shares::fee_shares_requirement;
use dash_sdk::platform::transition::put_contract::{
    ensure_private_document_entries_fit, PutContractWithWaitResult, CONTRACT_CREATE_SIGNING_LEVELS,
    CONTRACT_UPDATE_SIGNING_LEVELS,
};
use dash_sdk::platform::Fetch;

use crate::error::PlatformWalletError;
use crate::write_evidence::{WriteStep, Written};

use super::signing_key::{reports_key_unavailable, SigningAttempts};
use super::*;

const LATER_CONTRACT_VERSION: &str = "a data contract built at a later protocol version";

pub(super) fn contract_signing_key(
    identity: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    scope: SigningScope<'_>,
    transition: &str,
    stopped: &StoppedKeyTypes,
) -> WalletResult<IdentityPublicKey> {
    let no_limits = if scope == SigningScope::ContractWrite {
        ", which no key with a budget or an expiry can sign"
    } else {
        ""
    };
    super::signing_key::contract_signing_key(identity, signer, security_levels, scope, stopped)?
        .cloned()
        .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: identity.id(),
            purposes: vec![Purpose::AUTHENTICATION],
            security_levels: security_levels.to_vec(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a contract-{transition} state transition{no_limits}"),
        })
}

impl IdentityWallet {
    async fn contract_signing_key_now(
        &self,
        owner_identity_id: &Identifier,
        signer: &impl Signer<IdentityPublicKey>,
        security_levels: &[SecurityLevel],
        transition: &str,
    ) -> WalletResult<IdentityPublicKey> {
        let identity = {
            let info = self.core.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            info.identity_manager
                .identity(owner_identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*owner_identity_id))?
        };
        contract_signing_key(
            &identity,
            signer,
            security_levels,
            SigningScope::ContractWrite,
            transition,
            &self.core.sdk.stopped_key_types(),
        )
    }

    async fn require_contract_version(
        &self,
        required: &PlatformVersion,
        feature: &'static str,
    ) -> WalletResult<&'static PlatformVersion> {
        self.core
            .sdk
            .ensure_protocol_requirement(ProtocolRequirement {
                protocol_version: required.protocol_version,
                method: "broadcast_state_transition",
                feature: Some(feature),
            })
            .await?;
        Ok(self.core.sdk.version())
    }

    /// Create a new data contract owned by `owner_identity_id` and
    /// broadcast it to Platform.
    ///
    /// The contract content arrives as JSON strings — every field
    /// beyond `documents_schema_json` is optional and absent when
    /// `None`. The function:
    ///   1. Looks up `owner_identity_id` in the in-memory wallet
    ///      manager and picks an AUTHENTICATION key of one of
    ///      `WALLET_SIGNING_KEY_TYPES` at HIGH or stronger short of
    ///      MASTER, the levels DPP accepts for a contract-create signature
    ///      (HIGH preferred).
    ///   2. Generates the deterministic contract id from
    ///      `(owner_id, identity_nonce)`.
    ///   3. Assembles a V1 serialization-format payload carrying
    ///      every supplied field, deserializes it via the public
    ///      `DataContractInSerializationFormat` enum entry point,
    ///      and validates through `try_from_platform_versioned`.
    ///   4. Broadcasts via
    ///      `DataContract::put_to_platform_and_wait_for_response_with_wait_result`
    ///      on the platform-wallet runtime.
    ///   5. Returns the confirmed `DataContract` from Platform, with what the wait
    ///      for the create established ([`WriteStep::DataContractCreate`]).
    ///
    /// Every refusal before the contract is signed (a section that does not parse or build, a
    /// protocol version that does not admit it) is refused before dispatch (`NotSent`).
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
    ///   protocol-required `$formatVersion`: the version dpp reads it as
    ///   at the running `PlatformVersion`, its default config version or,
    ///   for a config declaring `roles` or `feeShares` where that version
    ///   admits one, the config version carrying them (a declaration of fee
    ///   shares is held to dpp's rules for one before the contract is
    ///   signed). Since protocol v12 the network
    ///   rejects a V0 config, so a hardcoded "0" tag would fail. A
    ///   flags-only or absent config deserializes into a valid config of
    ///   the tagged version because every field of the config has a serde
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
    ) -> WalletResult<Written<DataContract>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        // Everything up to the first signature refuses without sending anything.
        let (first_key, data_contract) = async {
            let first_key = self
                .contract_signing_key_now(
                    owner_identity_id,
                    signer,
                    &CONTRACT_CREATE_SIGNING_LEVELS,
                    "create",
                )
                .await?;

            // The SDK derives the real id when it fetches the nonce for broadcast.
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
                serde_json::Value::String(
                    bs58::encode(owner_identity_id.to_buffer()).into_string(),
                ),
            );
            format_value.insert(
                "version".to_string(),
                serde_json::Value::Number(serde_json::Number::from(INITIAL_DATA_CONTRACT_VERSION)),
            );

            let document_schemas =
                parse_required_json("documents_schema_json", documents_schema_json)?;
            let declares_permissions = matches!(
                &document_schemas,
                serde_json::Value::Object(schemas) if schemas_declare_permissions(schemas)
            );
            format_value.insert("documentSchemas".to_string(), document_schemas);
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
            let config_obj = parse_config_object(config_json)?;

            let declares = DocumentPermissionsDeclared {
                permissions: declares_permissions,
                roles: config_declares_roles(&config_obj),
                fee_shares: config_declares_fee_shares(&config_obj),
            };

            // Parse the caller's sections once. Only the config tag and validation depend
            // on the protocol version. Check the proposed version locally before asking
            // the network, so a malformed contract still reports its own error.
            let mut platform_version = self.core.sdk.version();
            let mut asked_the_network = false;
            let data_contract = loop {
                let built_at = if !asked_the_network && !declares.admitted_at(platform_version) {
                    first_version_after_that(platform_version, |later| declares.admitted_at(later))
                        .unwrap_or(platform_version)
                } else {
                    platform_version
                };

                let (format, serialized) =
                    assembled_format(&format_value, config_obj.clone(), built_at)?;

                let mut errors = vec![];
                match DataContract::try_from_platform_versioned(format, true, &mut errors, built_at)
                {
                    Ok(data_contract)
                        if built_at.protocol_version == platform_version.protocol_version =>
                    {
                        // The declaration's own rules are dpp's, and Platform refuses a
                        // create that breaks them without a fee: asked before anything is
                        // signed.
                        check_declared_fee_shares(data_contract.config(), built_at)?;
                        break data_contract;
                    }
                    Ok(data_contract) => {
                        asked_the_network = true;
                        platform_version = self
                            .require_contract_version(built_at, declares.feature())
                            .await?;
                        if platform_version.protocol_version == built_at.protocol_version {
                            check_declared_fee_shares(data_contract.config(), built_at)?;
                            break data_contract;
                        }
                    }
                    Err(e) => {
                        let failure = || {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to build contract: {e}\n\nAssembled JSON:\n{serialized}"
                            ))
                        };
                        if asked_the_network {
                            return Err(failure());
                        }
                        let builds_at = first_version_after_that(built_at, |later| {
                            builds_under_full_validation(&format_value, &config_obj, later)
                        });
                        let requirement = if matches!(e, ProtocolError::NotSupported(_))
                            && !full_validation_is_built_in(built_at)
                        {
                            // Even an invalid schema needs a validating version to report
                            // its own error when legacy checks are absent from this build.
                            let validates_at =
                                first_version_after_that(built_at, full_validation_is_built_in);
                            match (validates_at, builds_at) {
                                (Some(first), Some(later))
                                    if later.protocol_version > first.protocol_version =>
                                {
                                    Some((later, LATER_CONTRACT_VERSION))
                                }
                                (Some(first), _) => {
                                    Some((first, "a data contract validated before it is signed"))
                                }
                                (None, _) => None,
                            }
                        } else {
                            Some((builds_at.ok_or_else(failure)?, LATER_CONTRACT_VERSION))
                        };
                        asked_the_network = true;
                        platform_version = match requirement {
                            Some((required, feature)) => {
                                self.require_contract_version(required, feature).await?
                            }
                            None => self.core.sdk.version(),
                        };
                    }
                }
            };
            // The loop above asks the network only when this SDK's own version does not
            // admit the contract. A declaration of fee shares is taken by nodes from protocol
            // version 16 whatever version this SDK was seeded or pinned at, so the network
            // is shown to run it before the contract is signed: nothing is asked when a
            // verified answer has shown it already.
            if declares.fee_shares {
                self.core
                    .sdk
                    .ensure_protocol_requirement(fee_shares_requirement())
                    .await?;
            }
            Ok::<_, PlatformWalletError>((first_key, data_contract))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;

        let data_contract = &data_contract;
        let waited = signer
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
                        .put_to_platform_and_wait_for_response_with_wait_result(
                            &self.core.sdk,
                            signing_key,
                            &SignerRef(signer),
                            None,
                        )
                        .await
                        .map_err(PlatformWalletError::signed_write_failure(
                            "Failed to put data contract to platform",
                        ))
                },
            )
            .await?;

        Ok(Written::waited(WriteStep::DataContractCreate, waited))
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
    ///      manager and picks a CRITICAL AUTHENTICATION key of one of
    ///      `WALLET_SIGNING_KEY_TYPES`, the only level DPP accepts for a
    ///      contract-update signature.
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
    ///      signer, broadcasts, and waits for the confirmed contract, which
    ///      it returns with what that wait established
    ///      ([`WriteStep::DataContractUpdate`]).
    ///
    /// `expected_current_version` binds the update to the contract a caller reviewed (see
    /// `preview_data_contract_update`): when it is `Some` and the contract Platform now holds is at
    /// another version, the update is refused before any nonce is read, and the caller should
    /// review again. `None` updates whatever version is live.
    ///
    /// Every refusal before the transition is signed (a moved version, a section that does not
    /// parse or build, the nonce read) is refused before dispatch (`NotSent`). A refusal Platform
    /// made in a block that a proved receipt confirms comes back as the SDK's
    /// `StateTransitionBroadcastError` with its consensus cause. A broadcast that may have reached
    /// Platform but whose result could not be confirmed comes back as the SDK's
    /// `StateTransitionResultUnconfirmed`: the update may have executed.
    ///
    /// # JSON shapes
    ///
    /// The sections take the same shapes as `create_data_contract_with_signer`. Document schemas,
    /// tokens and groups are merged by key, and omitted sections keep their on-chain values.
    /// A supplied `config_json` replaces the config. The stored `$formatVersion` carries over
    /// when omitted, and the stored shared roles carry over when `roles` is omitted or `null`.
    /// Explicit shared roles must match the stored declaration.
    ///
    /// Fee shares (`feeShares`) are declared once and for good. The stored declaration
    /// carries over when `feeShares` is omitted or `null`, so an update never drops one by
    /// leaving it out. A contract that declares none may be given one, by this update alone,
    /// and the config is then read at the version that carries a declaration. An explicit
    /// declaration for a contract that has one must be the stored one: dpp's update rule
    /// refuses any other before the update is signed.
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
    ) -> WalletResult<Written<DataContract>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signer = &SigningAttempts::new(signer);
        // Everything up to the first signature refuses without sending anything.
        let (first_key, updated, new_identity_contract_nonce) = async {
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

            // An update of a contract that declares fee shares, or adds them, is taken by
            // nodes from protocol version 16: the network is shown to run it before a nonce
            // is taken and the update is signed.
            if updated.config().fee_shares().is_some() {
                self.core
                    .sdk
                    .ensure_protocol_requirement(fee_shares_requirement())
                    .await?;
            }

            let new_identity_contract_nonce = self
                .core
                .sdk
                .get_identity_contract_nonce(*owner_identity_id, *contract_id, true, None)
                .await
                .map_err(PlatformWalletError::Sdk)?;
            Ok::<_, PlatformWalletError>((first_key, updated, new_identity_contract_nonce))
        }
        .await
        .map_err(PlatformWalletError::before_dispatch)?;
        let platform_version = self.core.sdk.version();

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
                    let key_id = {
                        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
                        signing_key.id()
                    };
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
                            .before_dispatch()
                        }
                    })
                },
            )
            .await?;

        let waited = transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<DataContract>(
                &self.core.sdk,
                None,
            )
            .await
            .map_err(PlatformWalletError::Sdk)?;

        Ok(self.settle_contract_update(waited))
    }

    /// Registers the contract an update's wait confirmed, for the proofs of later writes to
    /// resolve it, and hands it back with what that wait established.
    fn settle_contract_update(
        &self,
        waited: TypedWaitResult<DataContract>,
    ) -> Written<DataContract> {
        self.register_contract_for_proof_verification(&waited.value);
        Written::waited(WriteStep::DataContractUpdate, waited)
    }

    /// Report what `update_data_contract_with_signer` would change, called
    /// with the same sections, without signing or broadcasting anything.
    ///
    /// Fetches the contract as Platform holds it, checks that `owner_identity_id` owns it, merges
    /// the supplied sections onto it and builds the updated contract exactly as the update does,
    /// then compares the two. A section the update would refuse to build (JSON that does not parse,
    /// a schema the contract parser rejects, a private document type whose entries do not fit) is
    /// the same error here.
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
    ) -> WalletResult<DataContractUpdatePreview> {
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
    ) -> WalletResult<ContractUpdateDraft> {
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

        let documents = parse_required_json("documents_schema_json", documents_schema_json)?;
        let tokens = parse_optional_json("tokens_schema_json", tokens_schema_json)?;
        let groups = parse_optional_json("groups_schema_json", groups_schema_json)?;
        let keywords = parse_optional_json("keywords_json", keywords_json)?;
        let mut config = parse_optional_json("config_json", config_json)?;
        let stored_config = existing.config();
        let inherited_roles = config
            .as_mut()
            .and_then(serde_json::Value::as_object_mut)
            .filter(|config| !config_declares_roles(config))
            .and_then(|config| {
                config.shift_remove(config_property::ROLES);
                stored_config.roles()
            });
        // Fee shares are declared for good: a supplied config that leaves them out, or sets
        // them to null, keeps the stored declaration, as it keeps the stored roles. One that
        // declares them is read at the config version dpp reads a declaration at, never at a
        // lower one carried over from a contract that had none, which would parse the config
        // around the declaration and drop it.
        let mut inherited_fee_shares = None;
        if let Some(supplied) = config.as_mut().and_then(serde_json::Value::as_object_mut) {
            if config_declares_fee_shares(supplied) {
                let declares_roles =
                    config_declares_roles(supplied) || stored_config.roles().is_some();
                let read_as = DataContractConfig::version_to_read_declaring(
                    declares_roles,
                    true,
                    platform_version,
                )
                .map_err(PlatformWalletError::identity_failure("Invalid config_json"))?
                .max(stored_config.version());
                let tagged_lower = supplied
                    .get("$formatVersion")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|tag| tag.parse::<u16>().ok())
                    .is_none_or(|tag| tag < read_as);
                if tagged_lower {
                    supplied.insert(
                        "$formatVersion".to_string(),
                        serde_json::Value::String(read_as.to_string()),
                    );
                }
            } else {
                supplied.shift_remove(config_property::FEE_SHARES);
                inherited_fee_shares = stored_config.fee_shares();
            }
        }

        let merged_value = merge_contract_update_payload(
            base_value,
            new_version,
            documents,
            tokens,
            groups,
            keywords,
            description.filter(|s| !s.is_empty()),
            config,
        )?;

        let serialized = serde_json::to_string_pretty(&merged_value).map_err(
            PlatformWalletError::identity_failure("Failed to serialize updated contract format"),
        )?;
        let mut format: DataContractInSerializationFormat =
            serde_json::from_str(&serialized).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to assemble updated contract format: {e}\n\nAssembled JSON:\n{serialized}"
                ))
            })?;

        // The JSON update uses the schema form (V1 for contracts with roles). Restore the typed
        // declarations before DPP builds document types that can refer to them.
        if let DataContractInSerializationFormat::V1(format) = &mut format {
            if let DataContractConfig::V3(config) = &mut format.config {
                if let Some(roles) = inherited_roles {
                    config.roles.clone_from(roles);
                }
                if let Some(fee_shares) = inherited_fee_shares {
                    config.fee_shares = Some(fee_shares.clone());
                }
            }
        }

        // The update rule is dpp's: roles are fixed at creation, and fee shares are declared
        // once and never changed or removed. Asked here whenever either side declares one, so
        // a config that would lose or change a declaration is refused before it is signed.
        if stored_config.roles().is_some()
            || format.config().roles().is_some()
            || stored_config.fee_shares().is_some()
            || format.config().fee_shares().is_some()
        {
            let validation = stored_config
                .validate_update(format.config(), existing.id(), platform_version)
                .map_err(|error| PlatformWalletError::Sdk(error.into()))?;
            if let Some(error) = validation.errors.into_iter().next() {
                return Err(PlatformWalletError::Sdk(ProtocolError::from(error).into()));
            }
        }
        // A declaration the update adds keeps the rules of a declaration, which dpp judges.
        if stored_config.fee_shares().is_none() {
            check_declared_fee_shares(format.config(), platform_version)?;
        }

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

/// The entries of one keyed section of a contract (document types by name, tokens or groups by
/// position) that an update adds or changes. An update never removes an entry: the sections it
/// supplies are merged onto the contract Platform holds.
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

/// What an update would change in a data contract, read against the contract as Platform holds it.
/// Built by `IdentityWallet::preview_data_contract_update`.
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
) -> WalletResult<serde_json::Value> {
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

fn parse_required_json(field_name: &str, s: &str) -> WalletResult<serde_json::Value> {
    serde_json::from_str(s).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Invalid {field_name} JSON: {e}"))
    })
}

fn parse_optional_json(
    field_name: &str,
    s: Option<&str>,
) -> WalletResult<Option<serde_json::Value>> {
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
) -> WalletResult<serde_json::Value> {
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
) -> WalletResult<serde_json::Value> {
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

/// Merge a caller-supplied keyed map (`addition`, e.g. document schemas keyed by type name, or
/// tokens keyed by stringified slot) into the same section already present in `base`. Adds or
/// replaces each key; never drops an existing one. Inserts the section if the base didn't carry it.
/// `addition` must be a JSON object.
fn merge_map_section(
    base: &mut serde_json::Map<String, serde_json::Value>,
    section: &str,
    addition: serde_json::Value,
) -> WalletResult<()> {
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

fn parse_config_object(
    config_json: Option<&str>,
) -> WalletResult<serde_json::Map<String, serde_json::Value>> {
    match parse_optional_json("config_json", config_json)? {
        Some(serde_json::Value::Object(map)) => Ok(map),
        Some(other) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "config_json must be a JSON object, got: {other}"
        ))),
        None => Ok(serde_json::Map::new()),
    }
}

// Overwrite any caller tag with the config version DPP reads for these roles and fee shares.
fn tag_config_object(
    mut config_obj: serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> WalletResult<serde_json::Map<String, serde_json::Value>> {
    let config_format_version = DataContractConfig::version_to_read_declaring(
        config_declares_roles(&config_obj),
        config_declares_fee_shares(&config_obj),
        platform_version,
    )
    .map_err(PlatformWalletError::identity_failure("Invalid config_json"))?;
    config_obj.insert(
        "$formatVersion".to_string(),
        serde_json::Value::String(config_format_version.to_string()),
    );
    Ok(config_obj)
}

/// Whether `config`, a contract config as JSON, declares shared roles: its `roles` is
/// present and not null.
fn config_declares_roles(config: &serde_json::Map<String, serde_json::Value>) -> bool {
    config
        .get(config_property::ROLES)
        .is_some_and(|roles| !roles.is_null())
}

/// Whether `config`, a contract config as JSON, declares fee shares: its `feeShares` is
/// present and not null.
fn config_declares_fee_shares(config: &serde_json::Map<String, serde_json::Value>) -> bool {
    config
        .get(config_property::FEE_SHARES)
        .is_some_and(|fee_shares| !fee_shares.is_null())
}

/// Refuses a config whose fee shares break dpp's rules for a declaration, or that declares
/// them where `platform_version` does not select fee shares: what Platform refuses, without a
/// fee, in a contract create or update. A config that declares none passes.
fn check_declared_fee_shares(
    config: &DataContractConfig,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    let Some(fee_shares) = config.fee_shares() else {
        return Ok(());
    };
    let rules = fee_shares
        .validate(platform_version)
        .map_err(|error| PlatformWalletError::Sdk(error.into()))?;
    match rules.errors.into_iter().next() {
        Some(error) => Err(PlatformWalletError::Sdk(ProtocolError::from(error).into())),
        None => Ok(()),
    }
}

/// The first protocol version this build knows after `refused_at` that `admits`, `None`
/// where none does.
fn first_version_after_that(
    refused_at: &PlatformVersion,
    admits: impl Fn(&PlatformVersion) -> bool,
) -> Option<&'static PlatformVersion> {
    PLATFORM_VERSIONS
        .iter()
        .find(|later| later.protocol_version > refused_at.protocol_version && admits(later))
}

// Round-trip through text. Deserializing from a Value can reorder fields
// and lose the tag used by serde to select the contract format.
fn assembled_format(
    format_value: &serde_json::Map<String, serde_json::Value>,
    config_obj: serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> WalletResult<(DataContractInSerializationFormat, String)> {
    let mut format_value = format_value.clone();
    format_value.insert(
        "config".to_string(),
        serde_json::Value::Object(tag_config_object(config_obj, platform_version)?),
    );
    let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(format_value))
        .map_err(PlatformWalletError::identity_failure(
            "Failed to serialize contract format",
        ))?;
    let format: DataContractInSerializationFormat =
        serde_json::from_str(&serialized).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to assemble contract format: {e}\n\nAssembled JSON:\n{serialized}"
            ))
        })?;
    Ok((format, serialized))
}

fn builds_under_full_validation(
    format_value: &serde_json::Map<String, serde_json::Value>,
    config_obj: &serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> bool {
    assembled_format(format_value, config_obj.clone(), platform_version).is_ok_and(|(format, _)| {
        DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
            .is_ok()
    })
}

/// Whether `schemas`, a contract's document schemas as JSON keyed by type name, declare
/// document permissions: a type's `permissions` is present and not null.
fn schemas_declare_permissions(schemas: &serde_json::Map<String, serde_json::Value>) -> bool {
    schemas.values().any(|schema| {
        schema
            .get(DOCUMENT_PERMISSIONS)
            .is_some_and(|permissions| !permissions.is_null())
    })
}

/// What a contract a caller hands the wallet declares that only a later protocol version
/// admits: permissions on its document types, and shared roles and fee shares in its config.
#[derive(Clone, Copy)]
struct DocumentPermissionsDeclared {
    permissions: bool,
    roles: bool,
    fee_shares: bool,
}

impl DocumentPermissionsDeclared {
    /// Whether `platform_version` admits all of it, as dpp judges each part. Fee shares need a
    /// config version that carries them and a platform version that selects them.
    fn admitted_at(self, platform_version: &PlatformVersion) -> bool {
        (!self.permissions || registers_document_permissions(platform_version))
            && (!self.roles || DataContractConfig::version_to_read(true, platform_version).is_ok())
            && (!self.fee_shares
                || (DataContractConfig::version_to_read_declaring(false, true, platform_version)
                    .is_ok()
                    && ContractFeeShares::is_active_at(platform_version)))
    }

    /// What the network is asked to be at before a contract declaring this is built.
    fn feature(self) -> &'static str {
        if self.permissions {
            "a data contract declaring document permissions"
        } else if self.roles {
            "a data contract config declaring roles"
        } else {
            "a data contract config declaring fee shares"
        }
    }
}

#[cfg(test)]
mod tests;
