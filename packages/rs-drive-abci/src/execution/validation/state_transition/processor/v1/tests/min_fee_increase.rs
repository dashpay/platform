//! A balance pre-check raises its minimum by the `user_fee_increase` of the transition, from
//! protocol version 16. Each kind that has such a pre-check goes through check tx and a block.

use super::archive_settlement::{balance, padded_lock};
use super::*;
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::identity_with_keys;
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_output_address_for, setup_address_with_balance_and_system_credits,
};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
    SuccessfulExecution, UnpaidConsensusError,
};
use dpp::address_funds::AddressFundsFeeStrategyStep::{DeductFromInput, ReduceOutput};
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::data_contract::config::moderation::ContractModerationReason;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::UserFeeIncrease;
use dpp::shielded::compute_shielded_identity_balance_write_fee;
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::v0::{
    ContractUserModerationAction, ContractUserModerationTransitionV0,
};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;

type TestPlatform = TempPlatform<MockCoreRPCLike>;

/// The credits a transition of these tests moves, where its kind moves any.
const MOVED: Credits = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Transfer,
    TransferToAddresses,
    Withdrawal,
    Update,
    KeyLimitsUpdate,
    ContractCreate,
    ContractUpdate,
    FeeClaim,
    Moderation,
    ShieldFromIdentity,
    AddressTransfer,
    AddressWithdrawal,
    CreateFromAddresses,
    TopUpFromAddresses,
    Create,
    TopUp,
    AddressFunding,
}

use Kind::*;

const IDENTITY_PAID: [Kind; 10] = [
    Transfer,
    TransferToAddresses,
    Withdrawal,
    Update,
    KeyLimitsUpdate,
    ContractCreate,
    ContractUpdate,
    FeeClaim,
    Moderation,
    ShieldFromIdentity,
];
const ADDRESS_PAID: [Kind; 4] = [
    AddressTransfer,
    AddressWithdrawal,
    CreateFromAddresses,
    TopUpFromAddresses,
];
const LOCK_PAID: [Kind; 3] = [Create, TopUp, AddressFunding];

/// A signed transition, what its payer holds and what its pre-check asks for.
struct Case {
    platform: TestPlatform,
    raw: Vec<u8>,
    payer: Payer,
    /// The minimum fee of the kind at a fee increase of 0
    minimum: Credits,
    /// The same at a fee increase of 100, from protocol version 16
    raised: Credits,
    /// What the payer holds beside the credits the transition moves
    available: Credits,
    moved: Credits,
}

enum Payer {
    Identity(Identifier),
    Address(PlatformAddress),
    AssetLock,
}

/// What a payer holds beside the credits it moves
#[derive(Clone, Copy, Debug)]
enum Funds {
    /// The plain minimum fee, less so many credits
    Minimum(Credits),
    /// The minimum fee raised by an increase of 100, less so many credits
    RaisedMinimum(Credits),
    Exactly(Credits),
}

impl Funds {
    fn credits(self, minimum: Credits, raised: Credits) -> Credits {
        match self {
            Funds::Minimum(less) => minimum - less,
            Funds::RaisedMinimum(less) => raised - less,
            Funds::Exactly(credits) => credits,
        }
    }
}

/// The minimum fee of `kind` at `pv`, read from the fee tables.
fn minimum(kind: Kind, pv: &PlatformVersion) -> Credits {
    let fees = &pv.fee_version.state_transition_min_fees;
    let locks = &pv.dpp.state_transitions.identities.asset_locks;
    let (input, output) = (
        fees.address_funds_transfer_input_cost,
        fees.address_funds_transfer_output_cost,
    );
    match kind {
        Transfer | FeeClaim => fees.credit_transfer,
        TransferToAddresses => fees.credit_transfer_to_addresses + output,
        Withdrawal => fees.credit_withdrawal,
        Update | KeyLimitsUpdate => fees.identity_update,
        ContractCreate => fees.contract_create + dpns_contract([0; 32].into(), pv).1,
        ContractUpdate => fees.contract_update + updated_note_contract([0; 32].into(), pv).1,
        Moderation => fees.contract_update,
        ShieldFromIdentity => compute_shielded_identity_balance_write_fee(2, pv).unwrap(),
        AddressTransfer => input + output,
        AddressWithdrawal => fees.address_credit_withdrawal + input,
        CreateFromAddresses => {
            fees.identity_create_base_cost + input + 3 * fees.identity_key_in_creation_cost
        }
        TopUpFromAddresses => fees.identity_topup_base_cost + input,
        Create => {
            fees.identity_create_base_cost
                + 3 * fees.identity_key_in_creation_cost
                + CREDITS_PER_DUFF
                    * locks
                        .required_asset_lock_duff_balance_for_processing_start_for_identity_create
        }
        TopUp => {
            fees.identity_topup_base_cost
                + CREDITS_PER_DUFF
                    * locks
                        .required_asset_lock_duff_balance_for_processing_start_for_identity_top_up
        }
        AddressFunding => {
            output
                + CREDITS_PER_DUFF
                    * locks
                        .required_asset_lock_duff_balance_for_processing_start_for_address_funding
        }
    }
}

