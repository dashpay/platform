#[cfg(feature = "validation")]
use crate::block::BlockInfoWasm;
#[cfg(feature = "validation")]
use crate::consensus_error::ConsensusErrorWasm;
use crate::data_contract::DocumentWasm;
use crate::data_contract::document_type_access::{DocumentTypeAccessJs, access_to_js};
use crate::data_contract::document_type_distinct_from::{
    DocumentPropertyDistinctFromArrayJs, DocumentPropertyDistinctFromMapJs,
    distinct_from_for_document_type,
};
use crate::data_contract::document_type_encryption::{
    DocumentPropertyEncryptionArrayJs, DocumentPropertyEncryptionMapJs,
    encryptions_for_document_type,
};
use crate::data_contract::document_type_immutability::{
    DocumentTypeImmutablePropertiesJs, DocumentTypeImmutablePropertiesMapJs,
    immutable_properties_for_document_type,
};
use crate::data_contract::document_type_permissions::{
    DocumentPermissionsJs, DocumentPermissionsMapJs, permissions_for_document_type,
};
use crate::data_contract::document_type_property_constraints::{
    DocumentPropertyConstraintArrayJs, DocumentPropertyConstraintMapJs,
    DocumentPropertyConstraintViolationJs, check_property_constraints,
    property_constraints_for_document_type,
};
use crate::data_contract::document_type_reference::{
    DocumentPropertyReferenceArrayJs, DocumentPropertyReferenceMapJs, references_for_document_type,
};
use crate::data_contract::document_type_typed_arrays::{
    DocumentTypedArrayPropertyArrayJs, DocumentTypedArrayPropertyMapJs,
    typed_arrays_for_document_type,
};
use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_try_from_js_value;
use crate::impl_try_from_options;
use crate::impl_wasm_type_info;
use crate::serialization;
use crate::tokens::configuration::TokenConfigurationWasm;
use crate::tokens::configuration::group::GroupWasm;
use crate::utils::{
    IntoWasm, JsValueExt, try_from_options, try_from_options_optional,
    try_from_options_optional_with, try_from_options_with, try_to_object, try_to_u16, try_to_u32,
};
use crate::version::{PlatformVersionLikeJs, PlatformVersionWasm};
#[cfg(feature = "validation")]
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::document_type::access::DocumentTypeAccess;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::property_constraints::StoredVersion;
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::group::Group;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
#[cfg(feature = "validation")]
use dpp::data_contract::validate_update::DataContractUpdateValidationMethodsV0;
use dpp::data_contract::{
    DataContract, GroupContractPosition, TokenConfiguration, TokenContractPosition,
};
use dpp::document::DocumentV0Getters;
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::string_encoding::Encoding::{Base64, Hex};
use dpp::platform_value::string_encoding::{decode, encode};
use dpp::platform_value::{Value, ValueMap};
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};
use js_sys::{Object, Reflect, Symbol};
use serde::Deserialize;
use std::collections::BTreeMap;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataContractOptions {
    identity_nonce: IdentityNonce,
    #[serde(default = "default_full_validation")]
    full_validation: bool,
}

fn default_full_validation() -> bool {
    true
}

#[wasm_bindgen(typescript_custom_section)]
const TS_TYPES: &str = r#"
export interface DataContractOptions {
    ownerId: IdentifierLike;
    identityNonce: bigint;
    schemas: object;
    definitions?: object;
    tokens?: Record<number, TokenConfiguration>;
    fullValidation?: boolean;
    platformVersion?: PlatformVersionLike;
}

/**
 * DataContract serialized as a plain object.
 */
export interface DataContractObject {
    $formatVersion: string;
    id: Identifier;
    ownerId: Identifier;
    version: number;
    documentSchemas: Record<string, object>;
    config?: DataContractConfig;
    groups?: Record<number, Group>;
    tokens?: Record<number, TokenConfiguration>;
    [key: string]: unknown;
}

/**
 * DataContract serialized as JSON (with string identifiers).
 */
export interface DataContractJSON {
    $formatVersion: string;
    id: string;
    ownerId: string;
    version: number;
    documentSchemas: Record<string, object>;
    config?: DataContractConfig;
    groups?: Record<number, object>;
    tokens?: Record<number, object>;
    [key: string]: unknown;
}

/**
 * The contract a DataContractCreateTransition or DataContractUpdateTransition carries, as a
 * plain object, told apart by its `$formatVersion`. Through protocol version 15 a transition
 * carries format version 0 or 1: the document types as `documentSchemas` and the shared
 * definitions as `schemaDefs`, JSON schemas. From protocol version 16 it carries format version
 * 3: the same declarations as typed definitions, `documentDefinitions` and `definitions`, each
 * written as the schema it declares. A standalone contract and a query's answer are always a
 * `DataContractObject`.
 */
export type CarriedDataContractObject =
    | CarriedSchemasDataContractObject
    | CarriedDefinitionsDataContractObject;

/**
 * The fields every carried contract object has, as `toObject()` writes them: plain data, not
 * the live classes. Identifiers are bytes, the 64-bit time fields `bigint` and the epochs
 * numbers, a field the contract leaves out `undefined`, and the config, each group and each
 * token a plain object (a group's members keyed by base58 identifier). Format version 0
 * (before protocol version 9) carries no time fields, groups, tokens, keywords or description.
 */
export interface CarriedDataContractObjectFields {
    id: Uint8Array;
    ownerId: Uint8Array;
    version: number;
    config: { $formatVersion: string; [key: string]: unknown };
    createdAt?: bigint;
    updatedAt?: bigint;
    createdAtBlockHeight?: bigint;
    updatedAtBlockHeight?: bigint;
    createdAtEpoch?: number;
    updatedAtEpoch?: number;
    groups?: Record<string, {
        $formatVersion: string;
        members: Record<string, number>;
        requiredPower: number;
    }>;
    tokens?: Record<string, { $formatVersion: string; [key: string]: unknown }>;
    keywords?: string[];
    description?: string;
}

/** A carried contract in format version 0 or 1, its document types as schemas. */
export interface CarriedSchemasDataContractObject extends CarriedDataContractObjectFields {
    $formatVersion: "0" | "1";
    documentSchemas: Record<string, object>;
    schemaDefs?: Record<string, object>;
}

/** A carried contract in format version 3 (protocol version 16), its document types as typed definitions. */
export interface CarriedDefinitionsDataContractObject extends CarriedDataContractObjectFields {
    $formatVersion: "3";
    documentDefinitions: Record<string, object>;
    definitions?: Record<string, object>;
}

/**
 * What the `fromObject()` of a contract create or update transition reads as its carried
 * contract: a `CarriedDataContractObject`, with what the reader defaults or takes as absent
 * left out or `null`: the config (a default config is taken) and the shared definitions
 * (`schemaDefs` or `definitions`).
 */
export type CarriedDataContractObjectInput =
    | (Omit<CarriedSchemasDataContractObject, "config" | "schemaDefs"> & {
        config?: CarriedDataContractObjectFields["config"];
        schemaDefs?: Record<string, object> | null;
    })
    | (Omit<CarriedDefinitionsDataContractObject, "config" | "definitions"> & {
        config?: CarriedDataContractObjectFields["config"];
        definitions?: Record<string, object> | null;
    });

/** CarriedDataContractObject serialized as JSON (with string identifiers). */
export type CarriedDataContractJSON =
    | CarriedSchemasDataContractJSON
    | CarriedDefinitionsDataContractJSON;

/** A carried contract in format version 0 or 1, as JSON. */
export interface CarriedSchemasDataContractJSON extends DataContractJSON {
    $formatVersion: "0" | "1";
    schemaDefs?: Record<string, object> | null;
}

