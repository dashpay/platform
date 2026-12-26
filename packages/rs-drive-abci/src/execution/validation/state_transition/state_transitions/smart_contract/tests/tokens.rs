//! What a contract does with tokens: its own, which it issues, and those in its buckets.

use super::*;
use dpp::smart_contract::abi::context::{Amount, Asset};
use dpp::smart_contract::abi::host::{
    Payment, PowerHolder, Recipient, TokenAction, TokenConfigurationChange, TokenPower, TokenPrice,
};
use dpp::smart_contract::action::ContractDeposit;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::BatchTransition;

const IDENTITY_TOKEN_BALANCE_TOO_LOW: u32 = 40700;
const UNAUTHORIZED_TOKEN_ACTION: u32 = 40701;
const TOKEN_MINT_PAST_MAX_SUPPLY: u32 = 40705;
const TOKEN_IS_PAUSED: u32 = 40711;
const TOKEN_NOT_FOR_DIRECT_SALE: u32 = 40721;

fn issue(action: TokenAction) -> HostRequest {
    HostRequest::IssueToken {
        position: 0,
        action,
    }
}

impl World {
    fn token_amount(&self, amount: u64) -> Amount {
        Amount {
            asset: Asset::Token(self.token_id().to_buffer()),
            amount,
        }
    }

    fn own_bucket(&self, bucket: &str) -> Recipient {
        Recipient::Contract {
            contract_id: self.id().to_buffer(),
            bucket: bucket.to_string(),
        }
    }

    pub(super) async fn mint(&self, recipient: Recipient, amount: u64) {
        let mint = issue(TokenAction::Mint { recipient, amount });
        assert_eq!(self.ask(mint).await, HostResponse::Done);
    }

    /// Has the contract issue something it can not, and returns why.
    async fn issue_in_vain(&self, action: TokenAction) -> ContractCallFailure {
        self.call(run(&[Step::Ask(issue(action))])).await.failure()
    }

    async fn buy(&self, amount: u64, price: Credits) -> StateTransitionExecutionResult {
        self.process(self.purchase(amount, price).await)
    }

    /// The user buys tokens for this many credits.
    pub(super) async fn purchase(&self, amount: u64, price: Credits) -> StateTransition {
        BatchTransition::new_token_direct_purchase_transition(
            self.token_id(),
            self.user.id(),
            self.id(),
            0,
            amount,
            price,
            &self.user.key,
            self.user.contract_nonce(),
            0,
            &self.user.signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("expected to build the purchase of a token")
    }

    async fn supply(&self) -> HostResponse {
        self.ask(HostRequest::TokenSupply {
            token_id: self.token_id().to_buffer(),
        })
        .await
    }
}

pub(super) fn identity(actor: &Actor) -> Recipient {
    Recipient::Identity(actor.id().to_buffer())
}

#[tokio::test]
async fn should_issue_its_own_token() {
    let world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    world.mint(world.own_bucket(MAIN), 50).await;
    assert_eq!(world.tokens(world.user.id()), Some(100));
    assert_eq!(world.bucket_tokens(MAIN), Some(50));
    assert_eq!(world.supply().await, HostResponse::Supply(150));

    let burn = |amount| {
        issue(TokenAction::Burn {
            bucket: MAIN.to_string(),
            amount,
        })
    };
    assert_eq!(world.ask(burn(20)).await, HostResponse::Done);
    assert_eq!(world.bucket_tokens(MAIN), Some(30));
    assert_eq!(world.supply().await, HostResponse::Supply(130));
    let call = world.call(run(&[Step::Ask(burn(31))])).await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Refused {
            code: IDENTITY_TOKEN_BALANCE_TOO_LOW
        }
    );
}

#[tokio::test]
async fn should_freeze_and_destroy_what_an_identity_holds() {
    let world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    let identity_id = world.user.id().to_buffer();
    let set_frozen = |frozen| {
        issue(TokenAction::SetFrozen {
            identity_id,
            frozen,
        })
    };
    let destroy = || issue(TokenAction::DestroyFrozen { identity_id });
    let call = world.call(run(&[Step::Ask(destroy())])).await;
    assert!(matches!(
        call.failure(),
        ContractCallFailure::Refused { .. }
    ));
    assert_eq!(world.ask(set_frozen(true)).await, HostResponse::Done);
    // Frozen tokens can not be deposited.
    let deposit = ContractAmount {
        asset: ContractAsset::Token {
            token_id: world.token_id(),
        },
        amount: 10,
    };
    let call = world
        .call(ContractMethodCall {
            deposits: vec![deposit],
            ..run(&[])
        })
        .await;
    assert!(matches!(
        call.failure(),
        ContractCallFailure::Refused { .. }
    ));
    assert_eq!(world.ask(destroy()).await, HostResponse::Done);
    assert_eq!(world.tokens(world.user.id()), Some(0));
    assert_eq!(world.supply().await, HostResponse::Supply(0));
}