/// The part of the minimum that no fee increase raises: the registration fee of a contract.
fn not_raised(kind: Kind, pv: &PlatformVersion) -> Credits {
    match kind {
        ContractCreate => dpns_contract([0; 32].into(), pv).1,
        ContractUpdate => updated_note_contract([0; 32].into(), pv).1,
        _ => 0,
    }
}

/// The contract a create registers, with its registration fee
fn dpns_contract(owner: Identifier, pv: &PlatformVersion) -> (DataContract, Credits) {
    let mut contract = json_document_to_contract_with_ids(
        "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
        None,
        Some(owner),
        false,
        pv,
    )
    .unwrap();
    contract.set_config(DataContractConfig::default_for_version(pv).unwrap());
    let fee = contract.registration_cost(pv).unwrap();
    (contract, fee)
}

/// The contract an update moves the note contract to, with its registration fee
fn updated_note_contract(owner: Identifier, pv: &PlatformVersion) -> (DataContract, Credits) {
    let mut contract = json_document_to_contract_with_ids(
        "tests/supporting_files/contract/note/note-contract-keep-history.json",
        None,
        Some(owner),
        false,
        pv,
    )
    .unwrap();
    contract.increment_version();
    let fee = contract.registration_cost(pv).unwrap();
    (contract, fee)
}

/// A platform whose genesis state is that of `pv`
fn platform_at(pv: &PlatformVersion) -> TestPlatform {
    TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .with_initial_protocol_version(pv.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state()
}

/// The key type the keys of a new identity have at `pv`: hashes, which carry no proof of
/// possession.
fn hash_key_type(pv: &PlatformVersion) -> KeyType {
    if pv.protocol_version < 16 {
        KeyType::ECDSA_HASH160
    } else {
        KeyType::ML_DSA_65_HASH256
    }
}

fn signed_with_one_time_key(mut transition: StateTransition, private_key: &[u8]) -> Vec<u8> {
    let signable_bytes = transition.signable_bytes().unwrap();
    let signature = dpp::dashcore::signer::sign(&signable_bytes, private_key).unwrap();
    transition.set_signature(BinaryData::new(signature.to_vec()));
    transition.serialize_to_bytes().unwrap()
}

impl Case {
    async fn new(
        kind: Kind,
        funds: Funds,
        user_fee_increase: UserFeeIncrease,
        pv: &PlatformVersion,
    ) -> Self {
        let minimum = minimum(kind, pv);
        let raised = 2 * minimum - not_raised(kind, pv);
        let available = funds.credits(minimum, raised);
        let mut platform = platform_at(pv);
        let (raw, payer, moved) = if IDENTITY_PAID.contains(&kind) {
            let moved = match kind {
                Transfer | TransferToAddresses | Withdrawal | ShieldFromIdentity => MOVED,
                _ => 0,
            };
            let who = sender(&mut platform, 4100, moved + available);
            let raw = identity_paid(kind, &mut platform, &who, user_fee_increase, pv).await;
            (raw, Payer::Identity(who.identity.id()), moved)
        } else if ADDRESS_PAID.contains(&kind) {
            let mut signer = TestAddressSigner::new();
            let input = signer.add_p2pkh([41; 32]);
            setup_address_with_balance_and_system_credits(
                &mut platform,
                input,
                0,
                MOVED + available,
            );
            let raw =
                address_paid(kind, &mut platform, &signer, input, user_fee_increase, pv).await;
            (raw, Payer::Address(input), MOVED)
        } else {
            let raw = lock_paid(kind, &mut platform, available, user_fee_increase, pv).await;
            (raw, Payer::AssetLock, 0)
        };
        Self {
            platform,
            raw,
            payer,
            minimum,
            raised,
            available,
            moved,
        }
    }

    fn check(&self, level: CheckTxLevel, pv: &PlatformVersion) -> Vec<ConsensusError> {
        let p = &self.platform;
        p.check_tx(
            &self.raw,
            level,
            &PlatformRef {
                drive: &p.drive,
                state: &state_at(p, pv.protocol_version),
                config: &p.config,
                core_rpc: &p.core_rpc,
            },
            pv,
        )
        .unwrap()
        .errors
    }

    fn execute(&self, pv: &PlatformVersion) -> StateTransitionExecutionResult {
        process_block(
            &self.platform,
            &state_at(&self.platform, pv.protocol_version),
            std::slice::from_ref(&self.raw),
            pv,
        )
        .execution_results
        .remove(0)
    }

    /// What `error`, a refusal over the payer's funds, says the payer has to hold beside the
    /// credits the transition moves. `None` for any other error.
    fn required(&self, error: &ConsensusError) -> Option<Credits> {
        match (&self.payer, error) {
            (
                Payer::Identity(id),
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)),
            ) => {
                assert_eq!(e.identity_id(), id);
                assert_eq!(e.balance(), self.moved + self.available);
                Some(e.required_balance() - self.moved)
            }
            (
                Payer::Address(_),
                ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(e)),
            ) => Some(e.required_balance()),
            (
                Payer::AssetLock,
                ConsensusError::BasicError(
                    BasicError::IdentityAssetLockTransactionOutPointNotEnoughBalanceError(e),
                ),
            ) => {
                assert_eq!(e.credits_left(), self.available);
                Some(e.credits_required())
            }
            _ => None,
        }
    }

    fn held(&self) -> Credits {
        match self.payer {
            Payer::Identity(id) => balance(&self.platform, id),
            Payer::Address(address) => {
                self.platform
                    .drive
                    .fetch_balance_and_nonce(&address, None, PlatformVersion::latest())
                    .unwrap()
                    .unwrap()
                    .1
            }
            Payer::AssetLock => panic!("an asset lock is spent whole"),
        }
    }
}

