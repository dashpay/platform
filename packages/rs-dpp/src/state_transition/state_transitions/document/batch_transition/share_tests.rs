//! The fee share item of a batch (`BatchedTransition::Share`): its bytes, that it moves no
//! other encoding, where it is active, and the rules a batch carrying one is held to.

use crate::address_funds::AddressWitness;
use crate::bls::native_bls::NativeBlsModule;
use crate::consensus::basic::BasicError;
use crate::consensus::codes::ErrorWithCode;
use crate::consensus::ConsensusError;
use crate::data_contract::config::fee_shares::CONTRACT_FEE_SHARES_FEATURE_NAME;
use crate::identity::identity_public_key::contract_bounds::{
    BatchedTransitionBoundsCheck, ContractBounds,
};
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_delete_transition::json_convertible_tests as delete_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use crate::state_transition::batch_transition::batched_transition::share_transition::{
    ShareTransition, ShareTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::token_burn_transition::json_convertible_tests as burn_fixtures;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef,
};
use crate::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use crate::state_transition::batch_transition::TokenClaimToPoolTransition;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::split_form::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, StateTransitionForm,
};
use crate::state_transition::{
    GetDataContractSecurityLevelRequirementFn, StateTransition, StateTransitionIdentitySigned,
    StateTransitionLike, StateTransitionSigningOptions,
};
use crate::ProtocolError;
use assert_matches::assert_matches;
use async_trait::async_trait;
use dashcore::Network;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{BinaryData, Identifier};
use platform_version::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;
use platform_version::version::{PlatformVersion, LATEST_VERSION};

const OWNER: [u8; 32] = [0x11; 32];
const CONTRACT: [u8; 32] = [0xa1; 32];
const RECIPIENT: [u8; 32] = [0xc3; 32];

fn transfer(nonce: u64, recipient: [u8; 32], shares: u32) -> ShareTransition {
    ShareTransition::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
        base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: nonce,
            data_contract_id: Identifier::new(CONTRACT),
        }),
        recipient_id: Identifier::new(recipient),
        shares,
    }))
}

fn batch_of(transitions: Vec<BatchedTransition>) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::new(OWNER),
        transitions,
        user_fee_increase: 0,
        signature_public_key_id: 7,
        signature: BinaryData::new(vec![0x55; 65]),
    })
}

fn share_batch(shares: u32) -> StateTransition {
    batch_of(vec![BatchedTransition::Share(transfer(
        14, RECIPIENT, shares,
    ))])
    .into()
}

fn encode<T: bincode::Encode>(value: &T) -> Vec<u8> {
    bincode::encode_to_vec(value, PLATFORM_BINCODE_CONFIG).expect("expected to encode")
}

/// The bytes of a transfer of 250,000 shares with nonce 14, written out field by field.
fn share_transfer_bytes() -> Vec<u8> {
    let mut bytes = vec![
        0x00, // ShareTransition::Transfer
        0x00, // ShareTransferTransition::V0
        0x00, // ShareBaseTransition::V0
        0x0e, // identity contract nonce 14
    ];
    bytes.extend([0xa1; 32]); // contract id
    bytes.extend([0xc3; 32]); // recipient id
    bytes.extend([0xfc, 0x00, 0x03, 0xd0, 0x90]); // 250,000 shares, a 32 bit varint
    bytes
}

#[test]
fn should_pin_the_bytes_of_a_share_transfer_item() {
    let item = BatchedTransition::Share(transfer(14, RECIPIENT, 250_000));
    let mut expected = vec![0x02]; // BatchedTransition::Share, the third kind
    expected.extend(share_transfer_bytes());
    assert_eq!(encode(&item), expected);
    assert_eq!(expected.len(), 74);

    let (decoded, read): (BatchedTransition, usize) =
        bincode::decode_from_slice(&expected, PLATFORM_BINCODE_CONFIG).expect("expected to decode");
    assert_eq!(decoded, item);
    assert_eq!(read, expected.len());
}

