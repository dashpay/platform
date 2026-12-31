//! The in-version decoders of a state transition from untrusted bytes,
//! `StateTransition::deserialize_from_bytes_untrusted_in_version` and its `_exact_` variant, in a
//! build of dpp without `validation`. Such a build holds to its active version range only a
//! contract create or update, a transition registering a key of a type added after the first
//! protocol version, a transition naming a platform address of a type added after
//! platform addresses started, and a private document create of version 1, which names a
//! bucket; it decodes every other transition at every version. These tests
//! assert both halves, at every protocol version this build knows.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use dpp::address_funds::PlatformAddress;
use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
use dpp::data_contract::config::v0::DataContractConfigV0;
use dpp::data_contract::config::v1::DataContractConfigV1;
use dpp::data_contract::config::v2::DataContractConfigV2;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::v1::DataContractV1;
use dpp::data_contract::DataContract;
use dpp::identity::KeyType;
use dpp::platform_value::{BinaryData, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_delete_transition::{
    DocumentDeleteTransition, DocumentDeleteTransitionV0,
};
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_purchase_transition::{
    SharePurchaseTransition, SharePurchaseTransitionV0,
};
use dpp::state_transition::batch_transition::share_set_price_transition::{
    ShareSetPriceTransition, ShareSetPriceTransitionV0,
};
use dpp::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use dpp::state_transition::batch_transition::TokenClaimToPoolTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0, DataContractCreateTransitionV1,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::errors::StateTransitionError;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::version::feature_initial_protocol_versions::{
    ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION, CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
    CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION,
    PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION,
    TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION,
};
use dpp::version::{PlatformVersion, ProtocolVersion, INITIAL_PROTOCOL_VERSION, LATEST_VERSION};
use dpp::ProtocolError;
use strum::IntoEnumIterator;

// Every assertion below is about the build without `validation`; with it, dpp holds every
// transition to its active range. Cargo turns the feature on whenever another crate in the same
// build asks for it, as most members of the workspace do, so this refuses to compile then.
const _: () = assert!(
    !dpp::BUILT_WITH_VALIDATION,
    "dpp is built with `validation` here, which another crate of this build turned on: run these \
     tests alone, `cargo test -p dpp-default-features-tests --test untrusted_decoder`"
);

type InVersionDecoder = fn(&[u8], &PlatformVersion) -> Result<StateTransition, ProtocolError>;

const IN_VERSION_DECODERS: [(&str, InVersionDecoder); 2] = [
    (
        "deserialize_from_bytes_untrusted_in_version",
        StateTransition::deserialize_from_bytes_untrusted_in_version,
    ),
    (
        "deserialize_from_bytes_untrusted_exact_in_version",
        StateTransition::deserialize_from_bytes_untrusted_exact_in_version,
    ),
];

/// Serializes `transition` and asserts that both in-version decoders give it back at every
/// protocol version in `active` and refuse it, as not active, at every other.
fn assert_decoded_exactly_at(
    what: &str,
    transition: &StateTransition,
    active: RangeInclusive<ProtocolVersion>,
) {
    let bytes = transition
        .serialize_to_bytes()
        .unwrap_or_else(|error| panic!("{what}: expected to serialize: {error}"));
    for protocol_version in INITIAL_PROTOCOL_VERSION..=LATEST_VERSION {
        let platform_version = PlatformVersion::get(protocol_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
        for (decoder, decode) in IN_VERSION_DECODERS {
            match decode(&bytes, platform_version) {
                Ok(decoded) => {
                    assert!(
                        active.contains(&protocol_version),
                        "{what}: {decoder} decoded it at protocol version {protocol_version}, \
                         outside {active:?}"
                    );
                    assert_eq!(&decoded, transition, "{what}: {decoder}");
                }
                Err(ProtocolError::StateTransitionError(
                    StateTransitionError::StateTransitionIsNotActiveError {
                        current_protocol_version,
                        ..
                    },
                )) => {
                    assert!(
                        !active.contains(&protocol_version),
                        "{what}: {decoder} refused it at protocol version {protocol_version}, \
                         inside {active:?}"
                    );
                    assert_eq!(current_protocol_version, protocol_version, "{what}");
                }
                Err(error) => panic!(
                    "{what}: {decoder} at protocol version {protocol_version} failed with \
                     something other than the not-active error: {error:?}"
                ),
            }
        }
    }
}

/// A key of `key_type` in creation, its data the size the key type gives it.
fn key_in_creation(id: u32, key_type: KeyType) -> IdentityPublicKeyInCreation {
    IdentityPublicKeyInCreationV0 {
        id,
        key_type,
        data: BinaryData::new(vec![2; key_type.default_size()]),
        ..Default::default()
    }
    .into()
}

fn identity_update_adding(add_public_keys: Vec<IdentityPublicKeyInCreation>) -> StateTransition {
    StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
        identity_id: Identifier::from([5; 32]),
        revision: 1,
        nonce: 2,
        add_public_keys,
        disable_public_keys: vec![],
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::new(vec![0xFF; 65]),
    }))
}