async fn identity_paid(
    kind: Kind,
    platform: &mut TestPlatform,
    who: &Sender,
    user_fee_increase: UserFeeIncrease,
    pv: &PlatformVersion,
) -> Vec<u8> {
    let id = who.identity.id();
    let signer = &who.signer;
    let master_key = who.identity.public_keys()[&0].clone();
    let partial = who.identity.clone().into_partial_identity_info();
    let (transition, key): (StateTransition, &IdentityPublicKey) = match kind {
        Transfer => (
            IdentityCreditTransferTransitionV0 {
                identity_id: id,
                recipient_id: sender(platform, 4200, 0).identity.id(),
                amount: MOVED,
                nonce: 1,
                user_fee_increase,
                ..Default::default()
            }
            .into(),
            &who.transfer_key,
        ),
        TransferToAddresses => (
            IdentityCreditTransferToAddressesTransitionV0 {
                identity_id: id,
                recipient_addresses: BTreeMap::from([(create_output_address_for(42, pv), MOVED)]),
                nonce: 1,
                user_fee_increase,
                ..Default::default()
            }
            .into(),
            &who.transfer_key,
        ),
        Withdrawal => (
            IdentityCreditWithdrawalTransitionV1 {
                identity_id: id,
                amount: MOVED,
                core_fee_per_byte: 1,
                pooling: Pooling::Never,
                output_script: Some(CoreScript::new_p2pkh([43; 20])),
                nonce: 1,
                user_fee_increase,
                ..Default::default()
            }
            .into(),
            &who.transfer_key,
        ),
        Update => {
            let mut identity = who.identity.clone();
            identity.set_revision(1);
            return IdentityUpdateTransition::try_from_identity_with_signer(
                &identity,
                &0,
                vec![],
                vec![2],
                1,
                user_fee_increase,
                signer,
                pv,
                None,
            )
            .await
            .unwrap()
            .serialize_to_bytes()
            .unwrap();
        }
        KeyLimitsUpdate => (
            IdentityKeyLimitsUpdateTransitionV0 {
                identity_id: id,
                nonce: 1,
                key_id: 1,
                total_budget: Some(MOVED),
                expires_at: None,
                user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into(),
            &master_key,
        ),
        ContractCreate => {
            return DataContractCreateTransition::new_from_data_contract(
                dpns_contract(id, pv).0,
                1,
                &partial,
                who.critical_key.id(),
                signer,
                pv,
                None,
            )
            .await
            .map(|mut transition| {
                transition.set_user_fee_increase(user_fee_increase);
                transition
            })
            .map(|transition| signed_with(transition, signer, &who.critical_key))
            .unwrap()
            .await
            .serialize_to_bytes()
            .unwrap();
        }
        ContractUpdate => {
            setup_contract(
                &platform.drive,
                "tests/supporting_files/contract/note/note-contract-keep-history.json",
                None,
                Some(id.to_buffer()),
                None::<fn(&mut DataContract)>,
                None,
                Some(pv),
            );
            return DataContractUpdateTransition::new_from_data_contract(
                updated_note_contract(id, pv).0,
                &partial,
                who.critical_key.id(),
                1,
                user_fee_increase,
                signer,
                pv,
                None,
            )
            .await
            .unwrap()
            .serialize_to_bytes()
            .unwrap();
        }
        FeeClaim => (
            ContractFeeClaimTransitionV0 {
                owner_id: id,
                data_contract_id: SystemDataContract::DPNS.id(),
                identity_contract_nonce: 1,
                pot: ContractFeePot::Owner,
                user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into(),
            &who.critical_key,
        ),
        Moderation => (
            ContractUserModerationTransitionV0 {
                owner_id: id,
                data_contract_id: SystemDataContract::DPNS.id(),
                identity_contract_nonce: 1,
                action: ContractUserModerationAction::Ban {
                    identity_id: [44; 32].into(),
                    reason: ContractModerationReason::default(),
                },
                user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into(),
            &who.critical_key,
        ),
        ShieldFromIdentity => {
            let transition = build_shield_from_identity_transition(
                &who.identity,
                &test_orchard_recipient(),
                MOVED,
                1,
                signer,
                Some(&who.transfer_key),
                user_fee_increase,
                &TestOrchardProver,
                [0; 36],
                None,
                pv,
            )
            .await
            .unwrap();
            let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(shield)) =
                &transition
            else {
                panic!("expected a shield from identity")
            };
            // What `minimum` prices
            assert_eq!(shield.actions.len(), 2);
            return transition.serialize_to_bytes().unwrap();
        }
        kind => panic!("{kind:?} is not paid by an identity"),
    };
    let mut transition = transition;
    transition.set_signature_public_key_id(key.id());
    signed_with(transition, signer, key)
        .await
        .serialize_to_bytes()
        .unwrap()
}

async fn address_paid(
    kind: Kind,
    platform: &mut TestPlatform,
    signer: &TestAddressSigner,
    input: PlatformAddress,
    user_fee_increase: UserFeeIncrease,
    pv: &PlatformVersion,
) -> Vec<u8> {
    let inputs = BTreeMap::from([(input, (1, MOVED))]);
    let fee_strategy = vec![DeductFromInput(0)];
    match kind {
        AddressTransfer => {
            AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                BTreeMap::from([(create_output_address_for(45, pv), MOVED)]),
                fee_strategy,
                signer,
                user_fee_increase,
                pv,
            )
            .await
        }
        AddressWithdrawal => {
            AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
                inputs,
                None,
                fee_strategy,
                1,
                Pooling::Never,
                CoreScript::new_p2pkh([46; 20]),
                signer,
                user_fee_increase,
                pv,
            )
            .await
        }
        CreateFromAddresses => {
            let (identity, identity_signer) = identity_with_keys(47, hash_key_type(pv));
            IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                inputs,
                None,
                fee_strategy,
                &identity_signer,
                signer,
                user_fee_increase,
                pv,
            )
            .await
        }
        TopUpFromAddresses => {
            let identity = sender(platform, 4300, 0).identity;
            IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                inputs,
                signer,
                user_fee_increase,
                pv,
                None,
            )
            .await
        }
        kind => panic!("{kind:?} is not paid by an address"),
    }
    .unwrap()
    .serialize_to_bytes()
    .unwrap()
}

