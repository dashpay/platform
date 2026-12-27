//! The content of state transitions taken from networks, or frozen from earlier releases,
//! decodes from the bytes its signatures are made over and encodes back to them.

// Shared fixtures: this test reads only some of what they hold.
#[allow(dead_code)]
#[path = "fixtures/contract_corpus/mod.rs"]
mod contract_corpus;
#[allow(dead_code)]
#[path = "fixtures/historical_hashes/vectors.rs"]
mod vectors;

use contract_corpus::{contracts, CorpusContract, Network};
use dpp::data_contract::serialized_version::{
    DataContractInSerializationFormat, StoredContractAsDefinitions,
};
use dpp::data_contract::DataContract;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::platform_value::string_encoding::{decode, Encoding};
use dpp::platform_value::BinaryData;
use dpp::serialization::{PlatformDeserializableUntrusted, Signable, SignableContent};
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0, DataContractCreateTransitionV1,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::{
    decode_state_transition_content_untrusted_in_version, StateTransition, StateTransitionSignable,
};
use dpp::version::PlatformVersion;

/// Mainnet state transition 6CDCC15AC4EC68DBB414EE0DA692DFE363A996A0F285423BEFC3A29F87948A0D,
/// an identity create with a chain asset lock proof, as it was broadcast.
const MAINNET_IDENTITY_CREATE_BASE64: &str = "AwADAAAAAAAAACEDeLqSkwVyfHvYThgegiZUvPu0+dU4kyd3PJKigGLC1spBH+wrzjjA/ZGZdQmUzpQyOiC3GyP2eBp8ga9cNlnIOkptMzAtfXPA2daH3xTqt25JQ+fZ6UKB3ypzTK3fOXaAATgAAQAAAgAAIQPoVeBC6iyS0jFV0Dly5WV0SEl6uDciQqqi4EATeUJutEEfAd6+/HbUM4FLS6+lNc6AH8vaD9lViiYny4GPsl/AlBxdr0WjJxxU/B0cNVH8kRMo+W6a+1iSN+NZS7MTyzmTHwACAAEDAAAhA6S0TKbm1a/xyrYMG+Y2odspJ1roL1TcoK9h552yE1VCQSA+KpHiQ8lDBseXI/1ZCMxEvu0qopdjDojaQ4FzaZMgUGfPBeXSfMbQGksLMNseKRBLob/g0DHJWqZAxSDOuAwZAfwAIQxGIDIHY9cjWxS0tJupeJuKMZwzFKmLxkU3NmqFTcFscilVAABBH9R3vwbfA3q5XJG4m4z87OAA1uG8wup915wGGKAxdEObXPSqIvPBWrHlGTf/Uymanc2cDH1uKdsniJyoORwauPBIqlz61/Kf9HDnubX4GoHRYdnb4WzE+Tdh+L39a2dN2A==";

/// Decodes `content` at `platform_version` and requires it to encode back to the same bytes.
fn assert_content_round_trips(origin: &str, content: &[u8], platform_version: &PlatformVersion) {
    let decoded: StateTransitionSignable<'static> =
        decode_state_transition_content_untrusted_in_version(content, platform_version)
            .unwrap_or_else(|error| panic!("{origin}: content does not decode: {error}"));
    assert_eq!(
        decoded
            .signable_content_bytes()
            .unwrap_or_else(|error| panic!("{origin}: content does not encode: {error}")),
        content,
        "{origin}: content encodes to other bytes than it was decoded from"
    );
}

/// Decodes `serialized`, a transition as it was broadcast, takes its signable bytes, and
/// requires them to round-trip as content.
fn assert_broadcast_transition_round_trips(origin: &str, serialized: &[u8]) -> Vec<u8> {
    let transition = StateTransition::deserialize_from_bytes_untrusted_exact(serialized)
        .unwrap_or_else(|error| panic!("{origin}: does not decode: {error}"));
    let content = transition
        .signable_bytes()
        .unwrap_or_else(|error| panic!("{origin}: no signable bytes: {error}"));
    assert_content_round_trips(origin, &content, PlatformVersion::latest());
    content
}

#[test]
fn should_round_trip_the_content_of_a_mainnet_identity_create() {
    let serialized =
        decode(MAINNET_IDENTITY_CREATE_BASE64, Encoding::Base64).expect("base64 decodes");
    let content = assert_broadcast_transition_round_trips("mainnet identity create", &serialized);
    // The content leaves out the signature and the identity id, which is derived; the
    // serialized transition holds the signature.
    assert!(content.len() < serialized.len());
}

