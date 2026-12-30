use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::wallet_with_signing_keys;
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::WriteEvidence;

/// An identity this wallet does not hold: its balance is not read after a write.
fn payer() -> Identifier {
    identifier(0xBB)
}

/// Every token write ends here. What its wait established reaches the caller whole, beside
/// the result the wait returned, under the step it is handed. Which step a write hands in is
/// its builder's to say (`write_step`, with its own test).
#[tokio::test]
async fn should_return_the_evidence_of_a_token_writes_wait_beside_its_result() {
    let wallet = wallet_with_signing_keys().await;

    for step in [
        WriteStep::TokenClaim,
        WriteStep::TokenMint,
        WriteStep::TokenBurn,
        WriteStep::TokenFreeze,
        WriteStep::TokenUnfreeze,
        WriteStep::TokenDestroyFrozenFunds,
        WriteStep::TokenPause,
        WriteStep::TokenResume,
        WriteStep::TokenDirectPurchase,
        WriteStep::TokenSetPrice,
        WriteStep::TokenTransfer,
    ] {
        let written = wallet
            .identity()
            .settle_token_write(&payer(), step, Ok(full_wait(7u64)))
            .await
            .expect("the write succeeded");

        assert_eq!(
            written,
            Written {
                value: 7,
                evidence: WriteEvidence::waited(step, full_wait(())),
            }
        );
    }
}

/// A token write that failed stays the error it was: there is no evidence to hand back.
#[tokio::test]
async fn should_keep_the_error_of_a_token_write_that_failed() {
    let wallet = wallet_with_signing_keys().await;

    let failed = wallet
        .identity()
        .settle_token_write::<u64>(
            &payer(),
            WriteStep::TokenMint,
            Err(dash_sdk::Error::Generic("refused".to_string())),
        )
        .await;

    assert_matches!(failed, Err(dash_sdk::Error::Generic(message)) if message == "refused");
}