#[test]
fn should_pin_the_bytes_of_a_batch_carrying_a_share_transfer() {
    let transition = share_batch(250_000);
    let mut expected = vec![
        0x02, // StateTransition::Batch
        0x01, // BatchTransition::V1
    ];
    expected.extend(OWNER);
    expected.push(0x01); // one item
    expected.push(0x02); // BatchedTransition::Share
    expected.extend(share_transfer_bytes());
    expected.push(0x00); // user fee increase
    expected.push(0x07); // signature public key id
    expected.push(65); // signature length
    expected.extend([0x55; 65]);

    assert_eq!(
        transition
            .serialize_to_bytes()
            .expect("expected to serialize"),
        expected
    );
    assert_eq!(
        StateTransition::deserialize_from_bytes_untrusted(&expected)
            .expect("expected to deserialize"),
        transition
    );
}

/// The new kind is appended: a document item still starts with 0 and a token item with 1,
/// each followed by exactly the bytes of the transition it wraps, which this change does not
/// touch.
#[test]
fn should_leave_the_bytes_of_document_and_token_items_unchanged() {
    let document = DocumentTransition::Delete(delete_fixtures::fixture());
    let token = TokenTransition::Burn(burn_fixtures::fixture());

    let mut expected_document = vec![0x00];
    expected_document.extend(encode(&document));
    assert_eq!(
        encode(&BatchedTransition::Document(document.clone())),
        expected_document
    );

    let mut expected_token = vec![0x01];
    expected_token.extend(encode(&token));
    assert_eq!(
        encode(&BatchedTransition::Token(token.clone())),
        expected_token
    );

    // And a batch of both, with and without a share item after them: the share item adds
    // its own bytes after theirs and changes none before it.
    let without = batch_of(vec![
        BatchedTransition::Document(document.clone()),
        BatchedTransition::Token(token.clone()),
    ]);
    let with = batch_of(vec![
        BatchedTransition::Document(document),
        BatchedTransition::Token(token),
        BatchedTransition::Share(transfer(14, RECIPIENT, 250_000)),
    ]);
    let without = StateTransition::from(without)
        .serialize_to_bytes()
        .expect("expected to serialize");
    let with = StateTransition::from(with)
        .serialize_to_bytes()
        .expect("expected to serialize");
    // StateTransition tag, batch version, owner id, then the item count
    let items_at = 2 + 32;
    assert_eq!(without[..items_at], with[..items_at]);
    assert_eq!((without[items_at], with[items_at]), (2, 3));
    let items_len = expected_document.len() + expected_token.len();
    assert_eq!(
        without[items_at + 1..items_at + 1 + items_len],
        with[items_at + 1..items_at + 1 + items_len]
    );
    assert_eq!(
        with[items_at + 1 + items_len..items_at + 1 + items_len + 74],
        {
            let mut share = vec![0x02];
            share.extend(share_transfer_bytes());
            share
        }
    );
}

/// Fee shares exist from protocol version 16. A batch carrying a share item decodes under no
/// earlier version: each of 1 to 15 refuses it as not active, naming the version to reach,
/// which is what software that cannot decode the item at all amounts to. Protocol version 16
/// decodes it, and a mock version that does not select fee shares refuses it too.
#[test]
fn should_refuse_a_batch_carrying_a_share_item_as_not_active_before_protocol_version_16() {
    let transition = share_batch(250_000);
    assert_eq!(CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION, 16);
    assert_eq!(
        transition.active_version_range(),
        CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
    );
    let bytes = transition
        .serialize_to_bytes()
        .expect("expected to serialize");

    for protocol_version in 1..CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION {
        let platform_version = PlatformVersion::get(protocol_version).expect("known version");
        for decoded in [
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, platform_version),
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &bytes,
                platform_version,
            ),
        ] {
            let Err(ProtocolError::StateTransitionError(
                StateTransitionError::StateTransitionIsNotActiveError {
                    state_transition_type,
                    active_version_range,
                    current_protocol_version,
                },
            )) = decoded
            else {
                panic!("protocol version {protocol_version}: {decoded:?}");
            };
            assert_eq!(current_protocol_version, protocol_version);
            assert_eq!(state_transition_type, transition.name());
            assert_eq!(
                active_version_range,
                CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
            );
        }
    }

    for protocol_version in CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION {
        let platform_version = PlatformVersion::get(protocol_version).expect("known version");
        for decoded in [
            StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, platform_version),
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &bytes,
                platform_version,
            ),
        ] {
            assert_eq!(
                decoded.expect("a version from 16 decodes the batch"),
                transition,
                "protocol version {protocol_version}"
            );
        }
    }

    // A mock version is not bound by the range, and this one, built on protocol version 15,
    // does not select fee shares
    let decoded =
        StateTransition::deserialize_from_bytes_untrusted_in_version(&bytes, &TEST_PLATFORM_V4);
    assert_matches!(
        decoded,
        Err(ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError { state_transition_type, .. }
        )) if state_transition_type == CONTRACT_FEE_SHARES_FEATURE_NAME
    );

    // A batch without a share item is active where it always was
    let other: StateTransition = batch_of(vec![BatchedTransition::Token(TokenTransition::Burn(
        burn_fixtures::fixture(),
    ))])
    .into();
    assert_eq!(other.active_version_range(), 9..=LATEST_VERSION);
}

