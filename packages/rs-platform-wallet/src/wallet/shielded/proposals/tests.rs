use std::collections::HashSet;

use std::assert_matches;

use super::{ProposedTransfer, ShieldedProposalRefusal, ShieldedProposals};
use crate::error::{PaymentDelivery, PlatformWalletError};

fn transfer(amount: u64) -> ProposedTransfer {
    ProposedTransfer {
        account: 0,
        recipient: [1; 43],
        amount,
        memo: [0; 36],
        fee: 9,
        plan_digest: [2; 32],
    }
}

fn seed() -> Result<(), String> {
    Ok(())
}

fn never_asked() -> Result<(), String> {
    panic!("the signing material of a proposal that cannot be sent was read")
}

/// The answer to an id the book does not hold.
fn assert_may_have_been_sent(result: Result<(ProposedTransfer, ()), ShieldedProposalRefusal>) {
    assert_matches!(
        result,
        Err(ShieldedProposalRefusal {
            delivery: PaymentDelivery::MaybeSent,
            proposal_stands: false,
            ..
        })
    );
}

#[test]
fn should_name_every_proposal_differently() {
    let ids: HashSet<String> = (0..100)
        .map(|_| ShieldedProposals::default().add(transfer(7)).unwrap().id)
        .collect();
    assert_eq!(ids.len(), 100);
}

#[test]
fn should_give_a_proposal_out_once() {
    let book = ShieldedProposals::default();
    let proposal = book.add(transfer(7)).unwrap();
    assert_eq!(proposal.fee, 9);
    assert_eq!(book.take(&proposal.id, seed), Ok((transfer(7), ())));
    // While it is being sent, and after it was.
    assert_may_have_been_sent(book.take(&proposal.id, never_asked));
}

#[test]
fn should_not_call_a_proposal_of_an_earlier_session_unsent() {
    let earlier = ShieldedProposals::default().add(transfer(7)).unwrap();
    let book = ShieldedProposals::default();
    book.add(transfer(8)).unwrap();
    assert_may_have_been_sent(book.take(&earlier.id, never_asked));
}

#[test]
fn should_keep_a_proposal_that_could_not_be_signed() {
    let book = ShieldedProposals::default();
    let id = book.add(transfer(7)).unwrap().id;
    assert_eq!(
        book.take(&id, || Err::<(), _>("not a mnemonic")),
        Err(ShieldedProposalRefusal {
            reason: "not a mnemonic".into(),
            delivery: PaymentDelivery::NotSent,
            proposal_stands: true,
        })
    );
    assert!(book.take(&id, seed).is_ok());
}

#[test]
fn should_keep_a_proposal_the_wallet_can_still_send() {
    let book = ShieldedProposals::default();
    let id = book.add(transfer(7)).unwrap().id;
    let (taken, ()) = book.take(&id, seed).unwrap();
    let error =
        PlatformWalletError::ShieldedNoRecordedAnchor("not synced".into()).before_dispatch();
    assert!(error.is_retryable());
    assert!(book.failed(&id, taken, &error).proposal_stands);
    assert!(book.take(&id, seed).is_ok());
}

#[test]
fn should_keep_answering_that_a_refused_proposal_was_not_sent() {
    let book = ShieldedProposals::default();
    let id = book.add(transfer(7)).unwrap().id;
    let (taken, ()) = book.take(&id, seed).unwrap();
    let error = PlatformWalletError::ShieldedPlanChanged {
        fresh_selection: None,
    }
    .before_dispatch();
    let refusal = book.failed(&id, taken, &error);
    assert_eq!(refusal.delivery, PaymentDelivery::NotSent);
    assert!(!refusal.proposal_stands);
    for _ in 0..2 {
        assert_eq!(book.take(&id, never_asked), Err(refusal.clone()));
    }
}

#[test]
fn should_forget_a_proposal_that_may_have_been_sent() {
    let book = ShieldedProposals::default();
    let id = book.add(transfer(7)).unwrap().id;
    let (taken, ()) = book.take(&id, seed).unwrap();
    let error = PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "transfer",
        reason: "no answer".into(),
        refusal: None,
    };
    let refusal = book.failed(&id, taken, &error);
    assert_eq!(refusal.delivery, PaymentDelivery::MaybeSent);
    assert!(!refusal.proposal_stands);
    assert_may_have_been_sent(book.take(&id, never_asked));
}

#[test]
fn should_not_call_a_proposal_sent_while_another_confirmation_of_it_is_being_signed() {
    let book = ShieldedProposals::default();
    let id = book.add(transfer(7)).unwrap().id;
    let (signing, started) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        let first = threads.spawn(|| {
            book.take(&id, || {
                signing.send(()).unwrap();
                // Long enough for the second confirmation to reach the book.
                std::thread::sleep(std::time::Duration::from_millis(100));
                Err::<(), _>("not a mnemonic")
            })
        });
        started.recv().unwrap();
        assert!(book.take(&id, seed).is_ok());
        assert!(first.join().unwrap().unwrap_err().proposal_stands);
    });
}
