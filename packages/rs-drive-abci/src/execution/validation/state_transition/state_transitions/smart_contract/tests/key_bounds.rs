//! Keys bound to a contract, a document type or a contract group: which calls they sign.

use super::*;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::assert_unpaid_with_code;
use crate::test::helpers::contract_groups::{join_group, register_group, single_owner_info};
use dpp::consensus::codes::ErrorWithCode;
use dpp::contract_group::ContractGroupMember;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::smart_contract::abi::context::{Amount, Asset, Right};
use dpp::smart_contract::abi::host::ContractCall;
use dpp::smart_contract::action::{ContractCodeUpload, ContractDeposit};
use dpp::smart_contract::network_action::ContractNetworkAction;
use dpp::smart_contract::version::ContractVersionStatus;

const CONTRACT_BOUNDED_KEY_NON_BATCH: u32 = 20013;
const CONTRACT_BOUNDED_KEY_OUT_OF_BOUNDS: u32 = 20014;
const GROUP: Identifier = Identifier::new([0x61; 32]);

impl World {
    fn add_bound_key(&mut self, bounds: ContractBounds) -> KeyID {
        self.add_restricted_key(|key| bound(key, bounds))
    }

    /// The owner acts on `contract_id` with one of its keys.
    async fn act_with(
        &self,
        key_id: KeyID,
        contract_id: Identifier,
        action: SmartContractAction,
    ) -> StateTransitionExecutionResult {
        let nonce = self.owner.contract_nonce();
        self.process(act_with_key(&self.owner, key_id, contract_id, action, nonce).await)
    }

    async fn call_with(
        &self,
        key_id: KeyID,
        contract_id: Identifier,
        call: ContractMethodCall,
    ) -> StateTransitionExecutionResult {
        self.act_with(key_id, contract_id, SmartContractAction::Call(call))
            .await
    }

    /// The owner makes a call its key is not good for, and pays for the refusal. The mempool
    /// refuses it.
    async fn call_out_of_bounds(
        &self,
        key_id: KeyID,
        contract_id: Identifier,
        call: ContractMethodCall,
    ) {
        let nonce = self.owner.contract_nonce();
        let action = SmartContractAction::Call(call);
        let transition = act_with_key(&self.owner, key_id, contract_id, action, nonce).await;
        let serialized = transition
            .serialize_to_bytes()
            .expect("expected to serialize a transition");
        let (_, first_check) = check_tx_at_all_levels(&self.platform, &serialized).remove(0);
        let errors = first_check.expect("expected check tx to answer").errors;
        assert_eq!(
            errors.iter().map(ErrorWithCode::code).collect::<Vec<_>>(),
            [CONTRACT_BOUNDED_KEY_OUT_OF_BOUNDS]
        );
        let before = self.balance(&self.owner);
        let refused = self.process(transition);
        assert_paid_with_code(&refused, CONTRACT_BOUNDED_KEY_OUT_OF_BOUNDS);
        assert!(self.balance(&self.owner) < before);
    }
}

fn bound(mut key: IdentityPublicKey, bounds: ContractBounds) -> IdentityPublicKey {
    let IdentityPublicKey::V0(inner) = &mut key else {
        panic!("expected a key of the first version");
    };
    inner.contract_bounds = Some(bounds);
    key
}

fn token(token_id: Identifier, amount: u64) -> ContractAmount {
    ContractAmount {
        asset: ContractAsset::Token { token_id },
        amount,
    }
}

/// A call that deposits ten units of each token.
fn giving_ten_of(token_ids: [Identifier; 2]) -> ContractMethodCall {
    let mut deposits = token_ids.map(|token_id| token(token_id, 10)).to_vec();
    deposits.sort_by_key(|deposit| deposit.asset);
    ContractMethodCall {
        deposits,
        ..run(&[])
    }
}

#[tokio::test]
async fn should_let_a_bound_key_call_its_contract_and_do_nothing_else() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let key_id = world.add_bound_key(ContractBounds::SingleContract { id: world.id() });

    let giving = ContractMethodCall {
        deposits: vec![credits(500)],
        rights: vec![pull(credits(70))],
        ..run(&[])
    };
    assert_success(&world.call_with(key_id, world.id(), giving).await);
    assert_eq!(world.bucket(MAIN), 500);
    world.call_out_of_bounds(key_id, other_id, run(&[])).await;

    let deployment = deployment(1, |_| {});
    for action in [
        SmartContractAction::StoreCode(ContractCodeUpload {
            modules: deployment.modules.clone(),
        }),
        SmartContractAction::Deploy(deployment),
        SmartContractAction::CancelPendingVersion { version: 1 },
        SmartContractAction::SetVersionStatus {
            version: 1,
            status: ContractVersionStatus::Unsupported,
        },
        SmartContractAction::CancelJob {
            job_id: Identifier::new([9; 32]),
        },
        SmartContractAction::Deposit(ContractDeposit {
            bucket: MAIN.to_string(),
            amounts: vec![credits(5)],
        }),
        SmartContractAction::ProposeNetworkAction {
            network_action: ContractNetworkAction::Freeze,
        },
    ] {
        let name = action.name();
        let before = world.balance(&world.owner);
        let refused = world.act_with(key_id, world.id(), action).await;
        assert_unpaid_with_code(&refused, CONTRACT_BOUNDED_KEY_NON_BATCH);
        assert_eq!(world.balance(&world.owner), before, "{name}");
    }
    assert_eq!(world.state().active_version, Some(1));
}

