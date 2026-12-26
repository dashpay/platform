//! A contract as ordinary Rust, against the host in memory.

use dash_contract_test::{MemoryHost, Refusal};
use dash_sdk_contract::entry::edit;
use dash_sdk_contract::prelude::*;
use dashvm::abi::host::HostRequest;
use dashvm::abi::MAIN_BUCKET;
use dpp::smart_contract::refusal::ContractRequestRefusal;

const ALICE: [u8; 32] = [0xa1; 32];
const BOB: [u8; 32] = [0xb0; 32];

#[persistent(collection = "offer")]
#[index(name = "bySeller", fields(seller, price), count, sum = "price")]
pub struct Offer {
    #[document_id]
    pub id: DocumentId,
    #[document_revision]
    pub revision: u64,
    #[field(position = 0)]
    pub seller: IdentityId,
    #[field(position = 1)]
    pub price: u64,
}

fn offer(ctx: &mut Context, price: u64) -> Result<DocumentId> {
    let seller = ctx.calling_identity()?;
    ctx.documents_mut::<Offer>().insert(Offer {
        id: DocumentId::UNSAVED,
        revision: 0,
        seller,
        price,
    })
}

fn buy(ctx: &mut Context, id: DocumentId) -> Result<()> {
    let offer = ctx.documents::<Offer>().load(id)?;
    ctx.documents_mut::<Offer>().delete(id)?;
    ensure!(
        ctx.deposited(&Asset::Credits) == offer.price,
        Error::new(1, "pay the price")
    );
    ctx.main_bucket_mut()
        .pay(Recipient::Identity(offer.seller.0), credits(offer.price))
}

#[test]
fn should_answer_from_the_documents_it_holds() {
    let mut host = MemoryHost::new();
    host.call_as(ALICE);
    let prices = [5, 3, 9];
    for price in prices {
        host.serve(|ctx| offer(ctx, price))
            .expect("expected an offer");
    }
    host.call_as(BOB);
    host.serve(|ctx| offer(ctx, 100))
        .expect("expected an offer");

    host.serve(|ctx| {
        let offers = ctx.documents::<Offer>();
        let of_alice = || offers.by_seller().eq(IdentityId::from(ALICE));
        let found: Vec<u64> = of_alice()
            .fetch()?
            .iter()
            .map(|offer| offer.price)
            .collect();
        assert_eq!(found.len(), 3);
        assert_eq!(
            of_alice().count_and_sum()?,
            CountAndSum { count: 3, sum: 17 }
        );
        Ok(())
    })
    .expect("expected the queries to be answered");
}

#[test]
fn should_undo_what_a_refused_call_changed() {
    let mut host = MemoryHost::new();
    host.call_as(ALICE);
    let id = host.serve(|ctx| offer(ctx, 5)).expect("expected an offer");

    host.call_as(BOB);
    host.deposit(credits(4));
    let error = host
        .serve(|ctx| buy(ctx, id))
        .expect_err("expected an error");
    assert_eq!(error, Error::new(1, "pay the price"));
    assert_eq!(host.documents["offer"].len(), 1);

    // The deposit of the call that failed went back. Two of the same asset count together.
    host.deposit(credits(4));
    host.deposit(credits(1));
    host.serve(|ctx| buy(ctx, id)).expect("expected a sale");
    host.serve(|ctx| {
        assert_eq!(ctx.deposited(&Asset::Credits), 0);
        Ok(())
    })
    .expect("expected a call without a deposit");
    assert!(host.documents["offer"].is_empty());
    assert_eq!(host.balances[&(ALICE, Asset::Credits)], 5);
    assert_eq!(host.buckets[&(MAIN_BUCKET.to_string(), Asset::Credits)], 0);
}