/** A carried contract in format version 3 (protocol version 16), as JSON. */
export interface CarriedDefinitionsDataContractJSON {
    $formatVersion: "3";
    id: string;
    ownerId: string;
    version: number;
    documentDefinitions: Record<string, object>;
    definitions?: Record<string, object> | null;
    config?: DataContractConfig;
    groups?: Record<number, object>;
    tokens?: Record<number, object>;
    [key: string]: unknown;
}

/**
 * DataContract configuration.
 */
export interface DataContractConfig {
    /**
     * The config's generation, as `DataContract.config` gives it. A contract is given
     * `"0"` by protocol versions 1 to 8, `"1"` from protocol version 9 and `"2"` from 14 by
     * default, but an earlier generation is kept where it is still registered, so read the
     * value and do not infer it from when the contract was registered. A network from
     * protocol version 12 does not take a `"0"` in an update: call `rebuildAt` first.
     * Not needed in a config given to the constructor or to `setConfig`, which passes it
     * over: the generation follows what the config declares.
     */
    $formatVersion?: string;
    canBeDeleted: boolean;
    readonly: boolean;
    keepsHistory: boolean;
    documentsKeepHistoryContractDefault: boolean;
    documentsMutableContractDefault: boolean;
    documentsCanBeDeletedContractDefault: boolean;
    requiresIdentityEncryptionBoundedKey?: number;
    requiresIdentityDecryptionBoundedKey?: number;
    /**
     * Whether each integer property takes the size its bounds allow rather than 64 bits
     * (config version 1 and later, protocol version 9). Absent from a version 0 config.
     * Left out of a config given to `setConfig`, the contract keeps its own.
     */
    sizedIntegerTypes?: boolean;
    /**
     * Contract moderation (protocol version 14): the banlist, suspension list and/or warning
     * list the contract keeps and who may edit them. Absent for an unmoderated contract.
     */
    moderation?: ContractModerationConfig;
    /**
     * The contract's shared roles (config version 3, protocol version 16), by name, which the
     * `permissions` of its document types name as `@<name>`. Absent when the contract declares
     * none. A contract update may not add, remove or change a role, and compares them as
     * declared, number forms and key order included, which a role read here does not always
     * keep (a whole number written as a float reads as an integer, and an object lists
     * integer-like keys first). So leave `roles` out of a config given to `setConfig` for an
     * update: the contract keeps its own.
     */
    roles?: Record<string, ContractRole>;
    /**
     * The contract's fee shares (config version 3): who the owner's part of its action fees
     * belongs to. Absent when the contract declares none. From protocol version 16: before
     * it a create or update carrying them is refused as not active.
     */
    feeShares?: ContractFeeShares;
}

/**
 * The fields of a contract's config to change, as `DataContract.setConfig` takes them.
 * A field left out, or `undefined`, keeps the contract's value. `null` is taken by the
 * fields that may be absent: it removes `moderation`, the `roles`, the `feeShares` or a
 * bounded key requirement, and for `sizedIntegerTypes` it keeps the contract's value, as
 * leaving it out does. A flag that is always present does not take `null`.
 */
export type DataContractConfigPatch = {
    [Field in Exclude<
        keyof DataContractConfig,
        | "requiresIdentityEncryptionBoundedKey"
        | "requiresIdentityDecryptionBoundedKey"
        | "sizedIntegerTypes"
        | "moderation"
        | "roles"
        | "feeShares"
    >]?: DataContractConfig[Field] | undefined;
} & {
    requiresIdentityEncryptionBoundedKey?: number | null | undefined;
    requiresIdentityDecryptionBoundedKey?: number | null | undefined;
    sizedIntegerTypes?: boolean | null | undefined;
    moderation?: ContractModerationConfig | null | undefined;
    roles?: Record<string, ContractRole> | null | undefined;
    feeShares?: ContractFeeShares | null | undefined;
};

/**
 * A contract's fee shares: a fixed number of shares of the owner's part of its action fees,
 * all handed out when they are declared. Declared when the contract is created or added once
 * by an update, and never changed or removed afterwards.
 *
 * `DataContract.config` gives identifiers as bytes and times as `bigint`. `toJSON()` gives
 * identifiers as base58 and times as numbers, or as decimal strings past
 * `Number.MAX_SAFE_INTEGER`. `setConfig` takes either form. A key a declaration does not know
 * is refused.
 */
export interface ContractFeeShares {
    $formatVersion: "0";
    /** The number of shares, 1 to 1,000,000: what the allocations add up to. */
    total: number;
    /** The time before which no share of the contract moves. */
    lockedUntil?: FeeShareTime;
    /** Who gets the shares: 1 to 64 allocations, each to a different identity. */
    allocations: ContractFeeShareAllocation[];
}

/** The shares an identity gets when a contract's fee shares are declared. */
export interface ContractFeeShareAllocation {
    /** Base58, or the 32 bytes. */
    identity: string | Uint8Array;
    /** How many shares it gets, at least one. */
    shares: number;
    /** The rule that frees the shares over time. Left out, they are free from the start. */
    release?: FeeShareReleaseRule;
}

/**
 * A gradual release, with `start <= firstRelease <= end`: no share is free before
 * `firstRelease`, from then on the part of the time from `start` to `end` that has passed is,
 * and at `end` every share is.
 */
export type FeeShareReleaseRule = {
    type: "gradual";
    start: FeeShareTime;
    firstRelease: FeeShareTime;
    end: FeeShareTime;
};

/**
 * A block time in milliseconds: a `bigint` in `DataContract.config`, and in JSON a number, or
 * a decimal string past `Number.MAX_SAFE_INTEGER`. The network refuses one before 9 September
 * 2001 or after 20 November 2286, which a time in seconds or microseconds would be.
 */
export type FeeShareTime = number | bigint | string;

/**
 * One leaf of a shared role: the acting identity holds the role when a document of
 * `documentType` is found for it, in this contract or in the one `contractId` names. It is
 * the grammar of an `ownerRefersTo` declaration without `type`, which is inferred from the
 * document type, read with `$actorId`, the identity signing the transition, where that
 * names the writer:
 *
 * - `findBy`, a unique index of `documentType`: each key a property of it (or its
 *   `$ownerId` or `$creatorId`), each value `'$actorId'` or a property of the document
 *   acted on, read from the stored document on every action but a create;
 * - `findBy: { $id: <property> }`, the document whose id an identifier property of the
 *   document acted on holds, with a `where` entry valued `'$actorId'`;
 * - `inList`, a typed array of identifiers the actor must be an element of.
 *
 * `where` holds what the document found must meet, as a `refersTo` `where` does, with
 * `'$actorId'` in place of `'$ownerId'` for the writer.
 */
export type ContractRoleLeaf = {
    /** Base58, or the 32 bytes as numbers, as the role declares it. */
    contractId?: string | number[];
    documentType: string;
    findBy?: Record<string, string>;
    where?: DocumentReferenceWhere;
    inList?: string;
};

/**
 * A shared role's declaration: a leaf, or every (`allOf`) or any (`anyOf`) of several.
 */
export type ContractRoleDeclaration =
    | ContractRoleLeaf
    | { anyOf: ContractRoleDeclaration[] }
    | { allOf: ContractRoleDeclaration[] };

/**
 * A shared role of a contract, as `config.roles` holds it: its declaration, with the role's
 * own `$formatVersion`.
 */
export type ContractRole = { $formatVersion: "0" } & ContractRoleDeclaration;

/**
 * Who may ban, suspend and warn identities on a moderated contract: the owner alone, the owner
 * and a fixed set of identities (at most 16, each of which must exist; the owner always may
 * and need not be named, naming it counts toward the 16), or an elected team.
 *
 * An elected declaration is fixed when the contract is created and never changes. Until a
 * team is seated (no election exists yet) the contract is moderated by its `interim`
 * moderators, or by nobody: with the moderated document types not yet usable (every
 * document transition of one is refused) or used unmoderated meanwhile. Windows and the
 * cool-down are in seconds: the windows at most four weeks, at least one day on mainnet and
 * 0 on any other network (one week when left out), the cool-down of a contestable seat two
 * weeks to three years.
 */