/// Code may touch every document type of its contract, so none of them stands for a call.
#[tokio::test]
async fn should_not_let_a_key_bound_to_a_document_type_call() {
    let mut world = World::new().await;
    let key_id = world.add_bound_key(ContractBounds::SingleContractDocumentType {
        id: world.id(),
        document_type_name: NOTE.to_string(),
    });
    world.call_out_of_bounds(key_id, world.id(), run(&[])).await;
}

/// The tokens a call hands over are inside the bounds or stay where they are.
#[tokio::test]
async fn should_hold_the_tokens_of_a_call_to_the_bounds_of_the_key() {
    let mut world = World::new().await;
    let own = world.token_id();
    world.mint(super::tokens::identity(&world.owner), 100).await;
    let other_id = world.add_contract().await;
    let own_id = world.id();
    world.turn_to(other_id);
    let foreign = world.token_id();
    world.mint(super::tokens::identity(&world.owner), 100).await;
    world.turn_to(own_id);
    let key_id = world.add_bound_key(ContractBounds::SingleContract { id: own_id });

    let giving = |amount| ContractMethodCall {
        deposits: vec![amount],
        ..run(&[])
    };
    let allowing = |amount| ContractMethodCall {
        rights: vec![pull(amount)],
        ..run(&[])
    };
    for call in [giving(token(own, 10)), allowing(token(own, 10))] {
        assert_success(&world.call_with(key_id, own_id, call).await);
    }
    assert_eq!(world.bucket_tokens(MAIN), Some(10));

    let unknown = Identifier::new([0xAB; 32]);
    for token_id in [foreign, unknown] {
        for call in [giving(token(token_id, 10)), allowing(token(token_id, 10))] {
            world.call_out_of_bounds(key_id, own_id, call).await;
        }
    }

    // A key without bounds hands over both.
    let both = giving_ten_of([own, foreign]);
    assert_success(&world.call_with(CRITICAL_KEY_ID, own_id, both).await);
}

#[tokio::test]
async fn should_let_a_key_bound_to_a_group_call_the_whole_contracts_in_it() {
    let platform_version = PlatformVersion::latest();
    let mut world = World::new().await;
    let partly_id = world.add_contract().await;
    let whole_id = world.id();
    let info = single_owner_info(world.owner.id(), None, None);
    register_group(&world.platform, GROUP, &info, platform_version);
    let key_id = world.add_bound_key(ContractBounds::ContractGroup { id: GROUP });
    world.call_out_of_bounds(key_id, whole_id, run(&[])).await;

    let join = |contract_id, member| {
        join_group(
            &world.platform,
            contract_id,
            &[(GROUP, member)],
            platform_version,
        )
    };
    join(whole_id, ContractGroupMember::Contract);
    join(
        partly_id,
        ContractGroupMember::DocumentType(NOTE.to_string()),
    );
    assert_success(&world.call_with(key_id, whole_id, run(&[])).await);
    world.call_out_of_bounds(key_id, partly_id, run(&[])).await;

    // A token of another contract in the group, once it is a member itself.
    world.turn_to(partly_id);
    let foreign = world.token_id();
    world.mint(super::tokens::identity(&world.owner), 100).await;
    world.turn_to(whole_id);
    let giving = || giving_ten_of([foreign, world.token_id()]);
    world.mint(super::tokens::identity(&world.owner), 100).await;
    world.call_out_of_bounds(key_id, whole_id, giving()).await;
    join_group(
        &world.platform,
        partly_id,
        &[(GROUP, ContractGroupMember::Token(0))],
        platform_version,
    );
    assert_success(&world.call_with(key_id, whole_id, giving()).await);
    assert_eq!(world.bucket_tokens(MAIN), Some(10));
}

/// Whatever contracts the bound one calls in turn, what the call hands over is all that they and
/// it get, and the key has spent it.
#[tokio::test]
async fn should_limit_a_bound_key_to_what_its_call_hands_over() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let bounds = ContractBounds::SingleContract { id: world.id() };
    let budget = 2 * MAX_FEE;
    let key_id = world.add_restricted_key(|key| bound(key, bounds).with_limits(Some(budget), None));
    let credit = |amount| Amount {
        asset: Asset::Credits,
        amount,
    };
    let taking = |amount| {
        let pull = HostRequest::Pull {
            bucket: MAIN.to_string(),
            amount: credit(amount),
        };
        run(&[Step::Ask(HostRequest::CallContract(ContractCall {
            contract_id: other_id.to_buffer(),
            method: RUN.to_string(),
            arguments: script(&[Step::Ask(pull)]).to_vec(),
            bucket: MAIN.to_string(),
            deposits: vec![],
            rights: vec![Right::Pull(credit(400))],
        }))])
    };
    let allowing = |call, amount| ContractMethodCall {
        rights: vec![pull(credits(amount))],
        ..call
    };

    let more = world
        .call_with(key_id, world.id(), allowing(taking(401), 400))
        .await;
    assert!(
        matches!(
            more,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::ContractCallFailedError(_)),
                ..
            }
        ),
        "{more:?}"
    );
    assert_success(
        &world
            .call_with(key_id, world.id(), allowing(taking(400), 400))
            .await,
    );

    // What a call may cost and hand over has to fit in what the key has left.
    let refused = world
        .call_with(key_id, world.id(), allowing(run(&[]), 2 * MAX_FEE))
        .await;
    assert!(
        matches!(
            refused,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                StateError::IdentityPublicKeyBudgetExceededError(_)
            ))
        ),
        "{refused:?}"
    );
}
