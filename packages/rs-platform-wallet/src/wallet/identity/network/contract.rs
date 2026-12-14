//! Data contract create / update operations on `IdentityWallet`.
//!
//! These live on `IdentityWallet` (rather than in `rs-sdk-ffi`)
//! because contract creation is a wallet-level operation: it spans
//! an identity (the owner), needs the wallet's signer, and changes
//! local state the persister tracks. Per `swift-sdk/CLAUDE.md`,
//! "anything that spans identities / platform balances / core sync
//! / tokens / DashPay / identity key derivation / identity
//! registration belongs in the `platform-wallet` crate."
//!
//! Mirrors the identity-flow shape:
//!   - Library function takes a `Signer<IdentityPublicKey>` reference
//!     so the FFI's external `KeychainSigner` trampoline can route
//!     signing back to Swift / Keychain without crossing seed bytes.
//!   - Caller passes the contract content as JSON strings (the V1
//!     serialization format struct is `pub(in crate::data_contract)`
//!     in `rs-dpp`, so we round-trip through serde_json to construct
//!     it via the public `DataContractInSerializationFormat::Deserialize`
//!     entry point).
//!   - Broadcast goes through
//!     `dash_sdk::platform::transition::put_contract::PutContract::put_to_platform_and_wait_for_response`
//!     on the platform-wallet runtime (8 MB worker stack) instead of
//!     the rs-sdk-ffi runtime (mobile-tuned default stack). That's
//!     what fixes the `EXC_BAD_ACCESS` in
//!     `grovedb_query::proofs::encoding::Op::decode` we saw under
//!     the rs-sdk-ffi path — classic stack-guard fingerprint, not
//!     memory unsafety.

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{CONTRACT_CREATE_SIGNING_LEVELS, CONTRACT_UPDATE_SIGNING_LEVELS};
use async_trait::async_trait;

use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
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
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::{PlatformVersion, TryFromPlatformVersioned, PLATFORM_VERSIONS};
use dpp::ProtocolError;
use std::collections::BTreeSet;

use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_contract::{
    ensure_private_document_entries_fit, PutContract,
};
use dash_sdk::platform::Fetch;

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::signing_key::{reports_key_unavailable, SigningAttempts};
use super::*;

/// Borrowed-signer adapter — same shape as the local `SignerRef`
/// in `update.rs` / `dpns.rs` / `transfer.rs`. Lets the
/// `Signer<IdentityPublicKey>` trait bound on the SDK's
/// `PutContract` extension be satisfied with a `&S` instead of a
/// `Box<S>` / `Arc<S>` per call.
struct SignerRef<'a, S: ?Sized>(&'a S);

