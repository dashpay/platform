//! The two fee share items that sell shares, `setPrice` and `purchase`: their bytes, that they
//! move no other encoding, where they are active, the keys that sign them and the rules a
//! batch carrying one is held to.

use crate::address_funds::AddressWitness;
use crate::bls::native_bls::NativeBlsModule;
use crate::consensus::basic::BasicError;
use crate::consensus::codes::ErrorWithCode;
use crate::consensus::ConsensusError;
use crate::data_contract::config::fee_shares::{
    ContractFeeShareOffer, CONTRACT_FEE_SHARES_FEATURE_NAME,
};
use crate::identity::identity_public_key::contract_bounds::{
    BatchedTransitionBoundsCheck, ContractBounds,
};
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use crate::state_transition::batch_transition::batched_transition::share_transition::{
    ShareTransition, ShareTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef,
};
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use crate::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_purchase_transition::{
    SharePurchaseTransition, SharePurchaseTransitionV0,
};
use crate::state_transition::batch_transition::share_set_price_transition::{
    ShareSetPriceTransition, ShareSetPriceTransitionV0,
};
use crate::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::split_form::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, StateTransitionForm,
};
use crate::state_transition::{
    GetDataContractSecurityLevelRequirementFn, StateTransition, StateTransitionIdentitySigned,
    StateTransitionLike, StateTransitionSigningOptions,
};
use crate::voting::emergency_switch::EmergencySwitch;
use crate::ProtocolError;
use assert_matches::assert_matches;
use async_trait::async_trait;
use dashcore::Network;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{BinaryData, Identifier};
use platform_version::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;
use platform_version::version::{PlatformVersion, LATEST_VERSION};
use std::collections::BTreeSet;

const OWNER: [u8; 32] = [0x11; 32];
const CONTRACT: [u8; 32] = [0xa1; 32];
const SELLER: [u8; 32] = [0xd4; 32];

fn base(nonce: u64) -> ShareBaseTransition {
    ShareBaseTransition::V0(ShareBaseTransitionV0 {
        identity_contract_nonce: nonce,
        data_contract_id: Identifier::new(CONTRACT),
    })
}

fn set_price(nonce: u64, offer: Option<(u32, u64)>) -> ShareTransition {
    ShareTransition::SetPrice(ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
        base: base(nonce),
        offer: offer.map(|(shares, price_per_share)| ContractFeeShareOffer {
            shares,
            price_per_share,
        }),
    }))
}

fn purchase(nonce: u64, seller: [u8; 32], shares: u32, total_agreed_price: u64) -> ShareTransition {
    ShareTransition::Purchase(SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
        base: base(nonce),
        seller_id: Identifier::new(seller),
        shares,
        total_agreed_price,
    }))
}

fn transfer(nonce: u64) -> ShareTransition {
    ShareTransition::Transfer(ShareTransferTransition::V0(ShareTransferTransitionV0 {
        base: base(nonce),
        recipient_id: Identifier::new(SELLER),
        shares: 1,
    }))
}

fn batch_of(transitions: Vec<ShareTransition>) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::new(OWNER),
        transitions: transitions
            .into_iter()
            .map(BatchedTransition::Share)
            .collect(),
        user_fee_increase: 0,
        signature_public_key_id: 7,
        signature: BinaryData::new(vec![0x55; 65]),
    })
}

/// The three items of the sale: an offer, its withdrawal and a purchase.
fn sale_items() -> [ShareTransition; 3] {
    [
        set_price(15, Some((250_000, 1_000))),
        set_price(15, None),
        purchase(16, SELLER, 250_000, 60_000_000),
    ]
}

fn encode<T: bincode::Encode>(value: &T) -> Vec<u8> {
    bincode::encode_to_vec(value, PLATFORM_BINCODE_CONFIG).expect("expected to encode")
}

