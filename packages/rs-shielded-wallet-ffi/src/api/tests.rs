use tokio::runtime::Runtime;
use zeroize::Zeroizing;

use super::{block_on, blocking, spend, DashError, WalletHost};
use crate::session::{self, confirmation_refused, spend_refused};

#[test]
fn should_class_a_spend_that_panicked_as_maybe_sent() {
    let result = spend::<()>(spend_refused, async { panic!("after the broadcast") });
    assert!(
        matches!(result, Err(DashError::MaybeSent { .. })),
        "{result:?}"
    );
}

#[test]
fn should_class_another_call_that_panicked_as_internal() {
    let result = block_on::<()>(async { panic!("a bug") });
    assert!(
        matches!(result, Err(DashError::Internal { .. })),
        "{result:?}"
    );
}

#[test]
fn should_refuse_a_call_from_inside_a_tokio_runtime() {
    Runtime::new().expect("a runtime").block_on(async {
        let result = block_on(async { Ok(()) });
        assert!(
            matches!(result, Err(DashError::Internal { .. })),
            "{result:?}"
        );
        let result = blocking(|| Ok(()));
        assert!(
            matches!(result, Err(DashError::Internal { .. })),
            "{result:?}"
        );
        // Refused before it started, so the payment was not sent.
        let result = spend(spend_refused, async { Ok(()) });
        assert!(
            matches!(result, Err(DashError::NotSent { .. })),
            "{result:?}"
        );
    });
}

#[test]
fn should_class_a_spend_refused_before_the_wallet_as_not_sent() {
    let unshield =
        WalletHost::new().unshield("nobody".into(), "x".into(), "0".into(), "words".into());
    assert!(
        matches!(unshield, Err(DashError::NotSent { .. })),
        "{unshield:?}"
    );
    let seed = "ab".repeat(64);
    let withdraw =
        WalletHost::new().shielded_withdraw("nobody".into(), "y".into(), "5".into(), 1, seed);
    assert!(
        matches!(withdraw, Err(DashError::NotSent { .. })),
        "{withdraw:?}"
    );
}

#[test]
fn should_never_call_a_confirmation_unsent_when_its_wallet_is_not_open() {
    // The retained id of an earlier process, whose transfer may have gone out.
    let transfer =
        WalletHost::new().create_transfer("nobody".into(), "p-1".into(), "ab".repeat(64));
    assert!(
        matches!(transfer, Err(DashError::MaybeSent { .. })),
        "{transfer:?}"
    );
    // Nor when the call cannot even start.
    Runtime::new().expect("a runtime").block_on(async {
        let result = spend(confirmation_refused, async { Ok(()) });
        assert!(
            matches!(result, Err(DashError::MaybeSent { .. })),
            "{result:?}"
        );
    });
}

#[test]
fn should_open_nothing_for_a_host_nobody_holds() {
    let host = WalletHost::new();
    let owner = host.owner.clone();
    drop(host);

    // Refused before any folder is made.
    super::set_document_directory("unused".into()).expect("a folder name");
    let late = block_on(session::initialize(
        owner,
        Zeroizing::new("ab".repeat(64)),
        0,
        "late".into(),
        "testnet".into(),
        String::new(),
        0,
    ));
    assert!(
        matches!(&late, Err(DashError::Internal { reason }) if reason.contains("is gone")),
        "{late:?}"
    );
}