impl<'a, S: ?Sized> std::fmt::Debug for SignerRef<'a, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<'a, K, S> Signer<K> for SignerRef<'a, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized + Send + Sync,
{
    async fn sign(&self, key: &K, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}

/// The key a data contract create or update (`transition`) of `identity` is
/// signed with: an AUTHENTICATION key at one of `security_levels`
/// ([`CONTRACT_CREATE_SIGNING_LEVELS`] or [`CONTRACT_UPDATE_SIGNING_LEVELS`])
/// with no contract bounds that `signer` can sign with, in
/// [`super::signing_key::contract_signing_key`]'s order.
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
    /// [`contract_signing_key`] of `owner_identity_id` as this wallet holds it
    /// now: each attempt of a write reads the identity again, so a key
    /// disabled while the host was signing is not chosen for the next. The
    /// wallet manager lock is released before `signer` is asked.
    async fn contract_signing_key_now(
        &self,
        owner_identity_id: &Identifier,
        signer: &impl Signer<IdentityPublicKey>,
        security_levels: &[SecurityLevel],
        transition: &str,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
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
            transition,
            &self.sdk.stopped_key_types(),
        )
    }

    /// The protocol version to build a new contract at again, after dpp refused to build it
    /// under full validation at `refused_at`, the SDK's version, as not supported.
    ///
    /// An SDK that has not heard from the network yet runs at the version it started with,
    /// which can be one this build of dpp makes no full validation of a document type's
    /// schema at (protocol versions 1 to 14, [`full_validation_is_built_in`]) on a network
    /// that is past it. Only dpp knows whether a contract needs that check (one with no
    /// document type does not), so it is asked first, by building the contract. Where it
    /// refused, the first version it makes the check at is required of the network through
    /// the SDK's protocol gate, which asks with a proved request and raises the SDK's version
    /// from the answer. It refuses with `ProtocolVersionNotActive`: on a network that really
    /// is below that version, and when the request fails, with its failure as the cause, so a
    /// failed request is told apart from a contract that does not validate. Nothing is built
    /// or signed then.
    ///
    /// An update needs none of this: it fetches the contract it updates, with a proof, before
    /// it builds anything.
    async fn version_validating_a_new_contract(
        &self,
        refused_at: &PlatformVersion,
    ) -> Result<&'static PlatformVersion, PlatformWalletError> {
        self.network_version_from_the_first_that(
            refused_at,
            full_validation_is_built_in,
            "a data contract validated before it is signed",
        )
        .await
    }

    /// The protocol version to assemble a new contract at, where `refused_at`, the SDK's
    /// version, admits not all it declares: `declares` (document permissions, and shared roles
    /// in its config, as [`DocumentPermissionsDeclared`] says), each judged by dpp
    /// ([`registers_document_permissions`], `DataContractConfig::version_to_read`). As for full
    /// validation, an SDK that has not heard from the network yet, or last heard of an earlier
    /// version, can run below the version a network past it is at, so the first version
    /// admitting both is required of the network through the SDK's protocol gate, which
    /// refuses with `ProtocolVersionNotActive` on a network below it.
    async fn version_admitting_document_permissions(
        &self,
        refused_at: &PlatformVersion,
        declares: DocumentPermissionsDeclared,
    ) -> Result<&'static PlatformVersion, PlatformWalletError> {
        let feature = if declares.permissions {
            "a data contract declaring document permissions"
        } else {
            "a data contract config declaring roles"
        };
        self.network_version_from_the_first_that(
            refused_at,
            |later| declares.admitted_at(later),
            feature,
        )
        .await
    }

    /// The protocol version to build a new contract at again, where dpp refused to build it at
    /// `refused_at` and `builds_at` is the first later version this build knows that builds it
    /// under full validation: a contract can need a later version for more than document
    /// permissions and roles, such as a reference whose `where` reads `$actorId`. As for those,
    /// an SDK that has not heard from the network yet, or last heard of an earlier version,
    /// can run below the version a network past it is at, so `builds_at` is required of the
    /// network through the SDK's protocol gate, which refuses with `ProtocolVersionNotActive`
    /// on a network below it.
    async fn version_building_a_new_contract(
        &self,
        refused_at: &PlatformVersion,
        builds_at: &PlatformVersion,
    ) -> Result<&'static PlatformVersion, PlatformWalletError> {
        self.network_version_from_the_first_that(
            refused_at,
            |later| later.protocol_version >= builds_at.protocol_version,
            "a data contract built at a later protocol version",
        )
        .await
    }

    /// The SDK's version once the network is required to be at the first protocol version
    /// after `refused_at` that `admits`, asked through the SDK's protocol gate for `feature`.
    /// Where no later version admits it, the SDK's version, at which the build refuses again.
    async fn network_version_from_the_first_that(
        &self,
        refused_at: &PlatformVersion,
        admits: impl Fn(&PlatformVersion) -> bool,
        feature: &'static str,
    ) -> Result<&'static PlatformVersion, PlatformWalletError> {
        let Some(required) = first_version_after_that(refused_at, admits) else {
            return Ok(self.sdk.version());
        };
        self.sdk
            .ensure_protocol_requirement(ProtocolRequirement {
                protocol_version: required.protocol_version,
                method: "broadcast_state_transition",
                feature: Some(feature),
            })
            .await?;
        Ok(self.sdk.version())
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
    ///   protocol-required `$formatVersion`: the version dpp reads it as
    ///   at the running `PlatformVersion`, its default config version or,
    ///   for a config declaring `roles` where that version admits one, the
    ///   config version carrying them — since protocol v12 the network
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
    ) -> Result<DataContract, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // 1. Owner identity + signing key from the wallet manager. A missing
        //    key is refused here, before the contract is built.
        let signer = &SigningAttempts::new(signer);
        let first_key = self
            .contract_signing_key_now(
                owner_identity_id,
                signer,
                &CONTRACT_CREATE_SIGNING_LEVELS,
                "create",
            )
            .await?;

        // Protocol-required config version. Since protocol v12 the
        // network rejects a V0 `DataContractConfig` (it lacks
        // `sized_integer_types`): the data-contract-create basic-
        // structure validator enforces
        // `config().version() >= contract_versions.config.min_version`,
        // and that minimum is 1 for v12+. We therefore tag every
        // config we build with the version dpp reads it as at the
        // protocol version it is built at (`tag_config_object`) rather
        // than a hardcoded "0".
        //
        // The contract is built at the SDK's version under full validation, or, where that
        // version admits not all the document permissions and shared roles it declares, at
        // the first version admitting them, which the network is then required to be at
        // ([`Self::version_admitting_document_permissions`]). Where dpp refuses the build as
        // not supported at a version it does not validate a document type's schema at, the
        // network's version is required first and the contract is assembled and built again
        // at it ([`Self::version_validating_a_new_contract`]), or, where only a later version
        // than the first validating it builds it, that later version is required instead
        // ([`Self::version_building_a_new_contract`]). Where dpp refuses the build for
        // any other reason, and a later version this build knows builds the contract, that
        // version is required of the network and the contract is built again at the network's
        // version ([`Self::version_building_a_new_contract`]); where no later version builds
        // it, the refusal stands. The network is asked once.
        let mut platform_version = self.sdk.version();
        let mut asked_the_network = false;
        let data_contract = loop {
            // 2. Build the V1 serialization format with a placeholder id.
            //    The SDK's `DataContractCreateTransition::new_from_data_contract`
            //    fetches the identity nonce itself and overwrites the
            //    contract id with the canonical
            //    `generate_data_contract_id_v0(owner, fetched_nonce)` —
            //    so any id we set here is dropped on the floor. Earlier
            //    revisions also pre-fetched the nonce via
            //    `sdk.get_identity_nonce(.., bump = true, ..)` for an
            //    in-place id computation, which double-bumped the network
            //    nonce (the SDK's own put-path bumps it a second time)
            //    and wasted one slot per call. Dropping the local fetch
            //    keeps the broadcast on a single nonce increment.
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
            // We always insert a `config` block (even when `config_json` is
            // None) so the version tag is explicit rather than relying on
            // the serialization format's `#[serde(default)]`; this keeps the
            // emitted config aligned with the running protocol version. See
            // `parse_config_object` and `tag_config_object` for the full
            // assembly contract.
            let config_obj = parse_config_object(config_json)?;

            // Document permissions, and shared roles in the config, need a protocol version
            // admitting them, which the SDK's own version may be below on a network past it.
            // The contract is then built, under full validation, at the first version admitting
            // what it declares, so that a contract that does not build is refused as it would
            // be there, before anything is asked; only one that builds has that version required
            // of the network, once, as for full validation below, and is kept where the network
            // is at that version, or built again at the network's
            let declares = DocumentPermissionsDeclared {
                permissions: declares_permissions,
                roles: config_declares_roles(&config_obj),
            };
            let built_at = if !asked_the_network && !declares.admitted_at(platform_version) {
                first_version_after_that(platform_version, |later| declares.admitted_at(later))
                    .unwrap_or(platform_version)
            } else {
                platform_version
            };

            let (format, serialized) =
                assembled_format(&format_value, config_obj.clone(), built_at)?;

            let mut errors = vec![];
            match DataContract::try_from_platform_versioned(format, true, &mut errors, built_at) {
                Ok(data_contract)
                    if built_at.protocol_version == platform_version.protocol_version =>
                {
                    break data_contract
                }
                Ok(data_contract) => {
                    asked_the_network = true;
                    platform_version = self
                        .version_admitting_document_permissions(platform_version, declares)
                        .await?;
                    if platform_version.protocol_version == built_at.protocol_version {
                        break data_contract;
                    }
                }
                Err(ProtocolError::NotSupported(_))
                    if !asked_the_network && !full_validation_is_built_in(built_at) =>
                {
                    asked_the_network = true;
                    // A contract that only a version past the first one validating it builds
                    // has that version required, as an SDK validating at its own version
                    // would: on a network below it the refusal is the same whatever version
                    // below it the SDK started at. For a contract no later version builds, only the
                    // first version validating it is required, and the build there gives the
                    // contract's own error.
                    let validates_at =
                        first_version_after_that(built_at, full_validation_is_built_in);
                    let builds_at = first_version_after_that(built_at, |later| {
                        builds_under_full_validation(&format_value, &config_obj, later)
                    });
                    platform_version = match (validates_at, builds_at) {
                        (Some(validates_at), Some(builds_at))
                            if builds_at.protocol_version > validates_at.protocol_version =>
                        {
                            self.version_building_a_new_contract(built_at, builds_at)
                                .await?
                        }
                        _ => self.version_validating_a_new_contract(built_at).await?,
                    };
                }
                Err(e) => {
                    if !asked_the_network {
                        if let Some(builds_at) = first_version_after_that(built_at, |later| {
                            builds_under_full_validation(&format_value, &config_obj, later)
                        }) {
                            asked_the_network = true;
                            platform_version = self
                                .version_building_a_new_contract(built_at, builds_at)
                                .await?;
                            continue;
                        }
                    }
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to build contract: {e}\n\nAssembled JSON:\n{serialized}"
                    )));
                }
            }
        };

        // 3. Broadcast via `PutContract`. This runs on the
        //    platform-wallet 8 MB-stack worker, so the proof-
        //    verification recursion in GroveDB doesn't blow the
        //    stack like it does on the rs-sdk-ffi runtime. The
        //    SDK fetches+bumps the identity nonce internally and
        //    overwrites the contract id with the canonical
        //    `(owner, nonce)` derivation; the placeholder id we
        //    set above is intentionally discarded.
        //    A key the signer reports unavailable when asked to sign is
        //    passed over and the next eligible key signs: nothing was sent
        //    with the first.
        let data_contract = &data_contract;
        let confirmed = signer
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
            .await?;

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
        // 1. Owner identity + signing key from the wallet manager. Contract
        //    update requires the same key as create. A missing key is refused
        //    here, before the contract is fetched.
        let signer = &SigningAttempts::new(signer);
        let first_key = self
            .contract_signing_key_now(
                owner_identity_id,
                signer,
                &CONTRACT_UPDATE_SIGNING_LEVELS,
                "update",
            )
            .await?;

        // 2 + 3. Fetch the live contract and build the contract the
        //    update puts in its place. `preview_data_contract_update`
        //    builds it the same way, so what a preview reports is what
        //    this broadcasts.
        //    A contract that changed since the caller's review is refused
        //    there, before the draft is built and before any nonce is read.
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

        // 4. Build + broadcast the update transition. There's no
        //    `UpdateContract` SDK extension mirroring `PutContract`,
        //    so assemble the `DataContractUpdateTransition` directly:
        //    fetch+bump the identity-contract nonce, sign via the
        //    external signer, broadcast on the platform-wallet 8 MB
        //    worker stack, and wait for the contract. The SDK's combined
        //    broadcast and wait marks a wait that fails after the
        //    transition may have been accepted as unconfirmed, and waits
        //    for the affected state, as an update proof requires.
        let new_identity_contract_nonce = self
            .sdk
            .get_identity_contract_nonce(*owner_identity_id, *contract_id, true, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        // A key the signer reports unavailable when asked to sign is passed
        // over and the next eligible key signs the same update, under the
        // same nonce: nothing is sent until the transition is signed.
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
                        // The signer's key-unavailable report stays typed, so the
                        // FFI boundary restores code 31; any other failure to build
                        // the transition is stringified.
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

        // The proof-verified contract replaces the SDK's resolver entry, so
        // a document of a type this update added can be built and verified
        // on this SDK without another fetch.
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
    ///
    /// The preview says what the update changes, not whether Platform accepts
    /// it: the contract update rules are checked by the network when the
    /// update is broadcast. It reads the contract once, so a contract that
    /// changes between the preview and the update is updated as it is then.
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
        let platform_version = self.sdk.version();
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

    /// Fetch the contract `contract_id` as Platform holds it and build the
    /// contract an update with these sections puts in its place: the shared
    /// first half of `update_data_contract_with_signer` and
    /// `preview_data_contract_update`. Reads Platform, writes nothing and
    /// consumes no nonce.
    ///
    /// With `expected_current_version`, a contract Platform now holds at
    /// another version is refused right after the ownership check, before
    /// the sections are merged, so a build error cannot hide the mismatch.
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
        // 2. Fetch the live contract. We seed the update payload from
        //    it (so omitted sections are preserved) and read its
        //    current version to bump.
        // A failed fetch (a timeout, a proof that does not verify) keeps the
        // SDK's typed error; only a contract that is not there is reported
        // as invalid input.
        let existing = DataContract::fetch(&self.sdk, *contract_id)
            .await
            .map_err(PlatformWalletError::Sdk)?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Data contract {contract_id} not found on Platform; cannot update"
                ))
            })?;

        // Reject an owner/contract mismatch *before* touching nonce
        // state. If `contract_id` belongs to a different owner, the
        // network would reject the transition anyway — but only after
        // we'd fetched+bumped the identity-contract nonce for the
        // supplied pair, turning a bad request into stateful nonce
        // consumption. Fail it as a local validation error instead.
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

        // 3. Build the updated serialization-format payload by merging
        //    the caller's sections onto the fetched contract. `existing`
        //    is already a valid V1 on-chain contract, so serializing it
        //    to the canonical `DataContractInSerializationFormat` JSON
        //    gives us a base that carries every live field (config keeps
        //    its on-chain version, document/token/group sets are
        //    complete). We then overlay only what the caller supplied.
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

        // Round-trip through a string instead of `from_value` — see
        // `create_data_contract_with_signer` for why the tagged-enum
        // dispatch needs `to_string` + `from_str`.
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

        // A private document type the update adds, or whose properties it changes, takes entries
        // that must hold its largest payload, as `PutContract` checks on create; `existing` is the
        // contract as Platform holds it, so an unchanged type is not checked again.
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

    /// Compare two contracts in their serialization-format JSON
    /// (`contract_format_json`). Both sides are read in that one form, so a
    /// section the update did not touch compares equal however the caller
    /// wrote its JSON.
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