/// Every key type dpp has, split by whether it is one Platform started with.
fn key_types_by_whether_original() -> (Vec<KeyType>, Vec<KeyType>) {
    KeyType::iter()
        .partition(|key_type| key_type.initial_protocol_version() == INITIAL_PROTOCOL_VERSION)
}

#[test]
fn should_decode_an_identity_update_adding_a_key_of_a_later_type_only_from_the_types_version() {
    let (_, later_key_types) = key_types_by_whether_original();
    assert!(
        !later_key_types.is_empty(),
        "dpp has key types added after the first protocol version"
    );
    for key_type in later_key_types {
        let initial_protocol_version = key_type.initial_protocol_version();
        assert!(
            initial_protocol_version <= LATEST_VERSION,
            "{key_type:?} starts at protocol version {initial_protocol_version}, which this \
             build does not know"
        );
        assert_decoded_exactly_at(
            &format!("an identity update adding an {key_type:?} key"),
            &identity_update_adding(vec![key_in_creation(1, key_type)]),
            initial_protocol_version..=LATEST_VERSION,
        );
    }
}

#[test]
fn should_decode_an_identity_update_adding_keys_of_the_original_types_at_every_version() {
    let (original_key_types, _) = key_types_by_whether_original();
    let keys = original_key_types
        .into_iter()
        .zip(1..)
        .map(|(key_type, id)| key_in_creation(id, key_type))
        .collect();
    assert_decoded_exactly_at(
        "an identity update adding a key of each original type",
        &identity_update_adding(keys),
        INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
    );
}

/// A contract with no document type and `config`.
fn contract(config: DataContractConfig) -> DataContract {
    DataContract::V1(DataContractV1 {
        id: Identifier::from([9; 32]),
        version: 1,
        owner_id: Identifier::from([7; 32]),
        document_types: BTreeMap::new(),
        config,
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::new(),
        keywords: Vec::new(),
        description: None,
    })
}

/// The contract with `config` in the format a transition built at `protocol_version` carries.
fn carried_at(
    protocol_version: ProtocolVersion,
    config: DataContractConfig,
) -> DataContractInSerializationFormat {
    let platform_version = PlatformVersion::get(protocol_version)
        .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
    DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract(config),
        platform_version,
    )
    .unwrap_or_else(|error| {
        panic!(
            "expected a contract for a transition at protocol version {protocol_version}: {error}"
        )
    })
}

fn create(data_contract: DataContractInSerializationFormat) -> StateTransition {
    StateTransition::DataContractCreate(DataContractCreateTransition::V0(
        DataContractCreateTransitionV0 {
            data_contract,
            identity_nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 2,
            signature: BinaryData::new(vec![0xAB; 65]),
        },
    ))
}

fn create_generation_1(data_contract: DataContractInSerializationFormat) -> StateTransition {
    StateTransition::DataContractCreate(DataContractCreateTransition::V1(
        DataContractCreateTransitionV1 {
            data_contract,
            identity_nonce: 1,
            contract_group: None,
            contract_group_memberships: vec![],
            user_fee_increase: 0,
            signature_public_key_id: 2,
            signature: BinaryData::new(vec![0xAB; 65]),
        },
    ))
}

fn update(data_contract: DataContractInSerializationFormat) -> StateTransition {
    StateTransition::DataContractUpdate(DataContractUpdateTransition::V0(
        DataContractUpdateTransitionV0 {
            identity_contract_nonce: 4,
            data_contract,
            user_fee_increase: 0,
            signature_public_key_id: 6,
            signature: BinaryData::new(vec![0xCD; 65]),
        },
    ))
}