/// The bytes of each item, written out field by field: the kind `02`, then the action, `01`
/// for `setPrice` and `02` for `purchase`, appended after the transfer's `00`.
#[test]
fn should_pin_the_bytes_of_the_sale_items() {
    let mut offer = vec![
        0x02, // BatchedTransition::Share, the third kind
        0x01, // ShareTransition::SetPrice
        0x00, // ShareSetPriceTransition::V0
        0x00, // ShareBaseTransition::V0
        0x0f, // identity contract nonce 15
    ];
    offer.extend([0xa1; 32]); // contract id
    let mut withdrawal = offer.clone();
    offer.push(0x01); // an offer
    offer.extend([0xfc, 0x00, 0x03, 0xd0, 0x90]); // 250,000 shares, a 32 bit varint
    offer.extend([0xfb, 0x03, 0xe8]); // 1,000 credits a share, a 16 bit varint
    withdrawal.push(0x00); // no offer: a withdrawal

    let mut bought = vec![
        0x02, // BatchedTransition::Share
        0x02, // ShareTransition::Purchase
        0x00, // SharePurchaseTransition::V0
        0x00, // ShareBaseTransition::V0
        0x10, // identity contract nonce 16
    ];
    bought.extend([0xa1; 32]); // contract id
    bought.extend([0xd4; 32]); // seller id
    bought.extend([0xfc, 0x00, 0x03, 0xd0, 0x90]); // 250,000 shares
    bought.extend([0xfc, 0x03, 0x93, 0x87, 0x00]); // 60,000,000 credits agreed to

    for ((item, expected), length) in sale_items()
        .into_iter()
        .zip([offer, withdrawal, bought])
        .zip([46, 38, 79])
    {
        let item = BatchedTransition::Share(item);
        assert_eq!(encode(&item), expected, "{item}");
        assert_eq!(expected.len(), length, "{item}");
        let (decoded, read): (BatchedTransition, usize) =
            bincode::decode_from_slice(&expected, PLATFORM_BINCODE_CONFIG)
                .expect("expected to decode");
        assert_eq!(decoded, item);
        assert_eq!(read, expected.len());

        // And inside a whole batch
        let BatchedTransition::Share(share) = item else {
            unreachable!()
        };
        let transition: StateTransition = batch_of(vec![share]).into();
        let mut batch = vec![
            0x02, // StateTransition::Batch
            0x01, // BatchTransition::V1
        ];
        batch.extend(OWNER);
        batch.push(0x01); // one item
        batch.extend(&expected);
        batch.push(0x00); // user fee increase
        batch.push(0x07); // signature public key id
        batch.push(65); // signature length
        batch.extend([0x55; 65]);
        assert_eq!(
            transition
                .serialize_to_bytes()
                .expect("expected to serialize"),
            batch
        );
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted(&batch)
                .expect("expected to deserialize"),
            transition
        );
    }
}

/// The two actions are appended: a transfer still starts with `02 00`, followed by exactly the
/// bytes it had.
#[test]
fn should_leave_the_bytes_of_a_transfer_unchanged() {
    let mut expected = vec![
        0x02, // BatchedTransition::Share
        0x00, // ShareTransition::Transfer
        0x00, // ShareTransferTransition::V0
        0x00, // ShareBaseTransition::V0
        0x0e, // identity contract nonce 14
    ];
    expected.extend([0xa1; 32]); // contract id
    expected.extend([0xd4; 32]); // recipient id
    expected.push(0x01); // 1 share
    assert_eq!(encode(&BatchedTransition::Share(transfer(14))), expected);
}

/// Fee shares exist from protocol version 16, so a batch carrying a `setPrice` or a purchase
/// decodes under no earlier version, and under 16.
#[test]
fn should_refuse_a_batch_carrying_a_sale_item_as_not_active_before_protocol_version_16() {
    assert_eq!(CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION, 16);
    for item in sale_items() {
        let transition: StateTransition = batch_of(vec![item]).into();
        assert_eq!(
            transition.active_version_range(),
            CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION..=LATEST_VERSION
        );
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        for protocol_version in 1..=LATEST_VERSION {
            let platform_version = PlatformVersion::get(protocol_version).expect("known version");
            for decoded in [
                StateTransition::deserialize_from_bytes_untrusted_in_version(
                    &bytes,
                    platform_version,
                ),
                StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                    &bytes,
                    platform_version,
                ),
            ] {
                if protocol_version >= CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION {
                    assert_eq!(
                        decoded.expect("a version from 16 decodes the batch"),
                        transition,
                        "protocol version {protocol_version}"
                    );
                    continue;
                }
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
                assert!(!active_version_range.contains(&protocol_version));
            }
        }

        // A mock version is not bound by the range, and this one, built on protocol version
        // 15, does not select fee shares
        assert_matches!(
            StateTransition::deserialize_from_bytes_untrusted_in_version(
                &bytes,
                &TEST_PLATFORM_V4
            ),
            Err(ProtocolError::StateTransitionError(
                StateTransitionError::StateTransitionIsNotActiveError { state_transition_type, .. }
            )) if state_transition_type == CONTRACT_FEE_SHARES_FEATURE_NAME
        );

        // And its structure rules refuse it before protocol version 16, for a batch that did
        // not come through the decoder (the batch's structure rules exist from 9)
        let StateTransition::Batch(batch) = &transition else {
            unreachable!()
        };
        for protocol_version in 9..CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION {
            let platform_version = PlatformVersion::get(protocol_version).expect("known version");
            let result = batch
                .validate_base_structure(platform_version)
                .expect("expected the structure to be judged");
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))]
                    if error.state_transition_type() == CONTRACT_FEE_SHARES_FEATURE_NAME,
                "protocol version {protocol_version}"
            );
        }
    }
}