/// The members of two JSON objects whose values differ, sorted. A side that
/// is absent or not an object counts as empty.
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

/// The identities `contract`'s configuration names as moderators: the
/// appointed set, or the interim set of an elected declaration. Empty when
/// the contract has no moderation, or only its owner moderates.
fn named_moderators(contract: &DataContract) -> BTreeSet<Identifier> {
    contract
        .config()
        .moderation()
        .and_then(|moderation| moderation.moderators.identity_ids())
        .cloned()
        .unwrap_or_default()
}

/// The identities `updated` names that `existing` does not, and the reverse,
/// each base58 and sorted.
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

/// A document type definition with its `indices` listed by name, so a
/// reordering of unchanged indexes does not count as a change. Platform
/// reads indexes by name; a changed index, or a changed property order
/// within one, still differs.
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

/// The keys of the keyed section `section` that `updated` adds to, or
/// defines differently from, `existing`. A section that is absent or not an
/// object counts as empty. Keys are sorted, numeric positions by value.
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
    // A document type is compared as text, member order included:
    // `serde_json::Value` equality ignores the order of an object's members,
    // but Platform stores and checks it (protocol version 15 refuses a
    // reorder), so a reordered schema must show as a change.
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

/// `contract` in its serialization-format JSON, the form the update merges
/// the caller's sections onto.
/// `which` names the contract in errors (`existing` or `updated`).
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