#[test]
fn should_decode_a_contract_transition_only_where_its_contract_format_and_generation_are_active() {
    // The last protocol version whose transitions carry JSON schemas (formats 0 and 1) and the
    // first whose carry typed definitions (format 3)
    let last_with_schemas = CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION - 1;
    let first_with_definitions = CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION;

    let format_0 = carried_at(8, DataContractConfigV0::default_with_version());
    assert!(matches!(format_0, DataContractInSerializationFormat::V0(_)));
    let format_1 = carried_at(
        last_with_schemas,
        DataContractConfigV1::default_with_version(),
    );
    assert!(matches!(format_1, DataContractInSerializationFormat::V1(_)));
    let format_1_with_config_2 = carried_at(
        last_with_schemas,
        DataContractConfigV2::default_with_version(),
    );
    assert!(matches!(
        format_1_with_config_2,
        DataContractInSerializationFormat::V1(_)
    ));
    assert!(matches!(
        format_1_with_config_2.config(),
        DataContractConfig::V2(_)
    ));
    let format_3 = carried_at(
        first_with_definitions,
        DataContractConfigV1::default_with_version(),
    );
    assert!(matches!(format_3, DataContractInSerializationFormat::V3(_)));

    let cases = [
        (
            "a create carrying format 0 (schemas)",
            create(format_0.clone()),
            INITIAL_PROTOCOL_VERSION..=last_with_schemas,
        ),
        (
            "an update carrying format 0 (schemas)",
            update(format_0),
            INITIAL_PROTOCOL_VERSION..=last_with_schemas,
        ),
        // Format 1 exists from protocol version 9, with tokens
        (
            "a create carrying format 1 (schemas)",
            create(format_1.clone()),
            9..=last_with_schemas,
        ),
        (
            "an update carrying format 1 (schemas)",
            update(format_1.clone()),
            9..=last_with_schemas,
        ),
        // A version 2 config (which can declare moderation) and the generation 1 create (which
        // carries contract groups) exist from protocol version 14
        (
            "a create carrying format 1 with a version 2 config",
            create(format_1_with_config_2.clone()),
            14..=last_with_schemas,
        ),
        (
            "an update carrying format 1 with a version 2 config",
            update(format_1_with_config_2),
            14..=last_with_schemas,
        ),
        (
            "a generation 1 create carrying format 1",
            create_generation_1(format_1),
            14..=last_with_schemas,
        ),
        (
            "a create carrying format 3 (definitions)",
            create(format_3.clone()),
            first_with_definitions..=LATEST_VERSION,
        ),
        (
            "an update carrying format 3 (definitions)",
            update(format_3.clone()),
            first_with_definitions..=LATEST_VERSION,
        ),
        (
            "a generation 1 create carrying format 3 (definitions)",
            create_generation_1(format_3),
            first_with_definitions..=LATEST_VERSION,
        ),
    ];
    for (what, transition, active) in cases {
        assert_eq!(transition.active_version_range(), active, "{what}");
        assert_decoded_exactly_at(what, &transition, active);
    }
}

fn credit_transfer_to(address: PlatformAddress) -> StateTransition {
    StateTransition::IdentityCreditTransferToAddresses(
        IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0 {
                identity_id: Identifier::from([13; 32]),
                recipient_addresses: BTreeMap::from([(address, 1_000_000)]),
                nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: BinaryData::new(vec![0xEE; 65]),
            },
        ),
    )
}

#[test]
fn should_decode_a_transfer_to_a_platform_address_of_a_later_type_only_from_the_types_version() {
    let later_address_types: Vec<_> = PlatformAddress::one_of_each_type()
        .into_iter()
        .filter(|address| {
            address.initial_protocol_version() > ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION
        })
        .collect();
    assert!(
        !later_address_types.is_empty(),
        "dpp has platform address types added after platform addresses started"
    );
    for address in later_address_types {
        assert_decoded_exactly_at(
            &format!("a credit transfer to a {} address", address.type_name()),
            &credit_transfer_to(address),
            address.initial_protocol_version()..=LATEST_VERSION,
        );
    }
}

/// A private document create of version 0 or of version 1 naming `bucket`, of one entry.
fn private_create(bucket: Option<u16>) -> StateTransition {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let transition = match bucket {
        None => PrivateDocumentCreateFromShieldedPoolTransition::V0(
            PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                data_contract_id: Identifier::from([2; 32]),
                document_type_name: "secret".to_string(),
                entries: vec![BinaryData::new(vec![7; 64])],
                actions: vec![action],
                value_balance: 1_000,
                anchor: [8; 32],
                proof: vec![9; 100],
                binding_signature: [10; 64],
            },
        ),
        Some(bucket) => PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets: vec![PrivateDocumentEntriesTarget {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    bucket,
                    entries: vec![BinaryData::new(vec![7; 64])],
                }],
                actions: vec![action],
                value_balance: 1_000,
                anchor: [8; 32],
                proof: vec![9; 100],
                binding_signature: [10; 64],
            },
        ),
    };
    StateTransition::PrivateDocumentCreateFromShieldedPool(transition)
}