#[test]
fn should_name_a_batch_by_its_share_transfer() {
    assert_eq!(share_batch(1).name(), "DocumentsBatch([ShareTransfer])");
}

/// A lone transfer of fee shares takes the keys a lone token transfer takes: an
/// AUTHENTICATION key, or a TRANSFER key, which must be CRITICAL. Beside any other item only
/// AUTHENTICATION signs.
#[test]
fn should_take_the_keys_of_a_token_transfer() {
    let StateTransition::Batch(BatchTransition::V1(lone)) = share_batch(1) else {
        panic!("expected a version 1 batch");
    };
    assert_eq!(
        lone.purpose_requirement(),
        vec![Purpose::AUTHENTICATION, Purpose::TRANSFER]
    );
    assert_eq!(
        lone.security_level_requirement(Purpose::TRANSFER),
        vec![SecurityLevel::CRITICAL]
    );

    let BatchTransition::V1(two) = batch_of(vec![
        BatchedTransition::Share(transfer(1, RECIPIENT, 1)),
        BatchedTransition::Share(transfer(2, RECIPIENT, 1)),
    ]) else {
        panic!("expected a version 1 batch");
    };
    assert_eq!(two.purpose_requirement(), vec![Purpose::AUTHENTICATION]);
}

#[derive(Debug)]
struct TestSigner([u8; 32]);

#[async_trait]
impl Signer<IdentityPublicKey> for TestSigner {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(dashcore::signer::sign(data, &self.0)?.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("a batch takes one identity signature")
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// Every way of signing takes the keys the network takes for a lone transfer, a CRITICAL
/// AUTHENTICATION or TRANSFER key, and refuses the keys the network refuses: a weaker key, and
/// a TRANSFER key for a batch of more than the one transfer.
#[tokio::test]
async fn should_sign_a_lone_transfer_with_the_keys_the_network_takes() {
    const PRIVATE_KEY: [u8; 32] = [3; 32];
    let key = |purpose, security_level| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 9,
            purpose,
            security_level,
            key_type: KeyType::ECDSA_SECP256K1,
            data: KeyType::ECDSA_SECP256K1
                .public_key_data_from_private_key_slice(&PRIVATE_KEY, Network::Testnet)
                .expect("expected a public key")
                .into(),
            ..Default::default()
        }
        .into()
    };
    let signer = TestSigner(PRIVATE_KEY);
    let requirement = None::<GetDataContractSecurityLevelRequirementFn>;
    let options = StateTransitionSigningOptions::default();
    let two: StateTransition = batch_of(vec![
        BatchedTransition::Share(transfer(1, RECIPIENT, 1)),
        BatchedTransition::Share(transfer(2, RECIPIENT, 1)),
    ])
    .into();