/// Parse a required JSON `&str`. `field_name` only feeds the error
/// message — it has no semantic effect.
fn parse_required_json(
    field_name: &str,
    s: &str,
) -> Result<serde_json::Value, PlatformWalletError> {
    serde_json::from_str(s).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("Invalid {field_name} JSON: {e}"))
    })
}

/// Parse an optional JSON `&str`. `None` / empty input yields
/// `Ok(None)` so the caller can omit the field entirely from the
/// assembled format Value (and let the V1 struct's serde defaults
/// take over).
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
///
/// `base` must be a JSON object (the serialized
/// `DataContractInSerializationFormat`), already carrying the live
/// `documentSchemas` / `tokens` / `groups` / `keywords` / `description`
/// / `config`. The merge is deliberately *additive* so an update that
/// only touches one section never resets the others to serde defaults:
///
/// - `version` is set to `new_version` (the bumped value).
/// - `documents` / `tokens` / `groups`: each supplied map is merged
///   key-by-key into the existing map — an entry is added or replaced,
///   but existing keys the caller didn't mention are kept. (DPP rejects
///   document-type / token / group *removals* on update, so dropping
///   the untouched ones would fail the transition.)
/// - `keywords` / `description` / `config`: overridden wholesale, but
///   only when the caller actually supplied them. A supplied `config`
///   that lacks the `$formatVersion` tag inherits the base contract's
///   on-chain config version so the tagged-enum dispatch still resolves.
///
/// The id + owner stay as whatever `base` carries (the fetched
/// contract's), so the caller cannot retarget the update.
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
        // `DataContractConfig` is a `#[serde(tag = "$formatVersion")]`
        // enum and the Swift form-builder sends a bare flags dict. When
        // the caller omits the tag, inherit the base contract's
        // on-chain config version so the tagged-enum dispatch resolves
        // to the variant the network already accepts.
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