#[test]
fn should_name_a_batch_by_its_sale_item() {
    let name = |item: ShareTransition| StateTransition::from(batch_of(vec![item])).name();
    assert_eq!(
        name(set_price(1, Some((1, 1)))),
        "DocumentsBatch([ShareSetPrice])"
    );
    assert_eq!(name(set_price(1, None)), "DocumentsBatch([ShareSetPrice])");
    assert_eq!(
        name(purchase(1, SELLER, 1, 1)),
        "DocumentsBatch([SharePurchase])"
    );
}

/// A lone `setPrice` takes the keys a lone setting of a token's price takes, and a lone
/// purchase those of a token direct purchase: an AUTHENTICATION key, and never a TRANSFER
/// key, which signs a lone transfer alone.
#[test]
fn should_take_the_keys_of_the_token_items_of_the_same_kind() {
    for item in sale_items() {
        let BatchTransition::V1(lone) = batch_of(vec![item.clone()]) else {
            panic!("expected a version 1 batch");
        };
        assert_eq!(
            lone.purpose_requirement(),
            vec![Purpose::AUTHENTICATION],
            "{item}"
        );
        let BatchTransition::V1(two) = batch_of(vec![item.clone(), transfer(99)]) else {
            panic!("expected a version 1 batch");
        };
        assert_eq!(two.purpose_requirement(), vec![Purpose::AUTHENTICATION]);
    }
    // The transfer keeps its own.
    let BatchTransition::V1(lone) = batch_of(vec![transfer(1)]) else {
        panic!("expected a version 1 batch");
    };
    assert_eq!(
        lone.purpose_requirement(),
        vec![Purpose::AUTHENTICATION, Purpose::TRANSFER]
    );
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

/// Every way of signing takes the key the network takes for a lone `setPrice` and a lone
/// purchase, a CRITICAL AUTHENTICATION key, and refuses the keys the network refuses: a
/// weaker key, and a TRANSFER key.
#[tokio::test]
async fn should_sign_a_lone_sale_item_with_the_keys_the_network_takes() {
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

    for item in sale_items() {
        let unsigned: StateTransition = batch_of(vec![item]).into();
        for (purpose, security_level, taken) in [
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL, true),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH, false),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM, false),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL, false),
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
}