#[tokio::test]
async fn should_move_tokens_between_its_buckets_and_the_signer() {
    let world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    let token = |amount| ContractAmount {
        asset: ContractAsset::Token {
            token_id: world.token_id(),
        },
        amount,
    };
    let pay = |recipient, amount| {
        Step::Ask(HostRequest::Pay {
            bucket: MAIN.to_string(),
            asset: Asset::Token(world.token_id().to_buffer()),
            payments: vec![Payment { recipient, amount }],
        })
    };
    let call = world
        .call(ContractMethodCall {
            deposits: vec![token(40)],
            rights: vec![pull(token(25))],
            ..run(&[
                Step::Ask(HostRequest::Pull {
                    bucket: "vault".to_string(),
                    amount: world.token_amount(25),
                }),
                pay(world.own_bucket("vault"), 15),
                pay(identity(&world.owner), 5),
            ])
        })
        .await;
    assert_success(&call.result);
    assert_eq!(world.tokens(world.user.id()), Some(35));
    assert_eq!(world.tokens(world.owner.id()), Some(5));
    assert_eq!(world.bucket_tokens(MAIN), Some(20));
    assert_eq!(world.bucket_tokens("vault"), Some(40));

    let balance = HostRequest::BucketBalance {
        contract_id: None,
        bucket: "vault".to_string(),
        asset: Asset::Token(world.token_id().to_buffer()),
    };
    assert_eq!(world.ask(balance).await, HostResponse::Balance(40));
}

/// The proof of a gift shows what the bucket holds of each asset given, whether or not the contract
/// holds any credits.
#[tokio::test]
async fn should_prove_a_gift_of_tokens() {
    let world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    let tokens = ContractAmount {
        asset: ContractAsset::Token {
            token_id: world.token_id(),
        },
        amount: 10,
    };
    for amounts in [vec![tokens], vec![credits(3_000), tokens]] {
        let gift = SmartContractAction::Deposit(ContractDeposit {
            bucket: MAIN.to_string(),
            amounts,
        });
        let gift = world.act(&world.user, gift).await;
        world.succeed(vec![gift]);
    }
    assert_eq!(world.bucket_tokens(MAIN), Some(20));
    assert_eq!(world.bucket(MAIN), 3_000);
}

#[tokio::test]
async fn should_pause_its_token() {
    let world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    let set_paused = |paused| issue(TokenAction::SetPaused { paused });
    let deposit = || ContractMethodCall {
        deposits: vec![ContractAmount {
            asset: ContractAsset::Token {
                token_id: world.token_id(),
            },
            amount: 10,
        }],
        ..run(&[])
    };
    assert_eq!(world.ask(set_paused(true)).await, HostResponse::Done);
    assert_eq!(
        world.call(deposit()).await.failure(),
        ContractCallFailure::Refused {
            code: TOKEN_IS_PAUSED
        }
    );
    assert_eq!(world.ask(set_paused(false)).await, HostResponse::Done);
    assert_success(&world.call(deposit()).await.result);
}

/// The state of a token is public, so a contract reads it of any token, also of one that names it
/// nowhere. Only its issuer changes it.
#[tokio::test]
async fn should_read_whether_a_token_of_another_contract_is_frozen_or_paused() {
    let mut world = World::new().await;
    world.mint(identity(&world.user), 100).await;
    let (issuer_id, token_id) = (world.id(), world.token_id().to_buffer());
    let reader_id = world.add_contract().await;
    let frozen = |actor: &Actor| HostRequest::TokenFrozen {
        token_id,
        identity_id: actor.id().to_buffer(),
    };
    let paused = HostRequest::TokenPaused { token_id };

    for stopped in [false, true, false] {
        world.turn_to(issuer_id);
        if world.ask(paused.clone()).await != HostResponse::Flag(stopped) {
            for action in [
                TokenAction::SetFrozen {
                    identity_id: world.user.id().to_buffer(),
                    frozen: stopped,
                },
                TokenAction::SetPaused { paused: stopped },
            ] {
                assert_eq!(world.ask(issue(action)).await, HostResponse::Done);
            }
        }
        world.turn_to(reader_id);
        assert_eq!(
            world.ask(frozen(&world.user)).await,
            HostResponse::Flag(stopped)
        );
        assert_eq!(world.ask(paused.clone()).await, HostResponse::Flag(stopped));
        assert_eq!(
            world.ask(frozen(&world.owner)).await,
            HostResponse::Flag(false)
        );
    }
}