/// Re-key a caller-supplied tokens or groups map by its contract
/// positions written in canonical decimal form, the form the fetched
/// contract's section carries.
///
/// The contract parser reads a key as a `u16` position, so `"0"` and
/// `"00"` would name the same token or group, and one of the two
/// definitions would be dropped without a word. A key that is not a
/// position, or two keys naming one position, is refused instead. A
/// value that is not an object is left for `merge_map_section` to
/// judge.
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
        // An empty / absent section is a no-op overlay (preserve base).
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

/// Assemble the `config` block for a data-contract serialization-format
/// payload, tagged with the protocol-required `$formatVersion`.
///
/// `DataContractConfig` is itself a `#[serde(tag = "$formatVersion")]`
/// enum; the Swift form-builder shape sends a bare flags dict (e.g.
/// `{"canBeDeleted": true}`) or omits config entirely. We tag the dict
/// with a config version so the tagged-enum dispatch picks a variant the
/// network will accept — since protocol v12 the network rejects a V0
/// config, so the tag follows the running `PlatformVersion` (1 on v12)
/// rather than a hardcoded "0". `DataContractConfigV1` is
/// `#[serde(rename_all = "camelCase", default)]`, so a flags-only (or
/// empty) dict deserializes into a valid V1 — every field, including
/// `sized_integer_types: true`, has a serde default.
///
/// The `$formatVersion` insert is an **unconditional overwrite**: any
/// caller-supplied wire-level `$formatVersion` inside `config_json` is
/// replaced. This is deliberate — the helper's contract is to always
/// emit a network-acceptable version tag, no caller in this codebase
/// sets the wire-level tag (the whole point of the helper is to abstract
/// it), and honoring a caller-supplied "0" on v12+ would only earn a
/// network rejection.
///
/// The tag is the version dpp reads a config without a format version as
/// at `platform_version` (`DataContractConfig::version_to_read`): the
/// version's default, or the config version carrying shared roles for a
/// config declaring `roles` where the version admits one. Where it does
/// not, the config is refused here. The config itself is checked when the
/// assembled contract format is parsed.
///
/// Inputs:
///   - `None` / empty `config_json` -> empty map, then the version tag.
///   - `Some(object)` -> that object's fields preserved, then the tag.
///   - `Some(non-object)` (array / string / number) ->
///     `PlatformWalletError::InvalidIdentityData`.
#[cfg(test)]
fn build_config_object(
    config_json: Option<&str>,
    platform_version: &PlatformVersion,
) -> Result<serde_json::Map<String, serde_json::Value>, PlatformWalletError> {
    tag_config_object(parse_config_object(config_json)?, platform_version)
}