#[test]
fn should_refuse_what_nobody_agreed_to() {
    let mut host = MemoryHost::new();
    host.balances.insert((ALICE, Asset::Credits), 10);
    host.call_as(ALICE);
    let pull = |amount| HostRequest::Pull {
        bucket: MAIN_BUCKET.to_string(),
        amount: credits(amount),
    };
    assert!(matches!(host.answer(pull(1)), Err(Refusal::Request(_))));

    host.context.rights = vec![Right::Pull(credits(4))];
    host.answer(pull(3)).expect("expected to pull");
    assert!(matches!(host.answer(pull(3)), Err(Refusal::Request(_))));
    assert_eq!(host.balances[&(ALICE, Asset::Credits)], 7);
}

/// Holds one offer as an entry with `&mut self` does, and moves the price of `other` to it.
fn move_price(ctx: &mut Context, id: DocumentId, other: DocumentId) -> Result<()> {
    edit::<Offer, _>(ctx, id, |held, ctx| {
        held.price += ctx
            .documents_mut::<Offer>()
            .edit(other, |offer| Ok(core::mem::take(&mut offer.price)))?;
        Ok(())
    })
}

#[test]
#[should_panic(expected = "was changed since it was read")]
fn should_not_write_over_a_change_made_while_an_entry_holds_the_value() {
    let mut host = MemoryHost::new();
    host.call_as(ALICE);
    let id = host.serve(|ctx| offer(ctx, 5)).expect("expected an offer");
    let _ = host.serve(|ctx| move_price(ctx, id, id));
}

#[test]
fn should_change_another_value_while_an_entry_holds_one() {
    let mut host = MemoryHost::new();
    host.call_as(ALICE);
    let id = host.serve(|ctx| offer(ctx, 5)).expect("expected an offer");
    let other = host.serve(|ctx| offer(ctx, 3)).expect("expected an offer");
    host.serve(|ctx| move_price(ctx, id, other))
        .expect("expected to change two offers");
    let price = |host: &mut MemoryHost, id| {
        host.serve(|ctx| Ok(ctx.documents::<Offer>().load(id)?.price))
            .expect("expected the offer")
    };
    assert_eq!(price(&mut host, id), 8);
    assert_eq!(price(&mut host, other), 0);
}

#[test]
fn should_know_which_tokens_the_test_froze_or_paused() {
    const TOKEN: TokenId = Identifier([3; 32]);
    let mut host = MemoryHost::new();
    let status = |host: &mut MemoryHost| {
        host.serve(|ctx| {
            let token = ctx.token(TOKEN);
            Ok((
                token.is_frozen(Identifier(ALICE))?,
                token.is_frozen(Identifier(BOB))?,
                token.is_paused()?,
            ))
        })
        .expect("expected the state of the token")
    };
    assert_eq!(status(&mut host), (false, false, false));
    host.frozen_tokens.insert((TOKEN.0, ALICE));
    host.paused_tokens.insert(TOKEN.0);
    assert_eq!(status(&mut host), (true, false, true));
}

#[test]
fn should_limit_the_messages_of_each_call_as_the_network_does() {
    let mut host = MemoryHost::new();
    for _ in 0..2 {
        host.serve(|ctx| (0..16).try_for_each(|number: u8| ctx.publish(&[number])))
            .expect("expected each call to publish as many as it may");
        assert_eq!(host.messages.len(), 16);
    }
    let failed = host.serve(|ctx| {
        ctx.publish(b"lost")?;
        Err::<(), _>(Error::new(1, "no"))
    });
    assert!(failed.is_err());
    assert!(host.messages.is_empty());

    let publish = |length| HostRequest::PublishMessage {
        message: vec![0; length],
    };
    let refused = |host: &mut MemoryHost, length, expected: ContractRequestRefusal| {
        let answer = host.answer(publish(length));
        assert_eq!(
            answer.expect_err("expected a refusal").to_string(),
            Refusal::from(expected).to_string()
        );
    };
    refused(&mut host, 1_025, ContractRequestRefusal::TooLong);
    for _ in 0..16 {
        host.answer(publish(1_024)).expect("expected an answer");
    }
    refused(&mut host, 0, ContractRequestRefusal::TooManyWrites);
    host.context.signer = None;
    refused(&mut host, 0, ContractRequestRefusal::Unavailable);
}