    for (unsigned, purpose, security_level, taken) in [
        (
            share_batch(1),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            true,
        ),
        (
            share_batch(1),
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            true,
        ),
        (
            share_batch(1),
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            false,
        ),
        (two, Purpose::TRANSFER, SecurityLevel::CRITICAL, false),
    ] {
        let key = key(purpose, security_level);
        let case = format!("{} {purpose:?} {security_level:?}", unsigned.name());

        let mut external = unsigned.clone();
        let result = external.sign_external(&key, &signer, requirement).await;
        assert_eq!(result.is_ok(), taken, "external, {case}: {result:?}");

        let mut external_split = unsigned.clone();
        let result = external_split
            .sign_external_split(
                &key,
                &signer,
                requirement,
                options,
                PlatformVersion::latest(),
            )
            .await;
        assert_eq!(result.is_ok(), taken, "external split, {case}: {result:?}");

        let mut split = unsigned.clone();
        let result = split.sign_by_private_key_split(
            &key,
            &PRIVATE_KEY,
            requirement,
            options,
            PlatformVersion::latest(),
        );
        assert_eq!(result.is_ok(), taken, "split, {case}: {result:?}");

        let mut with_key = unsigned.clone();
        let result = with_key.sign(&key, &PRIVATE_KEY, &NativeBlsModule);
        assert_eq!(result.is_ok(), taken, "with the key, {case}: {result:?}");
    }
}

/// A batch is active only where every item of it is, so a share item keeps its own range
/// whatever stands beside it, in either order.
#[test]
fn should_keep_the_range_of_a_share_item_beside_any_other_item() {
    let share = BatchedTransition::Share(transfer(2, RECIPIENT, 1));
    let alone = share_batch(1).active_version_range();
    for other in [
        BatchedTransition::Token(TokenTransition::ClaimToPool(
            TokenClaimToPoolTransition::V1(Default::default()),
        )),
        BatchedTransition::Token(TokenTransition::Burn(burn_fixtures::fixture())),
        BatchedTransition::Document(DocumentTransition::Delete(delete_fixtures::fixture())),
    ] {
        for items in [
            vec![share.clone(), other.clone()],
            vec![other.clone(), share.clone()],
        ] {
            let transition: StateTransition = batch_of(items).into();
            assert_eq!(transition.active_version_range(), alone, "{other:?}");
        }
    }
}

/// A key bound to the whole contract covers a fee share item of it; a key bound to another
/// contract, to a document type or to a contract group covers none.
#[test]
fn should_cover_a_share_item_only_with_a_key_bound_to_its_whole_contract() {
    let item = transfer(1, RECIPIENT, 1);
    let member = BatchedTransitionRef::Share(&item);
    let check = |bounds: ContractBounds| bounds.check_batched_transition(member);

    assert_eq!(
        check(ContractBounds::SingleContract {
            id: Identifier::new(CONTRACT)
        }),
        BatchedTransitionBoundsCheck::Allowed
    );
    assert_eq!(
        check(ContractBounds::SingleContract {
            id: Identifier::new([9; 32])
        }),
        BatchedTransitionBoundsCheck::Denied
    );
    assert_eq!(
        check(ContractBounds::SingleContractDocumentType {
            id: Identifier::new(CONTRACT),
            document_type_name: "note".to_string(),
        }),
        BatchedTransitionBoundsCheck::Denied
    );
    assert_eq!(
        check(ContractBounds::ContractGroup {
            id: Identifier::new([8; 32])
        }),
        BatchedTransitionBoundsCheck::Denied
    );
}

#[test]
fn should_answer_for_a_share_item_as_for_the_other_kinds() {
    let mut item = BatchedTransition::Share(transfer(14, RECIPIENT, 5));
    let member = item.borrow_as_ref();
    assert_eq!(member.identity_contract_nonce(), 14);
    assert_eq!(member.data_contract_id(), Identifier::new(CONTRACT));
    assert_eq!(member.shielded_actions(), None);
    assert_eq!(member.to_owned_transition(), item);

    item.set_identity_contract_nonce(15);
    assert_eq!(item.borrow_as_ref().identity_contract_nonce(), 15);

    let BatchedTransition::Share(share) = &item else {
        panic!("expected a share item");
    };
    assert_eq!(share.action_name(), "transfer");

    let batch = batch_of(vec![item.clone()]);
    assert_eq!(batch.transitions_len(), 1);
    assert_eq!(batch.first_transition(), Some(item.borrow_as_ref()));
    let BatchTransition::V1(v1) = &batch else {
        panic!("expected a version 1 batch");
    };
    // A share item writes no document
    assert!(v1.modified_data_ids().is_empty());
    // Its replay key is the signer, the contract and the nonce, as for every item
    let identifiers = v1.unique_identifiers();
    assert_eq!(identifiers.len(), 1);
    assert!(identifiers[0].ends_with("-f"), "{identifiers:?}");
}

