use crate::witness_blocks::{asset_lock, VERSION};
use dpp::address_funds::{AddressFundsFeeStrategyStep, OrchardAddress};
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::document_type::random_document::{
    CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
};
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0Setters;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::Bytes32;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::{build_split_shield_from_identity_transition, OrchardProver};
use dpp::state_transition::address_funding_from_asset_lock_transition::{
    methods::AddressFundingFromAssetLockTransitionMethodsV0,
    v0::AddressFundingFromAssetLockTransitionV0,
};
use dpp::state_transition::address_funds_transfer_transition::{
    methods::AddressFundsTransferTransitionMethodsV0, AddressFundsTransferTransition,
};
use dpp::state_transition::batch_transition::{
    methods::v0::DocumentsBatchTransitionMethodsV0, BatchTransition,
};
use dpp::state_transition::data_contract_create_transition::{
    methods::DataContractCreateTransitionMethodsV0, DataContractCreateTransition,
};
use dpp::state_transition::identity_credit_transfer_transition::{
    methods::IdentityCreditTransferTransitionMethodsV0, IdentityCreditTransferTransition,
};
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_update_transition::{
    methods::IdentityUpdateTransitionMethodsV0, IdentityUpdateTransition,
};
use dpp::state_transition::split_form::{slot_message, split_signed_part, RawStateTransition};
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::tests::json_document::json_document_to_contract_with_ids;
use dpp::withdrawal::Pooling;
use grovedb_commitment_tree::{FullViewingKey, ProvingKey, Scope, SpendingKey};
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

async fn signed(
    mut st: StateTransition,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
) -> RawStateTransition {
    st.set_signature_public_key_id(key.id());
    let bytes = slot_message(&split_signed_part(&st, VERSION).unwrap(), 0).unwrap();
    st.set_signature(signer.sign(key, &bytes).await.unwrap());
    RawStateTransition::split(&st, Some(key.key_type()), VERSION).unwrap()
}

pub(super) async fn transfers(
    owner: &Identity,
    recipient: &Identity,
    signer: &SimpleSigner,
) -> [RawStateTransition; 2] {
    let transfer = transfer(owner, recipient, signer, 1_000_000, 1).await;
    let legacy = RawStateTransition {
        transaction: transfer.serialize_to_bytes().unwrap(),
        witness: None,
    };
    [
        legacy,
        split_transfer(owner, recipient, signer, 1_000_000, 2).await,
    ]
}

async fn transfer(
    owner: &Identity,
    recipient: &Identity,
    signer: &SimpleSigner,
    amount: u64,
    nonce: u64,
) -> StateTransition {
    IdentityCreditTransferTransition::try_from_identity(
        owner,
        recipient.id(),
        amount,
        0,
        signer.clone(),
        owner.get_public_key_by_id(2),
        nonce,
        VERSION,
        None,
    )
    .await
    .unwrap()
}

pub(super) async fn split_transfer(
    owner: &Identity,
    recipient: &Identity,
    signer: &SimpleSigner,
    amount: u64,
    nonce: u64,
) -> RawStateTransition {
    let key = owner.get_public_key_by_id(2).unwrap();
    let transfer = transfer(owner, recipient, signer, amount, nonce).await;
    signed(transfer, key, signer).await
}

pub(super) async fn update(
    mut owner: Identity,
    mut signer: SimpleSigner,
    nonce: u64,
) -> RawStateTransition {
    owner.set_revision(1);
    let (new_key, secret) = IdentityPublicKey::random_key_with_known_attributes(
        3,
        &mut StdRng::seed_from_u64(4),
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ML_DSA_65,
        None,
        VERSION,
    )
    .unwrap();
    signer.add_identity_public_key(new_key.clone(), secret);
    let mut update = IdentityUpdateTransition::try_from_identity_with_signer(
        &owner,
        &0,
        vec![new_key],
        vec![],
        nonce,
        0,
        &signer,
        VERSION,
        None,
    )
    .await
    .unwrap();
    update
        .sign_proof_of_possession_split(0, &secret, VERSION)
        .unwrap();
    signed(update, owner.get_public_key_by_id(0).unwrap(), &signer).await
}