export type ContractModerators =
  | { $type: "contractOwner" }
  | { $type: "appointedModerators"; identities: string[] }
  | ({
      $type: "elected";
      joinWindow?: number;
      voteWindow?: number;
      /**
       * Seconds after the contract's creation before the first charter may be filed
       * against it, unbounded; the election may be called at once when left out. A
       * reference requiring `moderation: 'electionOpen'` reads it.
       */
      electionDelay?: number;
      /**
       * How many members a seated team's leader may add after the election, each one an
       * identity that asked to join the team's proposal; 0 when left out, at most 15.
       */
      maxAddedModerators?: number;
      /**
       * The moderated document types of the contract, each with the non-empty abilities a
       * charter may claim on it: `ban`, `suspend` and `warn` need the list the contract
       * keeps, `deleteDocuments` the type setting `moderatorAbilities.delete`,
       * `changeDocumentFields` the type listing `moderatorAbilities.changeFields`. The lists stay
       * contract-wide. A charter does not price actions: a type's `actionFees.moderators`
       * amount is the most a team may charge.
       */
      moderatedDocumentTypes: Record<string, ModerationAbility[]>;
      interim: InterimModerators;
      /** Whether the owner is protected from the team; false when left out. */
      ownerProtected?: boolean;
    } & ElectedModerationSeat);

/**
 * Whether the seat of an elected contract can be contested again once a team is seated,
 * required with no default. A contestable seat declares its `challengeCoolDown`: how long a
 * seated team is safe from a challenge after a seat change. A seat that can not be contested
 * declares none, and its first team keeps it for good. Challenges come after protocol version
 * 14: until then a seat is never contested again, whatever this says.
 */
export type ElectedModerationSeat =
  | { seatContestable: true; challengeCoolDown: number }
  | { seatContestable: false; challengeCoolDown?: never };

/** What a charter may claim on an elected contract. */
export type ModerationAbility = "deleteDocuments" | "ban" | "suspend" | "warn" | "changeDocumentFields";

/** Who moderates an elected contract until its first team is seated. */
export type InterimModerators =
  | { $type: "contractOwner" }
  | { $type: "appointedModerators"; identities: string[] }
  | { $type: "notYetUsable" }
  | { $type: "noModeration" };

/**
 * The moderation a data contract declares. At least one list must be kept, unless a document
 * type gives its moderators an ability (`moderatorAbilities`): moderators that only delete
 * documents or change the fields kept for them need no list. A list that is kept can never be
 * turned off by a contract update.
 */
export interface ContractModerationConfig {
    banlist: boolean;
    suspensions: boolean;
    /** The contract keeps a warning list: warnings bar nothing and accumulate until cleared. */
    warnings: boolean;
    moderators: ContractModerators;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DataContractOptions")]
    pub type DataContractOptionsJs;

    #[wasm_bindgen(typescript_type = "DataContractObject")]
    pub type DataContractObjectJs;

    #[wasm_bindgen(typescript_type = "DataContractJSON")]
    pub type DataContractJSONJs;

    #[wasm_bindgen(typescript_type = "DataContractConfig")]
    pub type DataContractConfigJs;

    #[wasm_bindgen(typescript_type = "Record<string, object>")]
    pub type DataContractSchemasJs;

    #[wasm_bindgen(typescript_type = "Record<number, Group>")]
    pub type DataContractGroupsJs;
}

#[wasm_bindgen(js_name = "DataContract")]
#[derive(Clone)]
pub struct DataContractWasm(DataContract);

impl From<DataContract> for DataContractWasm {
    fn from(v: DataContract) -> Self {
        DataContractWasm(v)
    }
}

impl From<DataContractWasm> for DataContract {
    fn from(v: DataContractWasm) -> Self {
        v.0
    }
}

impl AsRef<DataContract> for DataContractWasm {
    fn as_ref(&self) -> &DataContract {
        &self.0
    }
}

pub fn tokens_configuration_from_js_value(
    configuration: &JsValue,
) -> WasmDppResult<BTreeMap<TokenContractPosition, TokenConfiguration>> {
    let configuration_object = try_to_object(configuration.clone(), "tokens")?;
    let configuration_keys = Object::keys(&configuration_object);

    let mut result: BTreeMap<TokenContractPosition, TokenConfiguration> = BTreeMap::new();

    for key in configuration_keys.iter() {
        let contract_position = try_to_u16(&key, "contract position")?;

        let token_config: TokenConfigurationWasm = try_from_options(
            &configuration_object.clone().into(),
            &contract_position.to_string(),
        )?;

        result.insert(contract_position, token_config.into());
    }

    Ok(result)
}

/// The config patch `record` as its reader takes it: a copy of a record without the entries
/// whose value is `undefined`, which are fields the caller did not give.
///
/// A record is what the patch reader reads as one: any object that cannot be iterated,
/// whatever its prototype, so a plain record, an instance of a class and a record made in
/// another realm are all copied. An object that can be iterated, an array or a `Map` among
/// them, is refused here: the reader takes it as a list, which is no patch. A value that is
/// no object is returned as it is, for the reader to refuse.
///
/// The copy takes each enumerable own entry named by a string as an own data property, so
/// an entry named `__proto__` is an entry and not the copy's prototype. Every read of the
/// caller's object is one that can fail without unwinding through Rust: a failure is
/// returned as an error, and the contract the caller holds stays usable. The reader is then
/// given the copy, whose own entries are plain data.
fn without_undefined_entries(record: JsValue) -> WasmDppResult<JsValue> {
    let unreadable = |_: JsValue| WasmDppError::invalid_argument("the config cannot be read");
    if !record.is_object() {
        return Ok(record);
    }
    if Reflect::has(&record, &Symbol::iterator().into()).map_err(unreadable)? {
        return Err(WasmDppError::invalid_argument(
            "the config must be a record of settings, not a list or a map",
        ));
    }
    let given = Object::new();
    for key in Reflect::own_keys(&record).map_err(unreadable)?.iter() {
        if !key.is_string() {
            continue;
        }
        let descriptor =
            Reflect::get_own_property_descriptor(record.unchecked_ref::<Object>(), &key)
                .map_err(unreadable)?;
        // An entry the getter of an earlier one removed is no longer an entry
        if descriptor.is_undefined() {
            continue;
        }
        let enumerable = Reflect::get(&descriptor, &JsValue::from_str("enumerable"))
            .map_err(unreadable)?
            .is_truthy();
        if !enumerable {
            continue;
        }
        let value = Reflect::get(&record, &key).map_err(unreadable)?;
        if value.is_undefined() {
            continue;
        }
        let entry = Object::new();
        for (attribute, set) in [
            ("value", value),
            ("enumerable", JsValue::TRUE),
            ("writable", JsValue::TRUE),
            ("configurable", JsValue::TRUE),
        ] {
            Reflect::set(&entry, &JsValue::from_str(attribute), &set).map_err(unreadable)?;
        }
        Reflect::define_property(&given, &key, &entry).map_err(unreadable)?;
    }
    Ok(given.into())
}

#[wasm_bindgen(js_class = DataContract)]
impl DataContractWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(options: DataContractOptionsJs) -> WasmDppResult<DataContractWasm> {
        // Extract complex types first (borrows &options)
        let owner_id: IdentifierWasm = try_from_options(&options, "ownerId")?;
        let owner_id: Identifier = owner_id.into();

        let platform_version: PlatformVersion =
            try_from_options_optional::<PlatformVersionWasm>(&options, "platformVersion")?
                .map(Into::into)
                .unwrap_or_else(|| PlatformVersionWasm::default().into());