/// A sale item is contract-wide, as a transfer is: a key bound to the whole contract covers
/// it, and a key bound to a document type or to a contract group never does.
#[test]
fn should_cover_a_sale_item_only_with_a_key_bound_to_its_whole_contract() {
    for item in sale_items() {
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
}

/// A client that picks a key before it builds an item asks the same two rules the batch
/// answers with: the purposes of a lone item's key, and what a key's contract bounds cover.
#[test]
fn should_answer_a_client_picking_a_key_as_the_batch_holding_the_item_answers() {
    for item in sale_items().into_iter().chain([transfer(1)]) {
        let BatchTransition::V1(lone) = batch_of(vec![item.clone()]) else {
            panic!("expected a version 1 batch");
        };
        assert_eq!(
            BatchTransitionV1::share_item_signing_key_purposes(&item),
            lone.purpose_requirement(),
            "{item}"
        );

        let member = BatchedTransitionRef::Share(&item);
        for bounds in [
            ContractBounds::SingleContract {
                id: Identifier::new(CONTRACT),
            },
            ContractBounds::SingleContract {
                id: Identifier::new([9; 32]),
            },
            ContractBounds::SingleContractDocumentType {
                id: Identifier::new(CONTRACT),
                document_type_name: "note".to_string(),
            },
            ContractBounds::ContractGroup {
                id: Identifier::new([8; 32]),
            },
        ] {
            assert_eq!(
                bounds.check_fee_share_operation(item.data_contract_id()),
                bounds.check_batched_transition(member),
                "{item}: {bounds:?}"
            );
        }
    }
}

/// The constructors build the items field for field, at the nonce given.
#[test]
fn should_construct_each_item_as_its_fields() {
    let contract_id = Identifier::new(CONTRACT);
    assert_eq!(
        ShareTransition::new_set_price(
            contract_id,
            15,
            Some(ContractFeeShareOffer {
                shares: 250_000,
                price_per_share: 1_000,
            })
        ),
        set_price(15, Some((250_000, 1_000)))
    );
    assert_eq!(
        ShareTransition::new_set_price(contract_id, 15, None),
        set_price(15, None)
    );
    assert_eq!(
        ShareTransition::new_purchase(contract_id, 16, Identifier::new(SELLER), 5, 7),
        purchase(16, SELLER, 5, 7)
    );
    let ShareTransition::Transfer(built) =
        ShareTransition::new_transfer(contract_id, 3, Identifier::new(SELLER), 9)
    else {
        panic!("expected a transfer");
    };
    assert_eq!(built.recipient_id(), Identifier::new(SELLER));
    assert_eq!(built.shares(), 9);
    assert_eq!(built.base().identity_contract_nonce(), 3);
    assert_eq!(built.base().data_contract_id(), contract_id);
}

#[test]
fn should_answer_for_a_sale_item_as_for_the_other_kinds() {
    for (share, action, nonce) in sale_items()
        .into_iter()
        .zip(["setPrice", "setPrice", "purchase"])
        .zip([15, 15, 16])
        .map(|((share, action), nonce)| (share, action, nonce))
    {
        assert_eq!(share.action_name(), action);
        let mut item = BatchedTransition::Share(share);
        let member = item.borrow_as_ref();
        assert_eq!(member.identity_contract_nonce(), nonce);
        assert_eq!(member.data_contract_id(), Identifier::new(CONTRACT));
        assert_eq!(member.shielded_actions(), None);
        assert_eq!(member.to_owned_transition(), item);

        item.set_identity_contract_nonce(21);
        assert_eq!(item.borrow_as_ref().identity_contract_nonce(), 21);

        let BatchedTransition::Share(share) = item.clone() else {
            unreachable!()
        };
        let BatchTransition::V1(v1) = batch_of(vec![share]) else {
            panic!("expected a version 1 batch");
        };
        // A sale item writes no document
        assert!(v1.modified_data_ids().is_empty());
        // Its replay key is the signer, the contract and the nonce, as for every item
        let identifiers = v1.unique_identifiers();
        assert_eq!(identifiers.len(), 1);
        assert!(identifiers[0].ends_with("-15"), "{identifiers:?}");
    }
}

/// The batch's structure rules hold each sale item to its own, after the rules every item of
/// a batch is held to.
#[test]
fn should_hold_a_batch_to_the_rules_of_its_sale_items() {
    for item in sale_items() {
        assert!(batch_of(vec![item])
            .validate_base_structure(PlatformVersion::latest())
            .expect("expected the structure to be judged")
            .is_valid());
    }

    let cases: [(ShareTransition, u32); 9] = [
        // An offer of no shares, and of more than a contract can have
        (set_price(1, Some((0, 5))), 10907),
        (set_price(1, Some((1_000_001, 5))), 10907),
        // At no credits a share, and costing more credits than there are
        (set_price(1, Some((5, 0))), 10909),
        (set_price(1, Some((2, u64::MAX / 2))), 10909),
        // A purchase of no shares
        (purchase(1, SELLER, 0, 5), 10907),
        // From the signer
        (purchase(1, OWNER, 5, 5), 10911),
        // For less than 1 credit a share
        (purchase(1, SELLER, 5, 4), 10910),
        // A nonce that does not fit in 40 bits
        (set_price(1 << 40, None), 10414),
        (purchase(1 << 40, SELLER, 5, 5), 10414),
    ];
    for (item, code) in cases {
        let result = batch_of(vec![item.clone()])
            .validate_base_structure(PlatformVersion::latest())
            .expect("expected the structure to be judged");
        let codes: Vec<u32> = result.errors.iter().map(|error| error.code()).collect();
        assert_eq!(codes, vec![code], "{item}");
    }
}

/// The split form carries a sale item whole, as it carries every item without a witness of
/// its own, and gives the same transition back.
#[test]
fn should_carry_a_sale_item_through_the_split_form() {
    for item in sale_items() {
        let transition: StateTransition = batch_of(vec![item]).into();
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

        // A version whose tables do not select fee shares refuses it in this form too. No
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
}

/// No emergency switch gates the moving or the selling of a token or of a document as such,
/// and none gates a fee share item: a transfer, a `setPrice` and a purchase are each gated by
/// the switch of the type of the key that signs them, as every transition is, and by nothing
/// else.
#[test]
fn should_gate_a_fee_share_item_by_the_switch_of_its_signing_key_alone() {
    let mut items = sale_items().to_vec();
    items.push(transfer(1));
    for item in items {
        let transition: StateTransition = batch_of(vec![item]).into();
        assert!(!transition.is_exempt_from_emergency_switches());
        assert_eq!(transition.gating_emergency_switches(None), BTreeSet::new());
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65_ECDSA_P384] {
            assert_eq!(
                transition.gating_emergency_switches(Some(key_type)),
                BTreeSet::from([EmergencySwitch::for_key_type(key_type)])
            );
        }
    }
}