pub(super) async fn withdrawal(
    owner: &Identity,
    signer: &SimpleSigner,
    nonce: u64,
) -> RawStateTransition {
    let key = owner.get_public_key_by_id(2).unwrap();
    let st = IdentityCreditWithdrawalTransitionV1 {
        identity_id: owner.id(),
        amount: dash_to_credits!(0.1),
        core_fee_per_byte: 1,
        pooling: Pooling::Never,
        output_script: Some(CoreScript::random_p2pkh(&mut StdRng::seed_from_u64(402))),
        nonce,
        user_fee_increase: 0,
        signature_public_key_id: key.id(),
        signature: Default::default(),
    };
    signed(st.into(), key, signer).await
}

pub(super) async fn contract_and_note(
    owner: &Identity,
    signer: &SimpleSigner,
) -> [RawStateTransition; 2] {
    let key = owner.get_public_key_by_id(1).unwrap();
    let mut contract = json_document_to_contract_with_ids(
        "tests/supporting_files/contract/note/note-contract-keep-history.json",
        Some(DataContract::generate_data_contract_id_v0(owner.id(), 1)),
        Some(owner.id()),
        false,
        VERSION,
    )
    .unwrap();
    contract.set_config(DataContractConfig::default_for_version(VERSION).unwrap());
    let create = DataContractCreateTransition::new_from_data_contract(
        contract.clone(),
        1,
        &owner.clone().into_partial_identity_info(),
        key.id(),
        signer,
        VERSION,
        None,
    )
    .await
    .unwrap();
    let ty = contract.document_type_for_name("note").unwrap();
    let mut rng = StdRng::seed_from_u64(21);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let mut note = ty
        .random_document_with_identifier_and_entropy(
            &mut rng,
            owner.id(),
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            VERSION,
        )
        .unwrap();
    // Contract creation consumed the first identity contract nonce.
    let nonce = 2;
    note.set_id_for_creation(ty, &entropy.0, nonce, VERSION)
        .unwrap();
    let batch = BatchTransition::new_document_creation_transition_from_document(
        note, ty, entropy.0, key, nonce, 0, None, signer, VERSION, None,
    )
    .await
    .unwrap();
    [
        signed(create, key, signer).await,
        signed(batch, key, signer).await,
    ]
}

pub(super) async fn address_pair() -> [RawStateTransition; 2] {
    let mut signer = SimpleSigner::default();
    let mut rng = StdRng::seed_from_u64(100);
    let address = signer.add_random_p2pqkh_address_key(&mut rng).unwrap();
    let recipient = signer.add_random_p2pqkh_address_key(&mut rng).unwrap();
    let (proof, secret) = asset_lock(25);
    let mut funding =
        AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &secret,
            BTreeMap::new(),
            BTreeMap::from([(address, None)]),
            vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
            &signer,
            0,
            VERSION,
        )
        .await
        .unwrap();
    funding.sign_asset_lock_split(&secret, VERSION).unwrap();
    signer.commit_block_keys();
    let amount = dash_to_credits!(0.1);
    let mut transfer = AddressFundsTransferTransition::try_from_inputs_with_signer(
        BTreeMap::from([(address, (1, amount))]),
        BTreeMap::from([(recipient, amount)]),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &signer,
        0,
        VERSION,
    )
    .await
    .unwrap();
    let bytes = slot_message(&split_signed_part(&transfer, VERSION).unwrap(), 0).unwrap();
    let witness = signer.sign_create_witness(&address, &bytes).await.unwrap();
    let StateTransition::AddressFundsTransfer(st) = &mut transfer else {
        panic!("expected address transfer")
    };
    st.set_witnesses(vec![witness]);
    [
        RawStateTransition::split(&funding, None, VERSION).unwrap(),
        RawStateTransition::split(&transfer, None, VERSION).unwrap(),
    ]
}

struct Prover(ProvingKey);

impl OrchardProver for Prover {
    fn proving_key(&self) -> &ProvingKey {
        &self.0
    }
}

pub(super) async fn shield(
    owner: &Identity,
    signer: &SimpleSigner,
    nonce: u64,
) -> RawStateTransition {
    let key = FullViewingKey::from(&SpendingKey::from_bytes([0; 32]).unwrap());
    let recipient = OrchardAddress::from_raw_bytes(
        &key.address_at(0u32, Scope::External).to_raw_address_bytes(),
    )
    .unwrap();
    build_split_shield_from_identity_transition(
        owner,
        &recipient,
        dash_to_credits!(0.01),
        nonce,
        signer,
        owner.get_public_key_by_id(2),
        0,
        &Prover(ProvingKey::build()),
        [0; 36],
        None,
        VERSION,
    )
    .await
    .unwrap()
}