async fn lock_paid(
    kind: Kind,
    platform: &mut TestPlatform,
    value: Credits,
    user_fee_increase: UserFeeIncrease,
    pv: &PlatformVersion,
) -> Vec<u8> {
    assert_eq!(value % CREDITS_PER_DUFF, 0, "a lock holds whole duffs");
    let (proof, private_key) = padded_lock(4400, value / CREDITS_PER_DUFF, 0);
    let mut transition = match kind {
        Create => {
            // The proofs of possession of the keys cover the fee increase
            let (mut identity, identity_signer) = identity_with_keys(4400, hash_key_type(pv));
            identity.set_id(proof.create_identifier().unwrap());
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                proof,
                &private_key,
                &identity_signer,
                &NativeBlsModule,
                user_fee_increase,
                pv,
            )
            .await
            .unwrap()
        }
        TopUp => IdentityTopUpTransition::try_from_identity_with_private_key(
            &sender(platform, 4500, 0).identity,
            proof,
            &private_key,
            0,
            pv,
            None,
        )
        .unwrap(),
        AddressFunding => AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &private_key,
            BTreeMap::new(),
            BTreeMap::from([(create_output_address_for(48, pv), None)]),
            vec![ReduceOutput(0)],
            &TestAddressSigner::new(),
            0,
            pv,
        )
        .await
        .unwrap(),
        kind => panic!("{kind:?} is not paid by an asset lock"),
    };
    transition.set_user_fee_increase(user_fee_increase);
    signed_with_one_time_key(transition, &private_key)
}

