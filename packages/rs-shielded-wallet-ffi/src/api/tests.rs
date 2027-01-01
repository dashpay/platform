use std::future::Future;

use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::{
    blocking, create_transfer, host_abandon, host_new, hosts, initialize, on_wallet, poll,
    release_transfer_hold, release_unreadable_transfer_hold, run, set_document_directory,
    shielded_withdraw, transfer_hold, unshield, Stake,
};
use crate::session::{SessionError, SessionResult};

/// Run a call that moves no value.
fn block_on<T: Send + 'static>(
    future: impl Future<Output = SessionResult<T>> + Send + 'static,
) -> SessionResult<T> {
    run(Stake::Nothing, |runtime| runtime.spawn(future))
}

fn seed() -> Zeroizing<String> {
    Zeroizing::new("ab".repeat(64))
}

fn assert_not_sent<T: std::fmt::Debug>(result: SessionResult<T>) {
    assert!(
        matches!(result, Err(SessionError::NotSent { .. })),
        "{result:?}"
    );
}

fn assert_maybe_sent<T: std::fmt::Debug>(result: SessionResult<T>) {
    assert!(
        matches!(result, Err(SessionError::MaybeSent(_))),
        "{result:?}"
    );
}

fn assert_failed<T: std::fmt::Debug>(result: SessionResult<T>) {
    assert!(matches!(result, Err(SessionError::Failed(_))), "{result:?}");
}

#[test]
fn should_class_a_spend_that_panicked_as_maybe_sent() {
    for stake in [Stake::Payment, Stake::Confirmation] {
        assert_maybe_sent(run::<()>(stake, |runtime| {
            runtime.spawn(async { panic!("after the broadcast") })
        }));
    }
}

#[test]
fn should_class_a_spend_whose_failure_the_wallet_did_not_class_as_maybe_sent() {
    assert_maybe_sent(on_wallet::<_, (), _>(
        Stake::Payment,
        host_new(),
        Ok(()),
        |_, ()| async { Err("a failure without a class".into()) },
    ));
}

#[test]
fn should_class_another_call_that_panicked_as_failed() {
    assert_failed(block_on::<()>(async { panic!("a bug") }));
}

#[test]
fn should_give_an_error_when_a_call_cannot_be_started() {
    // What Tokio does when the system refuses it another thread.
    let no_thread = |_: &Runtime| -> JoinHandle<SessionResult<()>> { panic!("no thread left") };
    assert_failed(run(Stake::Nothing, no_thread));
    for stake in [Stake::Payment, Stake::Confirmation] {
        assert_maybe_sent(run(stake, no_thread));
    }
}

#[test]
fn should_refuse_a_call_from_inside_a_tokio_runtime() {
    Runtime::new().expect("a runtime").block_on(async {
        assert_failed(block_on(async { Ok(()) }));
        assert_failed(blocking(Ok(()), |()| Ok(())));
        // Refused before it started, so the payment was not sent.
        assert_not_sent(run(Stake::Payment, |runtime| {
            runtime.spawn(async { Ok(()) })
        }));
        // An earlier call may have sent the transfer this one would confirm.
        assert_maybe_sent(run(Stake::Confirmation, |runtime| {
            runtime.spawn(async { Ok(()) })
        }));
    });
}

#[test]
fn should_class_a_spend_refused_before_the_wallet_as_not_sent() {
    let host = host_new();
    let (alias, amount) = (|| "nobody".to_string(), || "5".to_string());
    assert_not_sent(unshield(host, Ok((alias(), "x".into(), amount(), seed()))));
    assert_not_sent(shielded_withdraw(
        host,
        Ok((alias(), "y".into(), amount(), 1, seed())),
    ));
    // Nor did a call go out whose arguments or host were no good.
    assert_not_sent(unshield(host, Err("not text".into())));
    assert_not_sent(unshield(
        u64::MAX,
        Ok((alias(), "x".into(), amount(), seed())),
    ));
}

#[test]
fn should_never_call_a_confirmation_unsent_when_its_wallet_is_not_open() {
    // The retained id of an earlier process, whose transfer may have gone out.
    let arguments = || ("nobody".to_string(), "p-1".to_string(), seed());
    assert_maybe_sent(create_transfer(host_new(), Ok(arguments())));
    assert_maybe_sent(create_transfer(u64::MAX, Ok(arguments())));
    assert_maybe_sent(create_transfer(host_new(), Err("not text".into())));
}

#[test]
fn should_open_nothing_for_a_host_that_went_away() {
    let host = host_new();
    let owner = hosts().owners.get(&host).cloned().expect("a host");
    host_abandon(host);
    host_abandon(host);
    assert_ne!(host_new(), host);
    assert_failed(poll(host, Ok("late".into())));

    // Refused before any folder is made, by the number and by the owner a call already had.
    set_document_directory(Ok("unused".into())).expect("a folder name");
    let arguments = || (seed(), 0, "late".into(), "testnet".into(), String::new(), 0);
    assert_failed(initialize(host, Ok(arguments())));
    let (seed, account, alias, network, node, port) = arguments();
    let late = block_on(crate::session::initialize(
        owner, seed, account, alias, network, node, port,
    ));
    assert!(
        matches!(&late, Err(SessionError::Failed(reason)) if reason.contains("is gone")),
        "{late:?}"
    );
}

#[test]
fn should_fail_a_hold_call_as_one_that_moves_no_value() {
    let host = host_new();
    let alias = || "nobody".to_string();
    assert_failed(transfer_hold(host, Ok(alias())));
    assert_failed(release_unreadable_transfer_hold(host, Ok((alias(), true))));
    assert_failed(release_transfer_hold(
        host,
        Ok((alias(), 0, "ab".repeat(32), true)),
    ));
    // Refused for the txid, before the wallet is looked for.
    let malformed = release_transfer_hold(host, Ok((alias(), 0, "ab".into(), true)));
    assert!(
        matches!(&malformed, Err(SessionError::Failed(reason)) if reason.contains("txid")),
        "{malformed:?}"
    );
}