// Version 1 of a private document create, which names its targets, did not decode in any build
// before it existed: it decodes from protocol version 16, as a network takes it, and version 0
// decodes at every version, as it did.
#[test]
fn should_decode_a_private_document_create_naming_a_bucket_only_from_its_version() {
    assert_decoded_exactly_at(
        "a private document create of version 1",
        &private_create(Some(3)),
        PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
    );
    assert_decoded_exactly_at(
        "a private document create of version 0",
        &private_create(None),
        INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
    );
}

#[test]
fn should_gate_only_the_nested_claim_to_pool_version_that_states_an_amount() {
    for (amount, start) in [
        (None, INITIAL_PROTOCOL_VERSION),
        (Some(1), TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION),
    ] {
        let claim = TokenClaimToPoolTransition::new(Default::default(), amount);
        let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![BatchedTransition::Token(TokenTransition::ClaimToPool(
                claim,
            ))],
            ..Default::default()
        }));
        assert_decoded_exactly_at("a claim to pool", &batch, start..=LATEST_VERSION);
    }
}

// A fee share item of a batch (the `share` kind) did not decode in earlier binaries, and fee
// shares exist from protocol version 16: a build without `validation` refuses a batch carrying
// one at every version before it too, as a network does, and decodes it from 16.
#[test]
fn should_decode_a_batch_carrying_a_fee_share_item_only_from_protocol_version_16() {
    let base = ShareBaseTransition::V0(ShareBaseTransitionV0 {
        identity_contract_nonce: 3,
        data_contract_id: Identifier::from([2; 32]),
    });
    let items = [
        (
            "a transfer of fee shares",
            ShareTransition::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
                base: base.clone(),
                recipient_id: Identifier::from([4; 32]),
                shares: 5,
            })),
        ),
        (
            "an offer of fee shares for sale",
            ShareTransition::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
                base: base.clone(),
                offer: Some(ContractFeeShareOffer {
                    shares: 5,
                    price_per_share: 7,
                }),
            })),
        ),
        (
            "the withdrawal of an offer of fee shares",
            ShareTransition::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
                base: base.clone(),
                offer: None,
            })),
        ),
        (
            "a purchase of fee shares",
            ShareTransition::Purchase(SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
                base,
                seller_id: Identifier::from([4; 32]),
                shares: 5,
                total_agreed_price: 35,
            })),
        ),
    ];
    for (what, item) in items {
        let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            owner_id: Identifier::from([8; 32]),
            transitions: vec![BatchedTransition::Share(item)],
            user_fee_increase: 0,
            signature_public_key_id: 7,
            signature: BinaryData::new(vec![0xEE; 65]),
        }));
        let active = batch.active_version_range();
        assert_eq!(
            active,
            CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        assert_eq!(*active.start(), 16);
        assert_decoded_exactly_at(what, &batch, active);
    }
}

// The transitions this build does not hold to their active range decode at every version,
// below their range too, as they did before it held any: a format 1 batch (active from 9) and
// a credit transfer to an address of an original type (active from 11).
#[test]
fn should_decode_every_other_transition_at_every_version() {
    let delete =
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: Identifier::from([1; 32]),
                identity_contract_nonce: 3,
                document_type_name: "note".to_string(),
                data_contract_id: Identifier::from([2; 32]),
            }),
        }));
    let format_1_batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([8; 32]),
        transitions: vec![BatchedTransition::Document(delete)],
        user_fee_increase: 0,
        signature_public_key_id: 7,
        signature: BinaryData::new(vec![0xEE; 65]),
    }));
    assert_eq!(format_1_batch.active_version_range(), 9..=LATEST_VERSION);
    assert_decoded_exactly_at(
        "a format 1 batch",
        &format_1_batch,
        INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
    );

    for address in PlatformAddress::one_of_each_type()
        .into_iter()
        .filter(|address| {
            address.initial_protocol_version() == ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION
        })
    {
        let transfer = credit_transfer_to(address);
        assert_eq!(
            transfer.active_version_range(),
            ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        assert_decoded_exactly_at(
            &format!("a credit transfer to a {} address", address.type_name()),
            &transfer,
            INITIAL_PROTOCOL_VERSION..=LATEST_VERSION,
        );
    }
}