#[test]
fn should_round_trip_the_frozen_content_of_a_historical_address_transfer() {
    let serialized = hex::decode(vectors::TRANSFER_SERIALIZED).expect("hex");
    let content = assert_broadcast_transition_round_trips("historical transfer", &serialized);
    assert_eq!(hex::encode(content), vectors::TRANSFER_SIGNABLE);
}

#[test]
fn should_round_trip_the_frozen_content_of_a_historical_dashpay_batch() {
    let serialized = hex::decode(vectors::DASHPAY_SERIALIZED).expect("hex");
    let content = assert_broadcast_transition_round_trips("historical dashpay batch", &serialized);
    assert_eq!(hex::encode(content), vectors::DASHPAY_SIGNABLE);
}

/// The frozen signable bytes round-trip as content on their own, without the transition
/// they were taken from.
#[test]
fn should_round_trip_frozen_signable_bytes_as_content() {
    for (origin, frozen) in [
        ("historical transfer", vectors::TRANSFER_SIGNABLE),
        ("historical dashpay batch", vectors::DASHPAY_SIGNABLE),
    ] {
        let content = hex::decode(frozen).expect("hex");
        assert_content_round_trips(origin, &content, PlatformVersion::latest());
    }
}

/// The formats a corpus contract is carried in: as the network served it, and as the typed
/// definitions protocol version 16 rewrites a stored contract to.
fn carried_formats(
    contract: &CorpusContract,
) -> Vec<(&'static str, DataContractInSerializationFormat)> {
    let origin = format!("{:?} contract {}", contract.network, contract.id);
    let decode_format = |bytes: &[u8]| {
        let (format, consumed) = dpp::bincode::decode_from_slice_untrusted::<
            DataContractInSerializationFormat,
            _,
        >(bytes, PLATFORM_BINCODE_CONFIG)
        .unwrap_or_else(|error| panic!("{origin} does not decode: {error}"));
        assert_eq!(consumed, bytes.len(), "{origin}");
        format
    };
    let served = decode_format(&contract.bytes);
    let definitions =
        match DataContract::stored_bytes_as_definitions(&contract.bytes, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("{origin} is not rewritten as definitions: {error}"))
        {
            StoredContractAsDefinitions::Rewritten(bytes) => decode_format(&bytes),
            outcome => panic!("{origin} is not rewritten as definitions: {outcome:?}"),
        };
    assert!(
        matches!(definitions, DataContractInSerializationFormat::V3(_)),
        "{origin}"
    );
    vec![("served", served), ("definitions", definitions)]
}

/// Every data contract registered on mainnet and testnet (the contract corpus), carried by a
/// contract create of both generations and by a contract update, in the format the network
/// served it and as typed definitions: the content of each round-trips.
#[test]
fn should_round_trip_the_content_of_contract_transitions_carrying_every_corpus_contract() {
    let platform_version = PlatformVersion::latest();
    let corpus = contracts();
    let mut round_trips = 0;
    for contract in &corpus {
        for (form, format) in carried_formats(contract) {
            let origin = format!("{:?} contract {} ({form})", contract.network, contract.id);
            let transitions: [(&str, StateTransition); 3] = [
                (
                    "create V0",
                    DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                        data_contract: format.clone(),
                        identity_nonce: 1,
                        user_fee_increase: 0,
                        signature_public_key_id: 1,
                        signature: BinaryData::new(vec![0x1f; 65]),
                    })
                    .into(),
                ),
                (
                    "create V1",
                    DataContractCreateTransition::V1(DataContractCreateTransitionV1 {
                        data_contract: format.clone(),
                        identity_nonce: 1,
                        contract_group: None,
                        contract_group_memberships: vec![],
                        user_fee_increase: 0,
                        signature_public_key_id: 1,
                        signature: BinaryData::new(vec![0x1f; 65]),
                    })
                    .into(),
                ),
                (
                    "update V0",
                    DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
                        identity_contract_nonce: 2,
                        data_contract: format,
                        user_fee_increase: 0,
                        signature_public_key_id: 1,
                        signature: BinaryData::new(vec![0x1f; 65]),
                    })
                    .into(),
                ),
            ];
            for (kind, transition) in transitions {
                let origin = format!("{origin} in a {kind}");
                let content = transition
                    .signable_bytes()
                    .unwrap_or_else(|error| panic!("{origin}: no signable bytes: {error}"));
                assert_content_round_trips(&origin, &content, platform_version);
                round_trips += 1;
            }
        }
    }
    let count = |network| corpus.iter().filter(|c| c.network == network).count();
    assert_eq!(count(Network::Mainnet), 55);
    assert_eq!(count(Network::Testnet), 694);
    assert_eq!(round_trips, (55 + 694) * 2 * 3);
}