/// The caller's `config_json` as a JSON object, its fields in the caller's order: the first
/// half of the assembly `build_config_object` describes, which reads no protocol version.
/// [`tag_config_object`] writes the `$formatVersion` over any the caller gave, in its place.
fn parse_config_object(
    config_json: Option<&str>,
) -> Result<serde_json::Map<String, serde_json::Value>, PlatformWalletError> {
    match parse_optional_json("config_json", config_json)? {
        Some(serde_json::Value::Object(map)) => Ok(map),
        Some(other) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "config_json must be a JSON object, got: {other}"
        ))),
        None => Ok(serde_json::Map::new()),
    }
}

/// `config_obj`, parsed by [`parse_config_object`], tagged with the version dpp reads it as
/// at `platform_version`: the second half of the assembly `build_config_object` describes.
fn tag_config_object(
    mut config_obj: serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> Result<serde_json::Map<String, serde_json::Value>, PlatformWalletError> {
    let config_format_version =
        DataContractConfig::version_to_read(config_declares_roles(&config_obj), platform_version)
            .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("Invalid config_json: {e}"))
        })?;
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

/// The contract format the wallet assembles at `platform_version`: `format_value`, the
/// caller's sections, with `config_obj` tagged at that version ([`tag_config_object`]), and
/// the JSON it was read from, which the errors of a build quote.
///
/// Round-trip through a string instead of `from_value`: serde's `#[serde(tag = "...")]` enum
/// dispatch can drop or reorder fields through the `from_value` path and produce a
/// misleading "missing field `$formatVersion`" error even when the field is present in the
/// assembled map. Going via `to_string` and `from_str` avoids that.
fn assembled_format(
    format_value: &serde_json::Map<String, serde_json::Value>,
    config_obj: serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> Result<(DataContractInSerializationFormat, String), PlatformWalletError> {
    let mut format_value = format_value.clone();
    format_value.insert(
        "config".to_string(),
        serde_json::Value::Object(tag_config_object(config_obj, platform_version)?),
    );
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
    Ok((format, serialized))
}

/// Whether the contract the wallet assembles from `format_value` and `config_obj`
/// ([`assembled_format`]) builds under full validation at `platform_version`.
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

/// What of document permissions a contract a caller hands the wallet declares: permissions on
/// its document types, and shared roles in its config.
#[derive(Clone, Copy)]
struct DocumentPermissionsDeclared {
    permissions: bool,
    roles: bool,
}

impl DocumentPermissionsDeclared {
    /// Whether `platform_version` admits all of it, as dpp judges each part.
    fn admitted_at(self, platform_version: &PlatformVersion) -> bool {
        (!self.permissions || registers_document_permissions(platform_version))
            && (!self.roles || DataContractConfig::version_to_read(true, platform_version).is_ok())
    }
}

#[cfg(test)]
mod tests;