#[test]
fn should_only_expose_a_scalar_nonce_for_a_single_share_transfer() {
    let first = BatchedTransition::Share(transfer(1, RECIPIENT, 5));
    let mut single = batch_of(vec![first.clone()]);
    assert_eq!(single.identity_contract_nonce(), Some(1));
    single.try_set_identity_contract_nonce(42).unwrap();
    assert_eq!(single.identity_contract_nonce(), Some(42));

    let mut batch = batch_of(vec![
        first,
        BatchedTransition::Share(transfer(2, RECIPIENT, 5)),
    ]);
    let original = batch.clone();
    assert_eq!(batch.identity_contract_nonce(), None);
    assert!(batch.try_set_identity_contract_nonce(42).is_err());
    assert_eq!(batch, original);
}

#[test]
fn should_hold_a_batch_to_the_rules_of_its_share_items() {
    let valid = batch_of(vec![BatchedTransition::Share(transfer(1, RECIPIENT, 5))]);
    assert!(valid
        .validate_base_structure(PlatformVersion::latest())
        .expect("expected the structure to be judged")
        .is_valid());

    let cases: [(ShareTransition, u32); 4] = [
        // No shares
        (transfer(1, RECIPIENT, 0), 10907),
        // More than a contract can have
        (transfer(1, RECIPIENT, 1_000_001), 10907),
        // To the signer
        (transfer(1, OWNER, 5), 10908),
        // A nonce that does not fit in 40 bits
        (transfer(1 << 40, RECIPIENT, 5), 10414),
    ];
    for (item, code) in cases {
        let result = batch_of(vec![BatchedTransition::Share(item)])
            .validate_base_structure(PlatformVersion::latest())
            .expect("expected the structure to be judged");
        let codes: Vec<u32> = result.errors.iter().map(|error| error.code()).collect();
        assert_eq!(codes, vec![code]);
    }
}

/// A batch that did not come through the decoder is refused by its structure rules wherever
/// fee shares are not selected, which is every protocol version before 16, with the same
/// error decoding gives.
#[test]
fn should_refuse_a_share_item_as_not_active_in_the_structure_rules_before_protocol_version_16() {
    let batch = batch_of(vec![BatchedTransition::Share(transfer(1, RECIPIENT, 5))]);
    // The batch's structure rules exist from protocol version 9
    for protocol_version in 9..CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION {
        let platform_version = PlatformVersion::get(protocol_version).expect("known version");
        let result = batch
            .validate_base_structure(platform_version)
            .expect("expected the structure to be judged");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))]
                if error.state_transition_type() == CONTRACT_FEE_SHARES_FEATURE_NAME
                    && error.required_protocol_version() == 16,
            "protocol version {protocol_version}"
        );
    }
}

/// The split form carries a share item whole, as it carries every item without a witness of
/// its own, and gives the same transition back.
#[test]
fn should_carry_a_share_item_through_the_split_form() {
    let transition = share_batch(250_000);
    let raw = RawStateTransition::split(&transition, None, PlatformVersion::latest())
        .expect("expected to split the batch");
    assert_eq!(raw.form(), StateTransitionForm::Split);
    let DecodedStateTransition::Split(SplitStateTransition::V0(decoded)) = raw
        .decode(None, PlatformVersion::latest())
        .expect("expected to decode the split batch")
    else {
        panic!("expected the split form");
    };
    assert_eq!(decoded.transition, transition);

    // And a version whose tables do not select fee shares refuses it in this form too. No
    // protocol version has the split form without fee shares, so this one is made for it.
    let mut not_selecting = PlatformVersion::latest().clone();
    not_selecting
        .dpp
        .contract_versions
        .methods
        .validate_fee_shares = None;
    assert_matches!(
        raw.decode(None, &not_selecting),
        Err(ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError { state_transition_type, .. }
        )) if state_transition_type == CONTRACT_FEE_SHARES_FEATURE_NAME
    );
}