/// A payer one step short of the raised minimum, which covers the plain minimum: refused without
/// a fee by check tx and by a block, with the raised amount in the error. At protocol version
/// 15 the pre-check passes, whatever the fee check behind it says.
async fn assert_raised_minimum(kinds: &[Kind]) {
    let latest = PlatformVersion::latest();
    let shipped = PlatformVersion::get(15).unwrap();
    for &kind in kinds {
        // The step of a lock is a duff
        let step = if LOCK_PAID.contains(&kind) {
            CREDITS_PER_DUFF
        } else {
            1
        };
        let short = Funds::RaisedMinimum(step);
        let case = Case::new(kind, short, 100, latest).await;
        let raised = case.raised;
        assert!(case.available >= case.minimum && case.available < raised);
        let before = state_root(&case.platform);
        let mut levels = vec![CheckTxLevel::FirstTimeCheck];
        if LOCK_PAID.contains(&kind) {
            levels.push(CheckTxLevel::Recheck);
        }
        for level in levels {
            let errors = case.check(level, latest);
            assert_eq!(errors.len(), 1, "{kind:?} {level:?} {errors:?}");
            assert_eq!(
                case.required(&errors[0]),
                Some(raised),
                "{kind:?}: {errors:?}"
            );
        }
        let result = case.execute(latest);
        let UnpaidConsensusError(error) = &result else {
            panic!("{kind:?}: expected an unpaid refusal, got {result:?}")
        };
        assert_eq!(case.required(error), Some(raised), "{kind:?}: {error:?}");
        assert_eq!(state_root(&case.platform), before, "{kind:?}");

        // The payer that has just enough passes the pre-check
        let enough = Case::new(kind, Funds::RaisedMinimum(0), 100, latest).await;
        for error in enough.check(CheckTxLevel::FirstTimeCheck, latest) {
            assert_ne!(enough.required(&error), Some(raised), "{kind:?}: {error:?}");
        }
        if let UnpaidConsensusError(error) = enough.execute(latest) {
            assert_ne!(enough.required(&error), Some(raised), "{kind:?}: {error:?}");
        }

        // Protocol version 15 asks for the plain minimum
        let case = Case::new(kind, short, 100, shipped).await;
        for error in case.check(CheckTxLevel::FirstTimeCheck, shipped) {
            assert_ne!(case.required(&error), Some(raised), "{kind:?}: {error:?}");
        }
        if let UnpaidConsensusError(error) = case.execute(shipped) {
            assert_ne!(case.required(&error), Some(raised), "{kind:?}: {error:?}");
        }
        let case = Case::new(kind, Funds::Minimum(step), 100, shipped).await;
        let errors = case.check(CheckTxLevel::FirstTimeCheck, shipped);
        assert_eq!(errors.len(), 1, "{kind:?} {errors:?}");
        assert_eq!(
            case.required(&errors[0]),
            Some(case.minimum),
            "{kind:?}: {errors:?}"
        );
        let result = case.execute(shipped);
        let UnpaidConsensusError(error) = &result else {
            panic!("{kind:?}: expected an unpaid refusal, got {result:?}")
        };
        assert_eq!(
            case.required(error),
            Some(case.minimum),
            "{kind:?}: {error:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_unpaid_an_identity_that_covers_only_the_plain_minimum() {
    assert_raised_minimum(&IDENTITY_PAID).await;
}

#[tokio::test]
async fn should_refuse_unpaid_addresses_that_cover_only_the_plain_minimum() {
    assert_raised_minimum(&ADDRESS_PAID).await;
}

#[tokio::test]
async fn should_refuse_unpaid_an_asset_lock_that_covers_only_the_plain_minimum() {
    assert_raised_minimum(&LOCK_PAID).await;
}

/// The fee a well funded payer is charged for `kind`, after checking that check tx accepts it
/// and that the payer is charged that fee and no more.
async fn charged(kind: Kind, funds: Funds, user_fee_increase: UserFeeIncrease) -> FeeResult {
    let pv = PlatformVersion::latest();
    let case = Case::new(kind, funds, user_fee_increase, pv).await;
    assert_eq!(
        case.check(CheckTxLevel::FirstTimeCheck, pv),
        vec![],
        "{kind:?}"
    );
    let result = case.execute(pv);
    let SuccessfulExecution { fee_result, .. } = result else {
        panic!("{kind:?}: {result:?}")
    };
    if !matches!(case.payer, Payer::AssetLock) {
        assert_eq!(
            case.held(),
            case.available - fee_result.total_base_fee(),
            "{kind:?}"
        );
    }
    fee_result
}

/// The raised minimum is a condition, not a price: a payer that covers it pays the metered fee,
/// with the increase on the processing part alone. The three kinds left out need a contract
/// with a pot or a moderator, or a key with a budget, to be accepted.
#[tokio::test]
async fn should_charge_the_real_fee_once_the_raised_minimum_is_covered() {
    let rich = Funds::Exactly(dash_to_credits!(5.0));
    for kind in [
        Transfer,
        TransferToAddresses,
        Withdrawal,
        Update,
        ContractCreate,
        ContractUpdate,
        ShieldFromIdentity,
        AddressTransfer,
        AddressWithdrawal,
        CreateFromAddresses,
        TopUpFromAddresses,
        Create,
        TopUp,
        AddressFunding,
    ] {
        let plain = charged(kind, rich, 0).await;
        let raised = charged(kind, rich, 100).await;
        assert_eq!(raised.storage_fee, plain.storage_fee, "{kind:?}");
        assert!(raised.processing_fee > plain.processing_fee, "{kind:?}");
        assert!(
            raised.processing_fee <= 2 * plain.processing_fee,
            "{kind:?}"
        );
    }
}

/// The withdrawal minimum is far above the fee of a withdrawal, so the raised minimum refuses
/// withdrawals whose raised fee the identity could pay. The sender withdraws a little less.
#[tokio::test]
async fn should_refuse_a_withdrawal_whose_payer_covers_the_raised_fee_but_not_the_raised_minimum() {
    let latest = PlatformVersion::latest();
    let shipped = PlatformVersion::get(15).unwrap();
    let enough = Funds::RaisedMinimum(0);
    let fee = charged(Withdrawal, enough, 100).await.total_base_fee();
    let short = Funds::RaisedMinimum(1);

    let case = Case::new(Withdrawal, short, 100, latest).await;
    assert!(fee < case.available, "{fee}");
    assert_matches!(case.execute(latest), UnpaidConsensusError(_));

    let case = Case::new(Withdrawal, short, 100, shipped).await;
    assert_eq!(case.check(CheckTxLevel::FirstTimeCheck, shipped), vec![]);
    assert_matches!(case.execute(shipped), SuccessfulExecution { .. });
}

/// A contract create moves nothing and pays its registration fee once, so an increase asks its
/// owner for no second one.
#[tokio::test]
async fn should_not_ask_for_the_registration_fee_twice() {
    let latest = PlatformVersion::latest();
    let registration = not_raised(ContractCreate, latest);
    let fee = charged(ContractCreate, Funds::Exactly(dash_to_credits!(5.0)), 100).await;
    let enough = Funds::Exactly(registration + registration / 2);
    assert!(fee.total_base_fee() < enough.credits(0, 0));
    charged(ContractCreate, enough, 100).await;
}