        let schema: Value = try_from_options_with(&options, "schemas", |v| {
            serialization::platform_value_from_object(v)
        })?;

        let definitions: Option<Value> = try_from_options_optional_with(
            &options,
            "definitions",
            serialization::platform_value_from_object,
        )?;

        let tokens: BTreeMap<TokenContractPosition, TokenConfiguration> =
            try_from_options_optional_with(&options, "tokens", |v| {
                tokens_configuration_from_js_value(v)
            })?
            .unwrap_or_default();
        // A contract of structure version 0 holds no tokens: refuse them rather than drop them.
        if !tokens.is_empty()
            && platform_version
                .dpp
                .contract_versions
                .contract_structure_version
                == 0
        {
            return Err(WasmDppError::invalid_argument(format!(
                "protocol version {} builds data contracts of structure version 0, which hold no \
                 tokens",
                platform_version.protocol_version
            )));
        }

        // Extract primitive fields via serde last (consumes options)
        let opts: DataContractOptions = serde_wasm_bindgen::from_value(options.into())
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))?;

        let data_contract_structure_version_value = Value::from(
            platform_version
                .dpp
                .contract_versions
                .contract_structure_version
                .to_string(),
        );

        let definitions_value = Value::from(definitions);

        let data_contract_id =
            DataContract::generate_data_contract_id_v0(owner_id.to_buffer(), opts.identity_nonce);

        let data_contract_id_value = Value::Identifier(data_contract_id.to_buffer());

        let config = DataContractConfig::default_for_version(&platform_version.clone())?;

        let config_value: Value = dpp::platform_value::to_value(config)
            .map_err(|e| WasmDppError::serialization(e.to_string()))?;

        let mut contract_value = Value::Map(ValueMap::new());

        contract_value
            .set_value("$formatVersion", data_contract_structure_version_value)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("id", data_contract_id_value)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("config", config_value)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("version", Value::from(1u16))
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("ownerId", Value::Identifier(owner_id.to_buffer()))
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("schemaDefs", definitions_value)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        contract_value
            .set_value("documentSchemas", schema)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        // A document type's token costs are checked against the contract's tokens when the
        // contract is validated, so the tokens are part of what is parsed. The contract format
        // reads token positions as text keys.
        if !tokens.is_empty() {
            let tokens_by_position: BTreeMap<String, &TokenConfiguration> = tokens
                .iter()
                .map(|(position, token)| (position.to_string(), token))
                .collect();
            let tokens_value = dpp::platform_value::to_value(&tokens_by_position)
                .map_err(|e| WasmDppError::serialization(e.to_string()))?;
            contract_value
                .set_value("tokens", tokens_value)
                .map_err(|err| WasmDppError::serialization(err.to_string()))?;
        }

        let data_contract =
            DataContract::from_value(contract_value, opts.full_validation, &platform_version)?;

        let data_contract_with_tokens = match data_contract {
            DataContract::V0(v0) => DataContract::from(v0),
            DataContract::V1(mut v1) => {
                v1.set_tokens(tokens);

                DataContract::from(v1)
            }
        };

        Ok(DataContractWasm(data_contract_with_tokens))
    }

    #[wasm_bindgen(js_name = "fromJSON")]
    pub fn from_json(
        value: DataContractJSONJs,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        let json_value = serialization::js_value_to_json(&value.into())?;

        let contract =
            DataContract::from_json(json_value, full_validation, &platform_version.into())?;

        Ok(DataContractWasm(contract))
    }

    #[wasm_bindgen(js_name = "fromObject")]
    pub fn from_object(
        value: DataContractObjectJs,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        let value: JsValue = value.into();
        let platform_value: Value = serialization::platform_value_from_object(&value)?;

        let contract =
            DataContract::from_value(platform_value, full_validation, &platform_version.into())
                .map_err(WasmDppError::from)?;

        Ok(DataContractWasm(contract))
    }

    #[wasm_bindgen(js_name = "fromBytes")]
    pub fn from_bytes(
        bytes: Vec<u8>,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        Self::from_bytes_internal(bytes, full_validation, platform_version.into())
    }

    #[wasm_bindgen(js_name = "fromHex")]
    pub fn from_hex(
        hex: String,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let bytes =
            decode(hex.as_str(), Hex).map_err(|e| WasmDppError::serialization(e.to_string()))?;

        Self::from_bytes_internal(bytes, full_validation, platform_version.into())
    }

    #[wasm_bindgen(js_name = "fromBase64")]
    pub fn from_base64(
        base64: String,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let bytes = decode(base64.as_str(), Base64)
            .map_err(|e| WasmDppError::serialization(e.to_string()))?;

        Self::from_bytes_internal(bytes, full_validation, platform_version.into())
    }

    /// The contract's bytes at `platformVersion`, refused unless the contract is whole there:
    /// read back at that version without full validation, as
    /// `fromBytes(bytes, false, platformVersion)` reads them, they are a copy of this
    /// contract, its document types included. Through protocol version 14 a contract built
    /// with full validation checks documents with the schema as it was compiled then, for as
    /// long as that very object is used; a copy of it, and the contract read back, compile
    /// the schema again and can decide a document otherwise, where a pattern is larger than
    /// one of their two size limits allows. That is no part of what is saved. Throws
    /// an error of kind `DataContractNotWhole`, naming the part, where the version cannot
    /// carry something the contract declares (tokens, groups, keywords, a description or
    /// `sizedIntegerTypes` before protocol version 9, moderation before 14) or builds other
    /// document types from it. Write at a version that carries the contract whole, or call
    /// `rebuildAt` first. `toHex`, `toBase64`, `toObject` and `toJSON` refuse the same.
    ///
    /// The check is of the bytes. `toObject` and `toJSON` refuse a contract that is not
    /// whole and then give what it declares as a JavaScript value, which is not read back:
    /// JavaScript lists integer-like keys in ascending order and has one number type, so a
    /// schema can come back from an object with members in another order or a bound of
    /// another integer type. To save a contract and reopen it as itself, use the bytes.
    #[wasm_bindgen(js_name = "toBytes")]
    pub fn to_bytes(
        &self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<Vec<u8>> {
        self.to_bytes_internal(platform_version.into())
    }

    /// This contract with each integer property naming the type it is stored
    /// as, for a contract written before protocol version 16.
    ///
    /// From protocol version 16 a property names its integer type (`"type":
    /// "u16"`), and a contract create or update built from a schema that still
    /// says `"type": "integer"` for a stored value is refused. A schema written
    /// before left the type to its `minimum`, `maximum` and `enum`, and to the
    /// config's `sizedIntegerTypes`. This returns the contract with those types
    /// named, so that it builds the document types it built before; `toJSON`
    /// of the result is the contract source to keep. A contract that names its
    /// types already is returned unchanged.
    ///
    /// Throws below protocol version 16, where a name is no type.
    #[wasm_bindgen(js_name = "namingIntegerTypes")]
    pub fn naming_integer_types(
        &self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;
        Ok(self
            .0
            .naming_integer_types(&platform_version.into())?
            .into())
    }

    #[wasm_bindgen(js_name = "toHex")]
    pub fn to_hex(
        &self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<String> {
        Ok(encode(
            self.to_bytes_internal(platform_version.into())?.as_slice(),
            Hex,
        ))
    }

    #[wasm_bindgen(js_name = "toBase64")]
    pub fn to_base64(
        &self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<String> {
        Ok(encode(
            self.to_bytes_internal(platform_version.into())?.as_slice(),
            Base64,
        ))
    }

    #[wasm_bindgen(js_name = "toObject")]
    pub fn to_object(
        &self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractObjectJs> {
        let pv: PlatformVersion = platform_version.try_into()?;
        self.0.ensure_whole_at(&pv)?;
        // Honor the caller-supplied platform version (see `to_json`).
        let format: DataContractInSerializationFormat =
            self.0.clone().try_into_platform_versioned(&pv)?;
        let value =
            dpp::platform_value::to_value(&format).map_err(dpp::ProtocolError::ValueError)?;
        let js_value = serialization::platform_value_to_object(&value)?;
        Ok(js_value.into())
    }

    #[wasm_bindgen(getter = "schemas")]
    pub fn schemas(&self) -> WasmDppResult<DataContractSchemasJs> {
        let js_value = serialization::to_object(&self.0.document_schemas())?;
        Ok(js_value.into())
    }

    #[wasm_bindgen(getter = "version")]
    pub fn version(&self) -> u32 {
        self.0.version()
    }

    #[wasm_bindgen(getter = "id")]
    pub fn id(&self) -> IdentifierWasm {
        self.0.id().into()
    }

    #[wasm_bindgen(getter = "ownerId")]
    pub fn owner_id(&self) -> IdentifierWasm {
        self.0.owner_id().into()
    }

    #[wasm_bindgen(getter = "config")]
    pub fn config(&self) -> WasmDppResult<DataContractConfigJs> {
        // DataContractConfig is a versioned enum with the canonical
        // ValueConvertible trait — route through it so any future custom
        // impl propagates here automatically.
        use dpp::serialization::ValueConvertible;
        let value = self
            .0
            .config()
            .to_object()
            .map_err(|e| WasmDppError::serialization(format!("config: {}", e)))?;
        // A role names the properties of its membership type as keys, which may be any
        // property name
        let js_value = serialization::platform_value_to_object_with_own_keys(&value)?;
        Ok(js_value.into())
    }

    #[wasm_bindgen(getter = "tokens")]
    pub fn tokens(&self) -> WasmDppResult<Object> {
        let tokens_object = Object::new();

        for (key, value) in self.0.tokens().iter() {
            Reflect::set(
                &tokens_object,
                &JsValue::from(*key),
                &JsValue::from(TokenConfigurationWasm::from(value.clone())),
            )
            .map_err(|err| {
                let message = err.error_message();
                WasmDppError::generic(format!(
                    "unable to serialize token configuration at position '{}': {}",
                    key, message
                ))
            })?;
        }

        Ok(tokens_object)
    }

    #[wasm_bindgen(getter = "groups")]
    pub fn groups(&self) -> WasmDppResult<DataContractGroupsJs> {
        let groups_object = Object::new();

        for (key, value) in self.0.groups().iter() {
            Reflect::set(
                &groups_object,
                &JsValue::from(*key),
                &JsValue::from(GroupWasm::from(value.clone())),
            )
            .map_err(|err| {
                let message = err.error_message();
                WasmDppError::generic(format!(
                    "unable to serialize group at position '{}': {}",
                    key, message
                ))
            })?;
        }

        Ok(JsValue::from(groups_object).into())
    }

    #[wasm_bindgen(setter = "id")]
    pub fn set_id(&mut self, id: IdentifierLikeJs) -> WasmDppResult<()> {
        self.0.set_id(id.try_into()?);
        Ok(())
    }

    #[wasm_bindgen(setter = "ownerId")]
    pub fn set_owner_id(
        &mut self,
        #[wasm_bindgen(js_name = "ownerId")] owner_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        self.0.set_owner_id(owner_id.try_into()?);
        Ok(())
    }

    #[wasm_bindgen(setter = "version")]
    pub fn set_version(&mut self, version: &js_sys::Number) -> WasmDppResult<()> {
        self.0.set_version(try_to_u32(version, "version")?);
        Ok(())
    }

    /// Makes this the contract a reader at `platformVersion` builds from what it declares:
    /// the step that takes a contract to another protocol version before it is written there
    /// or registered on a network at that version. A config of the first generation is raised
    /// to the lowest one that version registers, every value kept and integer properties left
    /// as they are. Throws an error of kind `DataContractNotWhole`, leaving the contract as it
    /// was, where that version cannot hold something the contract declares.
    #[wasm_bindgen(js_name = "rebuildAt")]
    pub fn rebuild_at(
        &mut self,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<()> {
        let platform_version: PlatformVersion = platform_version.try_into()?;
        self.0.rebuild_at(&platform_version)?;
        Ok(())
    }

    /// Changes the config and rebuilds the document types from it, which are compiled from
    /// the config too. `config` names the fields to change: each field it gives replaces the
    /// contract's, and every other keeps its value, so both a whole config and a part of one
    /// can be given. A field given as `undefined` is a field left out; `null` removes a field
    /// that may be absent, such as `moderation`. Leaving `sizedIntegerTypes` out keeps the
    /// contract's integer properties as they are, and the config keeps its `$formatVersion`
    /// unless a field given needs a later one. Throws, leaving the contract as it was, where
    /// the document types do not build under the result or `platformVersion` cannot hold it.
    ///
    /// An edit does not prepare a contract for a network: a config whose `$formatVersion` is
    /// `"0"` keeps it, and a network from protocol version 12 does not take one in an update.
    /// Read `config.$formatVersion` to tell, not when the contract was registered, and call
    /// `rebuildAt` with the network's protocol version first.
    #[wasm_bindgen(js_name = "setConfig")]
    pub fn set_config(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "DataContractConfigPatch")] config: JsValue,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<()> {
        let platform_version: PlatformVersion = platform_version.try_into()?;
        // An `undefined` entry is a field the caller did not give. Read as it is, it would
        // arrive as a null, which removes the field.
        let config = without_undefined_entries(config)?;

        let config_value: Value = serde_wasm_bindgen::from_value(config)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        self.0
            .patch_config_and_rebuild_document_types(config_value, &platform_version)?;

        Ok(())
    }

    /// Replaces the document schemas together with the definitions (`$defs`) they are compiled
    /// against: definitions given replace the contract's, and without any the schemas are
    /// compiled against the contract's own, which it keeps. Throws, leaving the contract as it
    /// was, where they do not compile.
    #[wasm_bindgen(js_name = "setSchemas")]
    pub fn set_schemas(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "Record<string, object>")] schemas: JsValue,
        definitions: Option<js_sys::Object>,
        full_validation: bool,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<()> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        // Use platform_value_from_object to match getSchemas' to_object serialization
        // This preserves integer types properly (avoids JSON round-trip which converts to strings)
        let schema_value = serialization::platform_value_from_object(&schemas)?;
        let schema = schema_value
            .into_btree_string_map()
            .map_err(|err| WasmDppError::invalid_argument(err.to_string()))?;

        let definitions: Option<BTreeMap<String, Value>> = definitions
            .map(|defs| serde_wasm_bindgen::from_value(defs.into()))
            .transpose()
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        self.0.replace_document_schemas(
            schema,
            definitions,
            full_validation,
            &mut Vec::new(),
            &platform_version.into(),
        )?;

        Ok(())
    }

    #[wasm_bindgen(setter = "tokens")]
    pub fn set_tokens(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "Record<number, TokenConfiguration>")]
        tokens: &JsValue,
    ) -> WasmDppResult<()> {
        let tokens = tokens_configuration_from_js_value(tokens)?;
        // A contract of structure version 0 holds no tokens: refuse them rather than drop them,
        // as the constructor does. An empty map leaves such a contract as it is.
        if !tokens.is_empty() && matches!(self.0, DataContract::V0(_)) {
            return Err(WasmDppError::invalid_argument(
                "a data contract of structure version 0 holds no tokens",
            ));
        }
        self.0.set_tokens(tokens);
        Ok(())
    }

    #[wasm_bindgen(setter = "groups")]
    pub fn set_groups(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "Record<number, Group>")] groups: &JsValue,
    ) -> WasmDppResult<()> {
        let groups_object = try_to_object(groups.clone(), "groups")?;

        let mut groups: BTreeMap<GroupContractPosition, Group> = BTreeMap::new();

        for js_position in Object::keys(&groups_object) {
            let position_str = js_position.as_string().ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "Group position '{:?}' must be a stringified number.",
                    js_position
                ))
            })?;

            let position = position_str.parse::<u16>().map_err(|err| {
                WasmDppError::invalid_argument(format!(
                    "Invalid group position '{}': {}.",
                    position_str, err
                ))
            })?;

            let js_group = Reflect::get(&groups_object, &js_position).map_err(|err| {
                let message = err.error_message();
                WasmDppError::invalid_argument(format!(
                    "unable to read group at position '{}': {}",
                    position_str, message
                ))
            })?;

            let group = js_group.to_wasm::<GroupWasm>("Group")?.clone();

            groups.insert(position, group.into());
        }

        self.0.set_groups(groups);

        Ok(())
    }

    #[wasm_bindgen(js_name = "toJSON")]
    pub fn to_json(
        &self,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractJSONJs> {
        let pv: PlatformVersion = platform_version.try_into()?;
        self.0.ensure_whole_at(&pv)?;
        // Honor the caller-supplied platform version: route through the
        // versioned serialization format so the wire shape (V0 vs V1) is
        // controlled by the caller, not by global thread-local state used by
        // the canonical `serde_json::to_value(&DataContract)` path. See
        // Critical-4 note in `data_contract/conversion/serde/mod.rs`.
        let format: DataContractInSerializationFormat =
            self.0.clone().try_into_platform_versioned(&pv)?;
        let json = serde_json::to_value(&format)
            .map_err(|e| dpp::ProtocolError::EncodingError(e.to_string()))?;
        let js_value = serialization::json_value_to_js(&json)?;
        Ok(js_value.into())
    }

    #[wasm_bindgen(js_name = "generateId")]
    pub fn generate_id(
        owner_id: IdentifierLikeJs,
        identity_nonce: IdentityNonce,
    ) -> WasmDppResult<IdentifierWasm> {
        let owner_id: Identifier = owner_id.try_into()?;
        Ok(DataContract::generate_data_contract_id_v0(owner_id.to_buffer(), identity_nonce).into())
    }

    /// All `refersTo` declarations of one document type: its `ownerRefersTo`
    /// or `creatorRefersTo` first, at the path `$ownerId` or `$creatorId`,
    /// then the properties' own in schema property order.
    ///
    /// Returns an empty array when the document type declares none. Throws
    /// when the contract has no document type by that name — an empty array
    /// would conflate "no such type" with "no references".
    ///
    /// Reference declarations are only parsed from protocol version 14
    /// onward. A contract deserialized against an earlier platform version
    /// reports none, which is exactly what consensus enforced at that
    /// version — but note the trap: `DataContract.fromBytes(bytes, false, 1)`
    /// yields `[]` even for a contract whose raw schema does carry
    /// `refersTo`, and `toJSON()` still shows the raw keyword either way.
    #[wasm_bindgen(js_name = "documentTypeReferences")]
    pub fn document_type_references(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentPropertyReferenceArrayJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let references = references_for_document_type(document_type, self.0.id())?;
        Ok(JsValue::from(references).into())
    }

    /// Every document type that declares at least one reference, keyed by
    /// document type name.
    ///
    /// Document types with no declarations are omitted, so an empty `Map`
    /// means "this contract declares no references at all".
    #[wasm_bindgen(getter = "documentReferences")]
    pub fn document_references(&self) -> WasmDppResult<DocumentPropertyReferenceMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            let references = references_for_document_type(document_type.as_ref(), self.0.id())?;
            if references.length() > 0 {
                map.set(&JsValue::from_str(name), &references.into());
            }
        }

        Ok(JsValue::from(map).into())
    }

    /// The `distinctFrom` declarations of one document type, in schema
    /// property order: each `{ path, distinctFrom }` names an identifier
    /// property and what its value must differ from, `"$ownerId"` or the
    /// dotted path of another identifier property of the same type.
    ///
    /// Empty when the document type declares none (the normal case). Throws
    /// when the contract has no document type by that name, so "no such
    /// type" and "nothing declared" stay distinguishable.
    ///
    /// The keyword is only parsed from protocol version 14 onward. A
    /// contract deserialized against an earlier platform version reports an
    /// empty list, which is exactly what consensus enforced at that version,
    /// while `toJSON()` still shows the raw keyword either way.
    #[wasm_bindgen(js_name = "documentTypeDistinctFrom")]
    pub fn document_type_distinct_from(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentPropertyDistinctFromArrayJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let declarations = distinct_from_for_document_type(document_type)?;
        Ok(JsValue::from(declarations).into())
    }

    /// Every document type that declares at least one `distinctFrom`, keyed
    /// by document type name.
    ///
    /// Document types with no declarations are omitted, so an empty `Map`
    /// means "this contract declares no distinctFrom at all".
    #[wasm_bindgen(getter = "documentDistinctFrom")]
    pub fn document_distinct_from(&self) -> WasmDppResult<DocumentPropertyDistinctFromMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            let declarations = distinct_from_for_document_type(document_type.as_ref())?;
            if declarations.length() > 0 {
                map.set(&JsValue::from_str(name), &declarations.into());
            }
        }

        Ok(JsValue::from(map).into())
    }

    /// All `propertyConstraints` rules of one document type, in name order,
    /// the order consensus checks them in: each rule's name, the rule as the
    /// schema declares it, every property it reads and how, and whether it
    /// reads `$ownerId` (then a transfer or a purchase is judged against it
    /// too).
    ///
    /// Returns an empty array when the document type declares none. Throws
    /// when the contract has no document type by that name, so "no such
    /// type" and "no rules" stay distinguishable.
    ///
    /// The keyword is only parsed from protocol version 14 onward. A
    /// contract deserialized against an earlier platform version reports
    /// none, which is exactly what consensus enforced at that version, while
    /// `toJSON()` still shows the raw keyword either way.
    #[wasm_bindgen(js_name = "documentTypePropertyConstraints")]
    pub fn document_type_property_constraints(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentPropertyConstraintArrayJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let rules = property_constraints_for_document_type(document_type)?;
        Ok(JsValue::from(rules).into())
    }

    /// Every document type that declares `propertyConstraints`, keyed by
    /// document type name.
    ///
    /// Document types with no rules are omitted, so an empty `Map` means
    /// "this contract declares no propertyConstraints at all".
    #[wasm_bindgen(getter = "documentPropertyConstraints")]
    pub fn document_property_constraints(&self) -> WasmDppResult<DocumentPropertyConstraintMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            let rules = property_constraints_for_document_type(document_type.as_ref())?;
            if rules.length() > 0 {
                map.set(&JsValue::from_str(name), &rules.into());
            }
        }

        Ok(JsValue::from(map).into())
    }

    /// The `permissions` of one document type (protocol version 16): its rules
    /// in name order, each with the subjects it is for, the actions it grants,
    /// the top-level fields a create or a replace it grants may write, and its
    /// `when` as the schema declares it, and the shared roles of
    /// `config.roles` the rules name.
    ///
    /// Returns `undefined` for a document type that declares no `permissions`,
    /// whose access follows its shortcut keywords: the owner's implicit
    /// rights, `creationRestrictionMode`, and `ownerRefersTo` or
    /// `creatorRefersTo`. A type declaring an empty object has no rules and
    /// grants nothing, creation included. Throws when the contract has no
    /// document type by that name.
    ///
    /// Discovery only: whether an identity holds a role, and whether a `when`
    /// reading a total holds, is read from state, so only the platform decides
    /// an action. A refused one fails with `DocumentActionNotPermittedError`
    /// (code 40156, `DocumentPermissionErrorCode`).
    #[wasm_bindgen(js_name = "documentTypePermissions")]
    pub fn document_type_permissions(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentPermissionsJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        Ok(match permissions_for_document_type(document_type)? {
            Some(permissions) => JsValue::from(permissions).into(),
            None => JsValue::UNDEFINED.into(),
        })
    }

    /// The `permissions` of every document type that declares them, keyed by
    /// document type name, as `documentTypePermissions` gives them. A type
    /// declaring an empty object is listed with no rules; a type declaring
    /// none is left out, so an empty `Map` means no document type of the
    /// contract declares `permissions`.
    #[wasm_bindgen(getter = "documentPermissions")]
    pub fn document_permissions(&self) -> WasmDppResult<DocumentPermissionsMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            if let Some(permissions) = permissions_for_document_type(document_type.as_ref())? {
                map.set(&JsValue::from_str(name), &permissions.into());
            }
        }

        Ok(JsValue::from(map).into())
    }

    /// Who may do what on one document type, read-only: its rules, the roles they
    /// name, the shortcut keywords no rule says, the data keywords that read the
    /// writer, and its moderator abilities.
    ///
    /// On a type with `permissions` (protocol version 16) the rules are the
    /// declared ones and `source` is `'permissions'`. On a type without them
    /// `source` is `'shortcuts'` and the rules are what its keywords mean: the
    /// owner replaces, deletes, erases, transfers and reprices and anyone buys,
    /// where the type can; `creationRestrictionMode` gives the create rule; an
    /// `ownerRefersTo` or `creatorRefersTo` in membership form becomes a role
    /// named for the keyword, which the create rule names and, for
    /// `ownerRefersTo`, a replace rule with the owner check. A keyword no rule
    /// says is listed in `withoutRuleEquivalent` with why, and keeps deciding.
    ///
    /// `platformVersion` selects the role grammar a shortcut type's roles are
    /// derived with; left out, the version this build prefers. A version without
    /// document permissions derives no role. Throws when the contract has no
    /// document type by that name.
    ///
    /// Discovery only: whether an identity holds a role, and whether a `when`
    /// reading a total holds, is read from state, so only the platform decides an
    /// action.
    #[wasm_bindgen(js_name = "documentTypeAccess")]
    pub fn document_type_access(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: Option<
            PlatformVersionLikeJs,
        >,
    ) -> WasmDppResult<DocumentTypeAccessJs> {
        let platform_version: PlatformVersion = platform_version
            .map(PlatformVersionWasm::try_from)
            .transpose()?
            .unwrap_or_default()
            .into();
        let access = DocumentTypeAccess::of(&self.0, &document_type_name, &platform_version)?;
        Ok(JsValue::from(access_to_js(&access)?).into())
    }

    /// The first `propertyConstraints` rule `document` breaks, in name order,
    /// evaluated with the same code consensus runs on a create or replace: its
    /// properties, its owner for `$ownerId`, the revision the write records for
    /// `$revision` (below), and for the system times the device clock in place
    /// of the block time the
    /// write will record (the document's stored creation and transfer times
    /// when it has them). A rule reading a block height the write records is
    /// not judged, since the height is unknown until the block, a rule reading
    /// a `countOf` or `sumOf` total, which only the platform reads from state
    /// (a rule's `readsTotals` lists them), or a rule reading a value of the
    /// document a reference points at, which the platform reads with the
    /// reference (a rule's `readsReferenced` lists them).
    /// `undefined` when it meets every rule of its document type.
    ///
    /// `storedDocument` is the stored version the write replaces, which a rule
    /// reads through `$old.` (a rule's `readsStored` says it does): the stored
    /// document for a replace, `null` for a create, which has none, so that
    /// every `$old.` read is absent. Left `undefined`, a rule reading it is not
    /// judged, and neither is one reading `$revision`, which depends on the
    /// write: 1 on a create, one more than the stored on a replace. Given
    /// either, `$revision`, `$ownerId` and the creation and
    /// transfer times are what consensus judges, whatever `document` holds: on
    /// a replace the stored document's owner, creation and transfer and the
    /// revision after its own, the only one consensus accepts on a replace;
    /// on a create revision 1 and the device clock.
    ///
    /// `signerIdentityId` is the identity named to sign the write, as the
    /// transition builders' `signerIdentityId` names it: one the document
    /// type's `permissions` grant a replace of another identity's document. A
    /// rule reads the identity the write is signed as as `$actorId` (protocol
    /// version 16): on a create the document's owner, whoever is named; on a
    /// replace the identity named, or the owner of `document`. Not told which
    /// write it is (`storedDocument` left `undefined`), a rule reading
    /// `$actorId` is judged only when no other identity is named.
    ///
    /// A pre-check, so an app can refuse a document before paying for a
    /// transition consensus would refuse with
    /// `DocumentPropertyConstraintViolatedError` (code 10422). It judges the
    /// rules alone, not the document's JSON schema. Throws when the document
    /// belongs to another contract or names a document type this one lacks,
    /// and when the stored document is not the same document.
    #[wasm_bindgen(js_name = "checkDocumentPropertyConstraints")]
    pub fn check_document_property_constraints(
        &self,
        document: &DocumentWasm,
        #[wasm_bindgen(
            js_name = "storedDocument",
            unchecked_param_type = "Document | null | undefined"
        )]
        stored_document: JsValue,
        #[wasm_bindgen(js_name = "signerIdentityId")] signer_identity_id: Option<IdentifierLikeJs>,
    ) -> WasmDppResult<DocumentPropertyConstraintViolationJs> {
        let signer: Option<Identifier> =
            signer_identity_id.map(Identifier::try_from).transpose()?;
        let document_contract_id: Identifier = document.data_contract_id.into();
        if document_contract_id != self.0.id() {
            return Err(WasmDppError::invalid_argument(format!(
                "the document belongs to contract {}, not this one",
                document_contract_id.to_string(Encoding::Base58)
            )));
        }
        let document_type_name = &document.document_type_name;
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name)
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let stored = if stored_document.is_undefined() {
            None
        } else if stored_document.is_null() {
            Some(StoredVersion::Absent)
        } else {
            let stored = stored_document.to_wasm::<DocumentWasm>("Document")?;
            let stored_contract_id: Identifier = stored.data_contract_id.into();
            let same_document = stored_contract_id == document_contract_id
                && stored.document_type_name == document.document_type_name
                && stored.document.id() == document.document.id();
            if !same_document {
                return Err(WasmDppError::invalid_argument(
                    "the stored document is another document than the one checked".to_string(),
                ));
            }
            Some(StoredVersion::of_document(&stored.document))
        };

        Ok(check_property_constraints(document_type, &document.document, stored, signer)?.into())
    }

    /// Whether `newContract` is an update of this contract the platform
    /// accepts, judged with the code consensus runs on a data contract update
    /// transition (`DataContract::validate_update`): the owner may not change,
    /// the version must rise by exactly one, the config and every existing
    /// document type follow their update rules, `schemaDefs` stay compatible,
    /// groups and tokens are kept, and an added token's pre-programmed
    /// distributions may not start before the block time. From protocol
    /// version 15 an update of a contract whose own schema names a key twice
    /// in one object is refused whatever the new contract holds; no contract
    /// built from JSON has such a schema.
    ///
    /// Returns the consensus errors a refused update would carry, each with
    /// the `code` a rejected transition reaches JS with, or an empty array
    /// when the update is valid. Most checks stop at the first failure, so a
    /// refused update usually reports one error.
    ///
    /// The two contracts are compared whatever their ids; the platform judges
    /// an update against the stored contract with the new contract's id.
    /// Build `newContract` with full validation
    /// (`DataContract.fromJSON(json, true, platformVersion)`): the transition's
    /// structural checks run there, not here. No state is read, so what the
    /// platform checks against state on top is not covered: that the contract
    /// exists, that group members, identities named by token configurations
    /// and appointed moderators exist, that references into other contracts
    /// resolve, and the signature, nonce and fees.
    ///
    /// From protocol version 16 the verdict depends on how this contract was
    /// obtained. Call it on the contract fetched with a proof, which holds
    /// the typed definitions the platform stores and is judged by the rules
    /// the platform applies. A copy rebuilt with `fromJSON` or `fromBytes`,
    /// or one fetched without a proof, holds JSON schemas and is judged by
    /// the rules of protocol version 15, which can refuse an update the
    /// platform accepts.
    ///
    /// `blockInfo` is the block the update would be executed in; only its
    /// time is read. `undefined` lets the device clock stand in for it.
    #[cfg(feature = "validation")]
    #[wasm_bindgen(js_name = "validateUpdate")]
    pub fn validate_update(
        &self,
        #[wasm_bindgen(js_name = "newContract")] new_contract: &DataContractWasm,
        #[wasm_bindgen(js_name = "blockInfo", unchecked_param_type = "BlockInfo | undefined")]
        block_info: JsValue,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<Vec<ConsensusErrorWasm>> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;
        let block_info = if block_info.is_undefined() || block_info.is_null() {
            BlockInfo::default_with_time(js_sys::Date::now() as u64)
        } else {
            BlockInfo::from(&*block_info.to_wasm::<BlockInfoWasm>("BlockInfo")?)
        };

        let result =
            self.0
                .validate_update(&new_contract.0, &block_info, &platform_version.into())?;

        Ok(result
            .errors
            .into_iter()
            .map(ConsensusErrorWasm::from)
            .collect())
    }

    /// All `encryptedFor` declarations of one document type, in schema
    /// property order: which byte array properties are encrypted, for whom,
    /// under which key ids and under which scheme.
    ///
    /// Returns an empty array when the document type declares none. Throws
    /// when the contract has no document type by that name, so "no such
    /// type" and "nothing encrypted" stay distinguishable.
    ///
    /// The keyword is only parsed from protocol version 14 onward. A
    /// contract deserialized against an earlier platform version reports
    /// none, which is exactly what consensus enforced at that version, while
    /// `toJSON()` still shows the raw keyword either way.
    #[wasm_bindgen(js_name = "documentTypeEncryptedProperties")]
    pub fn document_type_encrypted_properties(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentPropertyEncryptionArrayJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let encryptions = encryptions_for_document_type(document_type)?;
        Ok(JsValue::from(encryptions).into())
    }

    /// Every document type that declares at least one encrypted property,
    /// keyed by document type name.
    ///
    /// Document types with no declarations are omitted, so an empty `Map`
    /// means "this contract declares no encrypted property at all".
    #[wasm_bindgen(getter = "documentEncryptedProperties")]
    pub fn document_encrypted_properties(&self) -> WasmDppResult<DocumentPropertyEncryptionMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            let encryptions = encryptions_for_document_type(document_type.as_ref())?;
            if encryptions.length() > 0 {
                map.set(&JsValue::from_str(name), &encryptions.into());
            }
        }

        Ok(JsValue::from(map).into())
    }

    /// The `immutable` declarations of one document type: `{ immutable:
    /// string[], immutableWhen: Record<string, condition> }`, the properties
    /// frozen at creation and those frozen under a condition, each sorted by
    /// property name.
    ///
    /// Both are empty when the document type declares nothing (the
    /// normal case, and the only case for a type whose documents are not
    /// mutable). Throws when the contract has no document type by that
    /// name, so "no such type" and "nothing frozen" stay distinguishable.
    ///
    /// The keywords are only parsed from protocol version 14 onward. A
    /// contract deserialized against an earlier platform version reports
    /// empty lists, which is exactly what consensus enforced at that
    /// version, while `toJSON()` still shows the raw keywords either way.
    #[wasm_bindgen(js_name = "documentTypeImmutableProperties")]
    pub fn document_type_immutable_properties(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentTypeImmutablePropertiesJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let properties =
            immutable_properties_for_document_type(document_type, document_type_name.as_str())?;
        Ok(JsValue::from(properties).into())
    }

    /// Every document type that freezes at least one property, keyed by
    /// document type name.
    ///
    /// Document types whose `immutable` keyword lists nothing are omitted, so
    /// an empty `Map` means "nothing in this contract is frozen per
    /// property".
    #[wasm_bindgen(getter = "documentImmutableProperties")]
    pub fn document_immutable_properties(
        &self,
    ) -> WasmDppResult<DocumentTypeImmutablePropertiesMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            if document_type.immutable_fields().is_empty()
                && document_type.immutable_field_conditions().is_empty()
            {
                continue;
            }
            let properties = immutable_properties_for_document_type(document_type.as_ref(), name)?;
            map.set(&JsValue::from_str(name), &properties.into());
        }

        Ok(JsValue::from(map).into())
    }

    /// Every typed array property of one document type (`type: "array"`
    /// with an `items` element schema), in schema property order: `{ path,
    /// items, minItems?, maxItems?, uniqueItems }`.
    ///
    /// Returns an empty array when the document type declares none. Throws
    /// when the contract has no document type by that name, so "no such
    /// type" and "no typed arrays" stay distinguishable.
    ///
    /// Typed arrays are only parsed from protocol version 14 onward. A
    /// contract deserialized against an earlier platform version cannot
    /// carry one: the parsers of those versions refuse an array that is not
    /// a byte array.
    #[wasm_bindgen(js_name = "documentTypeTypedArrays")]
    pub fn document_type_typed_arrays(
        &self,
        #[wasm_bindgen(js_name = "documentTypeName")] document_type_name: String,
    ) -> WasmDppResult<DocumentTypedArrayPropertyArrayJs> {
        let document_type = self
            .0
            .document_type_optional_for_name(document_type_name.as_str())
            .ok_or_else(|| {
                WasmDppError::invalid_argument(format!(
                    "document type '{document_type_name}' not found in contract"
                ))
            })?;

        let typed_arrays = typed_arrays_for_document_type(document_type, self.0.id())?;
        Ok(JsValue::from(typed_arrays).into())
    }

    /// Every document type that declares at least one typed array property,
    /// keyed by document type name.
    ///
    /// Document types with none are omitted, so an empty `Map` means "this
    /// contract declares no typed arrays at all".
    #[wasm_bindgen(getter = "documentTypedArrays")]
    pub fn document_typed_arrays(&self) -> WasmDppResult<DocumentTypedArrayPropertyMapJs> {
        let map = js_sys::Map::new();

        for (name, document_type) in self.0.document_types() {
            let typed_arrays = typed_arrays_for_document_type(document_type.as_ref(), self.0.id())?;
            if typed_arrays.length() > 0 {
                map.set(&JsValue::from_str(name), &typed_arrays.into());
            }
        }

        Ok(JsValue::from(map).into())
    }
}

impl DataContractWasm {
    pub fn get_document_type_ref_by_name(
        &self,
        name: String,
    ) -> Result<DocumentTypeRef<'_>, DataContractError> {
        self.0.document_type_for_name(name.as_str()).clone()
    }

    fn from_bytes_internal(
        bytes: Vec<u8>,
        full_validation: bool,
        platform_version: JsValue,
    ) -> WasmDppResult<DataContractWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        let rs_data_contract = DataContract::versioned_deserialize_untrusted(
            bytes.as_slice(),
            full_validation,
            &platform_version.into(),
        )?;

        Ok(DataContractWasm(rs_data_contract))
    }

    fn to_bytes_internal(&self, platform_version: JsValue) -> WasmDppResult<Vec<u8>> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        Ok(self.0.serialize_whole_to_bytes(&platform_version.into())?)
    }
}

impl_try_from_js_value!(DataContractWasm, "DataContract");
impl_try_from_options!(DataContractWasm);
impl_wasm_type_info!(DataContractWasm, DataContract);
