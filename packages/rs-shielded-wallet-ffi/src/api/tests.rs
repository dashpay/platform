use tokio::runtime::Runtime;

use super::{block_on, blocking, spend, DashError};

#[test]
fn should_class_a_spend_that_panicked_as_maybe_sent() {
    let result = spend::<()>(async { panic!("after the broadcast") });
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
        let result = spend(async { Ok(()) });
        assert!(
            matches!(result, Err(DashError::NotSent { .. })),
            "{result:?}"
        );
    });
}

#[test]
fn should_class_a_spend_refused_before_the_wallet_as_not_sent() {
    let unshield = super::unshield("nobody".into(), "x".into(), "0".into(), "words".into());
    assert!(
        matches!(unshield, Err(DashError::NotSent { .. })),
        "{unshield:?}"
    );
    let seed = "ab".repeat(64);
    let transfer = super::create_transfer("nobody".into(), "p-1".into(), seed.clone());
    assert!(
        matches!(transfer, Err(DashError::NotSent { .. })),
        "{transfer:?}"
    );
    let withdraw = super::shielded_withdraw("nobody".into(), "y".into(), "5".into(), 1, seed);
    assert!(
        matches!(withdraw, Err(DashError::NotSent { .. })),
        "{withdraw:?}"
    );
}