#[tokio::test]
async fn should_charge_for_reading_the_state_of_a_token_and_know_no_token_that_was_not_issued() {
    let world = World::new().await;
    let token_id = world.token_id().to_buffer();
    let identity_id = world.user.id().to_buffer();
    let nothing = world.call(run(&[])).await.processing_fee();
    let balance = HostRequest::IdentityBalance {
        identity_id,
        asset: Asset::Token(token_id),
    };
    let balance = world.call(run(&[Step::Ask(balance)])).await;
    let reads = |token_id| {
        [
            HostRequest::TokenFrozen {
                token_id,
                identity_id,
            },
            HostRequest::TokenPaused { token_id },
        ]
    };
    for read in reads(token_id) {
        let fee = world.call(run(&[Step::Ask(read)])).await.processing_fee();
        // It costs about what a balance does.
        assert!((fee - nothing) * 2 > balance.processing_fee() - nothing);
    }
    for read in reads([9; 32]) {
        assert_eq!(
            world.refused(read).await,
            ContractRequestRefusal::UnknownToken
        );
    }
}

#[tokio::test]
async fn should_sell_its_token() {
    let world = World::new().await;
    let set_price = |price| issue(TokenAction::SetPrice { price });
    assert_paid_with_code(&world.buy(5, 5_000).await, TOKEN_NOT_FOR_DIRECT_SALE);
    let price = Some(TokenPrice::PerUnit(1_000));
    assert_eq!(world.ask(set_price(price)).await, HostResponse::Done);
    let owned = world.balance(&world.owner);
    assert_success(&world.buy(5, 5_000).await);
    assert_eq!(world.tokens(world.user.id()), Some(5));
    assert_eq!(world.balance(&world.owner), owned + 5_000);

    let price = Some(TokenPrice::ByAmount(vec![(1, 1_000), (10, 500)]));
    assert_eq!(world.ask(set_price(price)).await, HostResponse::Done);
    assert_success(&world.buy(10, 5_000).await);
    assert_eq!(world.tokens(world.user.id()), Some(15));
    assert_eq!(world.ask(set_price(None)).await, HostResponse::Done);
    assert_paid_with_code(&world.buy(5, 5_000).await, TOKEN_NOT_FOR_DIRECT_SALE);

    // A list without prices would leave nothing to compare an offer with.
    for (prices, failure) in [
        (vec![], None),
        (
            vec![(1, 5), (1, 6)],
            Some(ContractRequestRefusal::InvalidAmount),
        ),
    ] {
        let price = Some(TokenPrice::ByAmount(prices));
        let found = world.issue_in_vain(TokenAction::SetPrice { price }).await;
        match failure {
            Some(refusal) => assert_eq!(found, ContractCallFailure::Request { refusal }),
            None => assert!(matches!(found, ContractCallFailure::Refused { .. })),
        }
    }
}

#[tokio::test]
async fn should_change_its_token_and_follow_the_change_at_once() {
    let mut world = World::new().await;
    let configure = |change| Step::Ask(issue(TokenAction::Configure(change)));
    let mint = |amount| TokenAction::Mint {
        recipient: identity(&world.user),
        amount,
    };
    let cap = || configure(TokenConfigurationChange::MaxSupply(Some(100)));
    let call = world.call(run(&[cap(), Step::Ask(issue(mint(101)))])).await;
    let past_the_cap = ContractCallFailure::Refused {
        code: TOKEN_MINT_PAST_MAX_SUPPLY,
    };
    assert_eq!(call.failure(), past_the_cap);
    // What the failed call changed is as it was.
    world.mint(identity(&world.user), 101).await;
    let raise = configure(TokenConfigurationChange::MaxSupply(Some(150)));
    assert_success(&world.call(run(&[raise])).await.result);
    assert_eq!(world.issue_in_vain(mint(50)).await, past_the_cap);

    let give_up = configure(TokenConfigurationChange::Holder {
        power: TokenPower::Mint,
        holder: PowerHolder::ContractOwner,
    });
    let unauthorized = ContractCallFailure::Refused {
        code: UNAUTHORIZED_TOKEN_ACTION,
    };
    let call = world.call(run(&[give_up, Step::Ask(issue(mint(1)))])).await;
    assert_eq!(call.failure(), unauthorized);

    // Only the version that is active changes what the token is.
    world.deploy(1, |_| {}).await;
    world.activate(2).await;
    let call = world
        .call(ContractMethodCall {
            version: Some(1),
            ..run(&[configure(TokenConfigurationChange::MaxSupply(None))])
        })
        .await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Request {
            refusal: ContractRequestRefusal::PolicyForbids
        }
    );
}

/// All of the contract is checked, stored and read again.
#[tokio::test]
async fn should_pay_for_the_whole_contract_each_time_it_changes_its_token() {
    let world = World::new().await;
    let price = world.cost_to_build(world.id());
    let fee = async |changes: u64| {
        let steps: Vec<_> = (1..=changes)
            .map(|supply| {
                let change = TokenConfigurationChange::MaxSupply(Some(100 * supply));
                Step::Ask(issue(TokenAction::Configure(change)))
            })
            .collect();
        world.call(run(&steps)).await.processing_fee()
    };
    let [none, once, twice] = [fee(0).await, fee(1).await, fee(2).await];
    assert!(once - none > 2 * price);
    assert!(twice - once > 2 * price);
}
