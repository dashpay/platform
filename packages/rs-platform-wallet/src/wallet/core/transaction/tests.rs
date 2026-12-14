use std::sync::Arc;

use crate::wallet::core::{core_fee_rate, core_transaction_builder};
use async_trait::async_trait;
use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSignature};
use dashcore::{Address as DashAddress, Network};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::signer::{Signer, SignerMethod};
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::DerivationPath;
use tokio::sync::Barrier;

use crate::broadcaster::TransactionBroadcaster;
use crate::test_support::{
    funded_wallet_manager, funded_wallet_manager_dual_standard, funded_wallet_manager_with_contact,
    funded_wallet_manager_with_outputs, AlwaysMaybeSentBroadcaster, AlwaysOkBroadcaster,
    AlwaysRejectedBroadcaster, WalletSigner,
};
use key_wallet::wallet::managed_wallet_info::fee::{estimate_tx_size, FeeRate};

use crate::wallet::core::transaction::{modeled_output_script, MAX_STANDARD_TX_INPUTS};
use crate::wallet::core::CoreWallet;
use crate::PlatformWalletError;

fn preference(account_type: StandardAccountType) -> AccountTypePreference {
    match account_type {
        StandardAccountType::BIP44Account => AccountTypePreference::BIP44,
        StandardAccountType::BIP32Account => AccountTypePreference::BIP32,
    }
}

async fn core<B: TransactionBroadcaster>(
    account_type: StandardAccountType,
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner) {
    let (manager, wallet_id, balance, signer) = funded_wallet_manager(account_type).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    (
        CoreWallet::new(sdk, manager, wallet_id, broadcaster, balance),
        signer,
    )
}

/// THE POOLED SEND (rust-dashcore#925/#929): `SEND_FUNDING_SOURCES` draws
/// from BOTH standard families when neither alone covers the payment,
/// records every contributing account on the ownership object, tolerates
/// the wallet having no DashPay accounts (the `AllDashpayReceivingFunds`
/// selector contributes nothing rather than erroring), and an abandon
/// releases the reservation on EVERY contributing account so an immediate
/// identical rebuild succeeds.
#[tokio::test]
async fn pooled_send_spans_families_and_abandon_releases_all() {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    // 1_000_000 exceeds either family's 700_000, so selection must pool.
    let finalized = core
        .finalize_transaction(
            payment_builder(40),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("pooled finalize must fund from both standard families");
    assert_eq!(
        finalized.funding_accounts().len(),
        2,
        "both standard families must contribute (and be recorded for release)"
    );
    assert!(
        finalized.transaction().input.len() >= 2,
        "a payment above either family's balance needs inputs from both"
    );

    // Abandon must release BOTH accounts' reservations: an identical
    // rebuild can only succeed if every pooled input returned to the pool.
    core.abandon_transaction(&finalized).await;
    let rebuilt = core
        .finalize_transaction(
            payment_builder(41),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("abandon must release every contributing account's reservation");
    core.abandon_transaction(&rebuilt).await;
}

/// The DashPay half of `SEND_FUNDING_SOURCES`, end to end: a payment larger
/// than BIP44 alone holds must reach into a real `DashpayReceivingFunds`
/// contact account, sign its inputs (DIP-15 `Normal256` derivation path),
/// and record that account for release. Without this, every lookup in the
/// pooled path could resolve `None` for contact accounts and the feature
/// would silently degrade to a BIP44+BIP32 send.
#[tokio::test]
async fn pooled_send_spends_dashpay_contact_funds() {
    let (manager, wallet_id, generation, signer, contact_account) =
        funded_wallet_manager_with_contact(&[700_000], &[700_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    let finalized = core
        .finalize_transaction(
            payment_builder(60),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("pooled finalize must reach contact funds");
    assert!(
        finalized.funding_accounts().contains(&contact_account),
        "the contact account must be recorded as a contributor, got {:?}",
        finalized.funding_accounts()
    );
    assert!(
        finalized
            .transaction()
            .input
            .iter()
            .all(|input| !input.script_sig.is_empty()),
        "every pooled input must be signed, including the DIP-15 contact input"
    );
    // BIP32 account 0 exists on the test wallet but holds nothing, so it is
    // OFFERED to selection and contributes no input. Contributors are
    // derived from the selected prevouts, so it must not be recorded —
    // otherwise release and registry bookkeeping would claim accounts that
    // never funded anything and scale with the address book.
    assert!(
        !finalized
            .funding_accounts()
            .contains(&key_wallet::account::AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP32Account,
            }),
        "an offered-but-unselected account must not be recorded as a contributor, got {:?}",
        finalized.funding_accounts()
    );

    // And releasing must reach the contact account too.
    core.abandon_transaction(&finalized).await;
    let rebuilt = core
        .finalize_transaction(
            payment_builder(61),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("abandon must release the contact account's reservation");
    core.abandon_transaction(&rebuilt).await;
}

/// A single-source call keeps the strict one-account contract: naming a
/// family with no funded account at the index errors instead of silently
/// funding from elsewhere.
#[tokio::test]
async fn single_source_missing_account_still_errors() {
    let (core, signer) = core(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let result = core
        .finalize_transaction(
            payment_builder(50),
            &[AccountTypePreference::BIP44],
            7, // no account at index 7
            &signer,
        )
        .await;
    assert!(
        matches!(result, Err(PlatformWalletError::WalletNotFound(_))),
        "explicit single-source misses must stay strict, got {result:?}"
    );
}

/// The coupling this getter exists to enforce: the total must come from the
/// same accounts `finalize_transaction` funds from, and the strictness rule
/// must match too. Nothing else pins that — the two are separate code paths
/// over the same rule, which is exactly how the host's hand-copy drifted in
/// the first place (support ticket 32081).
#[tokio::test]
async fn pooled_spendable_balance_reports_the_funding_set_and_stays_strict() {
    let (manager, wallet_id, generation, _signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    // The pooled selector sums BOTH standard families — the same set
    // `pooled_send_spans_families_and_abandon_releases_all` proves a build
    // draws on. An account counted here but skipped by the build (or the
    // reverse) breaks this number.
    assert_eq!(
        core.pooled_spendable_balance(&crate::SEND_FUNDING_SOURCES, 0)
            .await
            .expect("pooled balance"),
        1_400_000,
        "the pooled figure must be both families, and nothing else"
    );

    // A single-family selector sees only its own family.
    assert_eq!(
        core.pooled_spendable_balance(&[AccountTypePreference::BIP44], 0)
            .await
            .expect("bip44 balance"),
        700_000
    );

    // Strictness matches `single_source_missing_account_still_errors`: a
    // single-source miss is an error here too, never a silent `Ok(0)` that
    // the host would render as "insufficient funds" while the matching
    // `finalize` call says "no such account".
    let missed = core
        .pooled_spendable_balance(&[AccountTypePreference::BIP44], 7)
        .await;
    assert!(
        matches!(missed, Err(PlatformWalletError::WalletNotFound(_))),
        "a single-source miss must error as it does in finalize, got {missed:?}"
    );
}

/// The fee question, settled by building rather than by arithmetic: the
/// gross figure is NOT an amount a build accepts, and the net one is.
///
/// This is the failure review described — a host wiring "send max" to the
/// gross balance and passing it through verbatim relocates the shortfall
/// from the CoinJoin edge to the max-amount edge. Asserting only that
/// `max < gross` would not catch an estimate that is merely close; running
/// both numbers through `finalize_transaction` does.
#[tokio::test]
async fn pooled_max_sendable_is_an_amount_a_build_accepts() {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    let gross = core
        .pooled_spendable_balance(&crate::SEND_FUNDING_SOURCES, 0)
        .await
        .expect("gross balance");
    let max = core
        .pooled_max_sendable(&crate::SEND_FUNDING_SOURCES, 0, None)
        .await
        .expect("max sendable");
    assert!(
        max < gross,
        "the fee has to come off somewhere: gross {gross}, max {max}"
    );

    let spend = |amount: u64, tag: u8| {
        core_transaction_builder().add_output(
            &DashAddress::dummy(Network::Testnet, usize::from(tag)),
            amount,
        )
    };

    // The gross figure is unbuildable — the whole of review's point.
    let over = core
        .finalize_transaction(spend(gross, 70), &crate::SEND_FUNDING_SOURCES, 0, &signer)
        .await;
    assert!(
        over.is_err(),
        "the gross balance must not be offerable as an amount, got {over:?}"
    );

    // The net figure builds, and takes every UTXO with it.
    let finalized = core
        .finalize_transaction(spend(max, 71), &crate::SEND_FUNDING_SOURCES, 0, &signer)
        .await
        .expect("max sendable must be an amount a build accepts");
    assert_eq!(
        finalized.transaction().input.len(),
        2,
        "spending the maximum must draw on both funded accounts"
    );
    core.abandon_transaction(&finalized).await;
}

/// A UTXO that does not cover the fee its own input adds must be left out:
/// including it would LOWER the answer, so the maximum is a selection
/// problem, not a subtraction from the gross figure. Without this the doc's
/// "true maximum" claim is untested.
#[tokio::test]
async fn pooled_max_sendable_drops_utxos_that_cost_more_than_they_bring() {
    let sdk = || Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));

    let (manager, wallet_id, generation, _signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let plain = CoreWallet::new(
        sdk(),
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );
    let baseline = plain
        .pooled_max_sendable(&crate::SEND_FUNDING_SOURCES, 0, None)
        .await
        .expect("max sendable");

    // The same wallet plus one UTXO worth far less than the ~296 duffs its
    // input costs at the default rate.
    let (manager, wallet_id, generation, _signer) =
        funded_wallet_manager_dual_standard(&[700_000, 100], &[700_000]).await;
    let with_dust = CoreWallet::new(
        sdk(),
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    assert_eq!(
        with_dust
            .pooled_spendable_balance(&crate::SEND_FUNDING_SOURCES, 0)
            .await
            .expect("gross balance"),
        1_400_100,
        "the gross figure counts every spendable UTXO, dust included"
    );
    assert_eq!(
        with_dust
            .pooled_max_sendable(&crate::SEND_FUNDING_SOURCES, 0, None)
            .await
            .expect("max sendable"),
        baseline,
        "a UTXO that cannot pay for its own input must not move the maximum"
    );
}

/// The same cap promise at a rate that is not a whole number of duffs per
/// byte, where the selector's per-input rounding and a single rounding over
/// the whole transaction disagree.
///
/// The extra 575-duff UTXO is the trap: it survives the profitability
/// filter, is too small to make the top-500 cut, and is therefore invisible
/// to the estimate — but a maximum priced with whole-transaction rounding
/// leaves the selector a few duffs short of its own acceptance test, and it
/// closes that gap by taking this input as the 501st.
#[tokio::test]
async fn pooled_max_sendable_is_buildable_at_a_fractional_fee_rate() {
    let mut outputs = vec![10_000u64; MAX_STANDARD_TX_INPUTS];
    outputs.push(575);
    let (manager, wallet_id, generation, signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &outputs,
        )
        .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    let sources = &[AccountTypePreference::BIP44][..];
    let rate = FeeRate::new(1001);
    let max = core
        .pooled_max_sendable(sources, 0, Some(rate))
        .await
        .expect("max sendable");
    assert!(max > 0, "the pool is well above dust");

    let built = core
        .finalize_transaction(
            core_transaction_builder()
                .set_fee_rate(rate)
                .add_output(&DashAddress::dummy(Network::Testnet, 81), max),
            sources,
            0,
            &signer,
        )
        .await;
    assert!(
        built.is_ok(),
        "the reported maximum must build at the rate it was priced for: {:?}",
        built.err()
    );
}

/// The input cap, and the value of `MAX_STANDARD_TX_INPUTS` itself.
///
/// A wallet holding one UTXO more than a transaction can carry cannot spend
/// everything in one send, so a maximum computed from every eligible UTXO
/// names an amount no build could reach. Both halves are asserted by
/// building: the uncapped figure fails, the capped one succeeds with exactly
/// the cap's worth of inputs.
///
/// This is also what pins the mirrored constant, in the direction that can
/// break the API's promise: the build filled to the cap only succeeds if
/// key-wallet's private limit is at least the mirrored value, so raising the
/// mirror above key-wallet's reds this test (verified with 600). Lowering it
/// does not, and cannot — every assertion here is written in terms of the
/// mirror and moves with it — but under-reporting is safe, only stingy.
#[tokio::test]
async fn pooled_max_sendable_respects_the_input_cap() {
    // One more than a standard transaction can carry, each well above the
    // cost of its own input so none is dropped as unprofitable.
    let outputs = vec![1_000_000u64; MAX_STANDARD_TX_INPUTS + 1];
    let (manager, wallet_id, generation, signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &outputs,
        )
        .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    let sources = &[AccountTypePreference::BIP44][..];
    let gross = core
        .pooled_spendable_balance(sources, 0)
        .await
        .expect("gross balance");
    assert_eq!(
        gross,
        1_000_000 * (MAX_STANDARD_TX_INPUTS as u64 + 1),
        "the gross figure counts every UTXO, cap or no cap"
    );

    let max = core
        .pooled_max_sendable(sources, 0, None)
        .await
        .expect("max sendable");

    // The capped total, minus the fee for a transaction that full.
    let capped_value = 1_000_000 * MAX_STANDARD_TX_INPUTS as u64;
    assert!(
        max < capped_value,
        "the fee for {MAX_STANDARD_TX_INPUTS} inputs has to come off: max {max}"
    );

    let spend = |amount: u64, tag: u8| {
        core_transaction_builder().add_output(
            &DashAddress::dummy(Network::Testnet, usize::from(tag)),
            amount,
        )
    };

    // Anything needing the UTXO beyond the cap is unbuildable. The amount
    // has to be the one an UNCAPPED maximum would have offered — the gross
    // total minus the fee a build spending every UTXO would pay — so that
    // funds are sufficient and the cap is the only thing left to refuse.
    // `capped_value + 1` looks like the same test but is not: it leaves too
    // little for the 501-input fee, fails on funds first, and would keep
    // passing if key-wallet dropped its cap entirely.
    let uncapped_max = gross
        - core_fee_rate().calculate_fee(estimate_tx_size(MAX_STANDARD_TX_INPUTS + 1, 1, false));
    // Note it is BELOW `capped_value`: the fee of a 501-input build costs
    // more than the 1,000,000 duffs the 501st input brings. What makes it need that input is
    // that it is beyond what a 500-input build can pay for — which is
    // exactly the reported maximum.
    assert!(
        uncapped_max > max,
        "the uncapped amount must be past what a capped build can pay: {uncapped_max} vs {max}"
    );
    let over = core
        .finalize_transaction(spend(uncapped_max, 80), sources, 0, &signer)
        .await;
    match over {
        Err(PlatformWalletError::TransactionBuild(message)) => assert!(
            message.contains("Too many inputs"),
            "the refusal must be the input cap, not something else: {message}"
        ),
        other => panic!(
            "an amount requiring more than the cap must be refused for that reason, got {other:?}"
        ),
    }

    // The reported maximum builds, and fills the transaction exactly to the
    // cap — which is only true if the mirrored constant matches key-wallet's.
    let finalized = core
        .finalize_transaction(spend(max, 81), sources, 0, &signer)
        .await
        .expect("the capped maximum must be an amount a build accepts");
    assert_eq!(
        finalized.transaction().input.len(),
        MAX_STANDARD_TX_INPUTS,
        "spending the capped maximum must fill the transaction to the cap"
    );
    core.abandon_transaction(&finalized).await;
}

/// A fee rate the host may pass but the fee arithmetic cannot hold.
///
/// key-wallet multiplies `sat_per_kb * size_bytes` unchecked, and the rate
/// arrives as a `u64` chosen host-side and forwarded verbatim by
/// `core_wallet_pooled_max_sendable`. The iOS profile builds with
/// `panic = "abort"`, so an overflow inside that multiplication ends the
/// process rather than the call — it has to be refused before it happens,
/// and the largest representable rate must still compute.
#[tokio::test]
async fn pooled_max_sendable_refuses_a_fee_rate_that_would_overflow() {
    let (manager, wallet_id, generation, _signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[10_000_000],
        )
        .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );
    let sources = &[AccountTypePreference::BIP44][..];

    let refused = core
        .pooled_max_sendable(sources, 0, Some(FeeRate::new(u64::MAX)))
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::TransactionBuild(_))),
        "an unrepresentable fee rate must be an error, not a panic: {refused:?}"
    );

    // The boundary itself: the highest rate whose per-input fee still fits.
    // Every UTXO is priced out at a rate this large, so the answer is zero —
    // but it is an ANSWER, which is the point.
    let per_input =
        estimate_tx_size(1, 1, false).saturating_sub(estimate_tx_size(0, 1, false)) as u64;
    let highest = u64::MAX / per_input;
    assert_eq!(
        core.pooled_max_sendable(sources, 0, Some(FeeRate::new(highest)))
            .await
            .expect("the largest representable rate must still compute"),
        0,
        "no UTXO can outearn its own input cost at that rate"
    );
}

/// Covering the fee is not the same as being spendable: an output under the
/// dust threshold is refused by standard relay, so a maximum reported below
/// it names a payment that cannot be made. Both sides of the boundary.
#[tokio::test]
async fn pooled_max_sendable_reports_nothing_when_the_net_output_would_be_dust() {
    let fee = core_fee_rate().calculate_fee(estimate_tx_size(1, 1, false));
    let dust = modeled_output_script().dust_value().to_sat();

    let max_for = |funding: u64| async move {
        let (manager, wallet_id, generation, _signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &[funding],
            )
            .await;
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        CoreWallet::new(
            sdk,
            manager,
            wallet_id,
            Arc::new(AlwaysOkBroadcaster),
            generation,
        )
        .pooled_max_sendable(&[AccountTypePreference::BIP44][..], 0, None)
        .await
        .expect("max sendable")
    };

    assert_eq!(
        max_for(dust + fee - 1).await,
        0,
        "one duff short of a relayable output must report nothing sendable"
    );
    assert_eq!(
        max_for(dust + fee).await,
        dust,
        "exactly at the dust threshold is still sendable"
    );
}

/// The DashPay leg, and the exclusion the ticket turned on: contact funds
/// count toward the pooled figure, CoinJoin does not.
#[tokio::test]
async fn pooled_spendable_balance_counts_contacts_and_excludes_coinjoin() {
    let (manager, wallet_id, generation, _signer, _contact) =
        funded_wallet_manager_with_contact(&[700_000], &[700_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );
    assert_eq!(
        core.pooled_spendable_balance(&crate::SEND_FUNDING_SOURCES, 0)
            .await
            .expect("pooled balance"),
        1_400_000,
        "AllDashpayReceivingFunds must contribute the contact account's funds"
    );

    // A wallet whose money is ALL in CoinJoin: the wallet-level balance the
    // host used to gate on reports the full 10_000_000, the pooled figure
    // reports nothing, and the build agrees with the pooled figure. That
    // gap, on a 94 DASH wallet, is the whole of ticket 32081.
    let (manager, wallet_id, generation, _signer) =
        crate::test_support::funded_coinjoin_wallet_manager().await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let coinjoin_only = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );
    assert_eq!(
        coinjoin_only
            .pooled_spendable_balance(&crate::SEND_FUNDING_SOURCES, 0)
            .await
            .expect("pooled balance"),
        0,
        "CoinJoin is excluded from the send pool, so it must not be offered as spendable"
    );
}

/// A handle whose wallet was re-created under the same id since the
/// caller last checked funds nothing: the build is refused before it
/// reserves the new generation's inputs, which the old handle's
/// generation-bound release could never free.
#[tokio::test]
async fn should_reserve_nothing_when_finalizing_from_a_recreated_generation() {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[1_200_000]).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(AlwaysOkBroadcaster);
    let stale = CoreWallet::new(
        Arc::clone(&sdk),
        Arc::clone(&manager),
        wallet_id,
        Arc::clone(&broadcaster),
        generation,
    );
    let fresh_generation = Arc::new(crate::wallet::core::WalletGeneration::new());
    {
        let mut wm = manager.write().await;
        let (_, info) = wm
            .get_wallet_and_info_mut(&wallet_id)
            .expect("wallet present in manager");
        info.generation = Arc::clone(&fresh_generation);
    }

    let refused = stale
        .finalize_transaction(
            payment_builder(50),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "got {refused:?}"
    );
    // One coin: the re-created generation can only fund this if the
    // refused build left it unreserved.
    let fresh = CoreWallet::new(sdk, manager, wallet_id, broadcaster, fresh_generation);
    let funded = fresh
        .finalize_transaction(
            payment_builder(51),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("the refused build reserved nothing");
    fresh.abandon_transaction(&funded).await;
}

fn payment_builder(tag: u8) -> TransactionBuilder {
    core_transaction_builder().add_output(
        &DashAddress::dummy(Network::Testnet, usize::from(tag)),
        1_000_000,
    )
}

/// A DRAIN THAT CARRIES A MEMO, through the production finalize path.
///
/// The MAYAChain deposit shape: `SelectionStrategy::All` with the vault
/// destination plus a zero-value OP_RETURN memo. key-wallet used to accept
/// exactly one output under `All` ("requires exactly one output"), so the
/// memo made every whole-balance swap unbuildable — a caller had to guess
/// the fee and send an explicit amount instead. The engine now counts
/// value carriers and lets zero-value data outputs ride along; this pins
/// that the rust-dashcore revision THIS workspace builds against carries
/// that behaviour, since a pin regression leaves every other test green.
///
/// The amount given for the destination is 0: under `All` the engine sets
/// it, and 0 is what the hosts pass. The assertions are the ones a host
/// relies on: the build succeeds, the memo survives at value 0, and the
/// sole spendable output — the deliverable amount the FFI reports —
/// receives the entire balance minus the fee, with no change.
#[tokio::test]
async fn memo_bearing_drain_delivers_the_whole_balance_minus_fee() {
    let (core, signer) = core(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let destination = DashAddress::dummy(Network::Testnet, 7);
    let memo = b"=:MAYA.CACAO:maya1abc";
    let builder = core_transaction_builder()
        .set_selection_strategy(SelectionStrategy::All)
        .add_output(&destination, 0)
        .add_op_return(memo)
        .expect("memo is within the OP_RETURN limit");

    let finalized = core
        .finalize_transaction(builder, &[AccountTypePreference::BIP44], 0, &signer)
        .await
        .expect("a drain may carry a zero-value OP_RETURN memo beside its destination");

    let tx = finalized.transaction();
    let (memos, carriers): (Vec<_>, Vec<_>) = tx
        .output
        .iter()
        .partition(|out| out.script_pubkey.is_op_return());
    assert_eq!(
        carriers.len(),
        1,
        "exactly one spendable output: no change under a drain"
    );
    assert_eq!(memos.len(), 1, "the memo is on-chain");
    assert_eq!(
        memos[0].value, 0,
        "a data carrier claims none of the drained balance"
    );
    assert!(
        memos[0].script_pubkey.as_bytes().ends_with(memo),
        "the OP_RETURN carries the caller's memo bytes"
    );
    assert_eq!(carriers[0].script_pubkey, destination.script_pubkey());
    assert!(
        finalized.fee() > 0,
        "the memo bytes are priced into a real fee"
    );
    assert_eq!(
        carriers[0].value,
        10_000_000 - finalized.fee(),
        "the destination receives the fixture's whole balance minus the fee"
    );
}

/// `reservation_only` end to end IN THIS WORKSPACE. key-wallet covers
/// `add_funding_reservation_only` on its own side, but only this proves
/// the flag survives the crossing: it travels an FFI struct field, a
/// finalizer bool, and a key-wallet call, and a refactor that drops it
/// anywhere along that path leaves every other test in this repo green
/// while silently readmitting the >500-input build the flag exists to
/// prevent.
///
/// The account holds two UTXOs; the builder is seeded with exactly one.
/// Under the flag the build must spend that one and nothing else — and a
/// payment only the pair could cover must FAIL, which is the assertion that
/// actually proves the second UTXO was never offered to selection. The
/// unflagged control shows the same wallet funds it happily.
#[tokio::test]
async fn reservation_only_finalize_spends_only_the_seeded_inputs() {
    let account_type = StandardAccountType::BIP44Account;
    let (manager, wallet_id, generation, signer) =
        crate::test_support::funded_wallet_manager_with_outputs(account_type, &[900_000, 900_000])
            .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        manager,
        wallet_id,
        Arc::new(AlwaysOkBroadcaster),
        generation,
    );

    // One of the account's two spendable UTXOs, chosen by outpoint so the
    // pick is deterministic across runs.
    let seeded = {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        let wm = core.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&core.wallet_id())
            .expect("wallet present in manager");
        let height = info.core_wallet.last_processed_height();
        let account = info
            .core_wallet
            .first_bip44_managed_account()
            .expect("bip44 managed account");
        let mut utxos: Vec<key_wallet::Utxo> = account
            .spendable_utxos(height)
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(utxos.len(), 2, "fixture must fund two separate UTXOs");
        utxos.sort_by_key(|u| u.outpoint);
        utxos.remove(0)
    };

    // A payment neither UTXO covers alone. With the flag the unseeded one
    // is not a candidate, so selection must come up short.
    let err = core
        .finalize_transaction_with_options(
            payment_builder(60).add_inputs([seeded.clone()]),
            &[preference(account_type)],
            0,
            &signer,
            true,
        )
        .await
        .expect_err("the account's other UTXO must not be reachable under the flag");
    assert!(
        matches!(err, PlatformWalletError::CoreInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );

    // Within what the seeded input alone covers: exactly that input, and
    // the account's own change address still comes from its bookkeeping.
    let finalized = core
        .finalize_transaction_with_options(
            core_transaction_builder()
                .add_output(&DashAddress::dummy(Network::Testnet, 61), 500_000)
                .add_inputs([seeded.clone()]),
            &[preference(account_type)],
            0,
            &signer,
            true,
        )
        .await
        .expect("the seeded input alone covers this payment");
    let inputs = &finalized.transaction().input;
    assert_eq!(inputs.len(), 1, "only the seeded input may be spent");
    assert_eq!(
        inputs[0].previous_output, seeded.outpoint,
        "the spent input must be the seeded one"
    );
    core.abandon_transaction(&finalized).await;

    // Control: the same wallet, the same payment, no flag — proof the
    // shortfall above came from the restriction and not from the fixture.
    let pooled = core
        .finalize_transaction_with_options(
            payment_builder(62),
            &[preference(account_type)],
            0,
            &signer,
            false,
        )
        .await
        .expect("without the flag both UTXOs fund the payment");
    assert_eq!(
        pooled.transaction().input.len(),
        2,
        "the unflagged build must reach for both UTXOs"
    );
    core.abandon_transaction(&pooled).await;
}

#[tokio::test]
async fn concurrent_same_account_finalizers_cannot_reserve_the_same_input() {
    let account_type = StandardAccountType::BIP44Account;
    let (core, signer) = core(account_type, Arc::new(AlwaysOkBroadcaster)).await;
    let core = Arc::new(core);
    let barrier = Arc::new(Barrier::new(3));
    let mut tasks = Vec::new();
    for tag in [10, 11] {
        let core = Arc::clone(&core);
        let signer = signer.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            core.finalize_transaction(
                payment_builder(tag),
                &[preference(account_type)],
                0,
                &signer,
            )
            .await
        }));
    }
    barrier.wait().await;
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await);
    }
    let successes = results
        .iter()
        .filter(|result| matches!(result, Ok(Ok(_))))
        .count();
    let build_failures = results
        .iter()
        .filter(|result| {
            matches!(
                result,
                Ok(Err(PlatformWalletError::CoreInsufficientFunds { .. }))
            )
        })
        .count();
    assert_eq!((successes, build_failures), (1, 1));
}

struct FailingSigner;

#[async_trait]
impl Signer for FailingSigner {
    type Error = &'static str;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        Err("intentional signer failure")
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        Err("intentional signer failure")
    }
}

#[tokio::test]
async fn validation_and_signing_failures_do_not_strand_reservations() {
    let account_type = StandardAccountType::BIP44Account;
    let (core, signer) = core(account_type, Arc::new(AlwaysOkBroadcaster)).await;

    let validation = core
        .finalize_transaction(
            core_transaction_builder(),
            &[preference(account_type)],
            0,
            &signer,
        )
        .await;
    assert!(matches!(
        validation,
        Err(PlatformWalletError::TransactionBuild(_))
    ));

    let signing = core
        .finalize_transaction(
            payment_builder(20),
            &[preference(account_type)],
            0,
            &FailingSigner,
        )
        .await;
    assert!(matches!(
        signing,
        Err(PlatformWalletError::TransactionBuild(_))
    ));

    assert!(core
        .finalize_transaction(payment_builder(21), &[preference(account_type)], 0, &signer)
        .await
        .is_ok());
}

#[tokio::test]
async fn abandon_and_definitive_rejection_release_but_maybe_sent_retains() {
    let account_type = StandardAccountType::BIP44Account;
    let (rejection_core, signer) = core(account_type, Arc::new(AlwaysRejectedBroadcaster)).await;
    let abandoned = rejection_core
        .finalize_transaction(payment_builder(30), &[preference(account_type)], 0, &signer)
        .await
        .expect("finalize for abandon");
    rejection_core.abandon_transaction(&abandoned).await;

    let rejected = rejection_core
        .finalize_transaction(payment_builder(31), &[preference(account_type)], 0, &signer)
        .await
        .expect("reservation released by abandon");
    assert!(matches!(
        rejection_core
            .broadcast_finalized_transaction(&rejected)
            .await,
        Err(PlatformWalletError::TransactionBroadcast(_))
    ));
    assert!(rejection_core
        .finalize_transaction(payment_builder(32), &[preference(account_type)], 0, &signer)
        .await
        .is_ok());

    let (ambiguous_core, ambiguous_signer) =
        core(account_type, Arc::new(AlwaysMaybeSentBroadcaster)).await;
    let ambiguous = ambiguous_core
        .finalize_transaction(
            payment_builder(33),
            &[preference(account_type)],
            0,
            &ambiguous_signer,
        )
        .await
        .expect("finalize ambiguous send");
    assert!(matches!(
        ambiguous_core
            .broadcast_finalized_transaction(&ambiguous)
            .await,
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    ));
    assert!(matches!(
        ambiguous_core
            .finalize_transaction(
                payment_builder(34),
                &[preference(account_type)],
                0,
                &ambiguous_signer,
            )
            .await,
        Err(PlatformWalletError::CoreInsufficientFunds { .. })
    ));
}

const DASH: u64 = 100_000_000;
const SPARE: u64 = 5 * DASH;

/// A BIP44 core wallet holding a 1,000 DASH masternode collateral, locked
/// by the registration the wallet processed, and one 5 DASH coin.
async fn collateral_core() -> (
    CoreWallet<AlwaysOkBroadcaster>,
    WalletSigner,
    dashcore::OutPoint,
    dashcore::OutPoint,
) {
    let (manager, wallet_id, generation, signer, collateral, spare) =
        crate::test_support::wallet_manager_with_registered_collateral(
            StandardAccountType::BIP44Account,
            SPARE,
        )
        .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    (
        CoreWallet::new(
            sdk,
            manager,
            wallet_id,
            Arc::new(AlwaysOkBroadcaster),
            generation,
        ),
        signer,
        collateral,
        spare,
    )
}

fn largest_first_send(amount: u64) -> TransactionBuilder {
    core_transaction_builder()
        .set_selection_strategy(SelectionStrategy::LargestFirst)
        .add_output(&DashAddress::dummy(Network::Testnet, 90), amount)
}

/// Sending 1 DASH from a wallet holding a 1,000 DASH collateral and a
/// 5 DASH coin spends the 5 DASH coin. Largest-first would reach for the
/// collateral first, and the drain would sweep it, if the lock did not
/// keep it out of selection.
#[tokio::test]
async fn should_send_from_the_spare_coin_and_never_the_masternode_collateral() {
    let (core, signer, _collateral, spare) = collateral_core().await;

    let finalized = core
        .finalize_transaction(
            largest_first_send(DASH),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("the spare coin covers 1 DASH");
    let inputs: Vec<_> = finalized
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs, vec![spare], "only the spare coin may be spent");
    core.abandon_transaction(&finalized).await;

    let drain = core
        .finalize_transaction(
            core_transaction_builder()
                .set_selection_strategy(SelectionStrategy::All)
                .add_output(&DashAddress::dummy(Network::Testnet, 91), 0),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("the drain spends the spare coin");
    let inputs: Vec<_> = drain
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(
        inputs,
        vec![spare],
        "a drain must leave the collateral alone"
    );
    core.abandon_transaction(&drain).await;
}

/// A payment only the collateral could cover is refused rather than
/// funded from it.
#[tokio::test]
async fn should_refuse_a_send_only_the_masternode_collateral_could_cover() {
    let (core, signer, _collateral, _spare) = collateral_core().await;
    let err = core
        .finalize_transaction(
            largest_first_send(6 * DASH),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect_err("6 DASH needs the collateral");
    assert!(
        matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}

/// The spendable pool and the max-sendable figure count the spare coin
/// only, so a host offering "send max" never offers the collateral.
#[tokio::test]
async fn should_leave_the_masternode_collateral_out_of_max_sendable() {
    let (core, _signer, _collateral, _spare) = collateral_core().await;
    let sources = [AccountTypePreference::BIP44];
    assert_eq!(
        core.pooled_spendable_balance(&sources[..], 0)
            .await
            .expect("pooled balance"),
        SPARE
    );
    let fee = core_fee_rate().calculate_fee(estimate_tx_size(1, 1, false));
    assert_eq!(
        core.pooled_max_sendable(&sources[..], 0, None)
            .await
            .expect("max sendable"),
        SPARE - fee,
        "max sendable is the spare coin less the fee of spending it alone"
    );
}

/// A caller-seeded copy of the collateral is dropped, not spent: a
/// reservation-only build seeded with nothing but the collateral has
/// nothing to fund from.
#[tokio::test]
async fn should_not_spend_a_seeded_masternode_collateral() {
    let (core, signer, collateral, _spare) = collateral_core().await;
    let seeded = {
        let wm = core.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&core.wallet_id())
            .expect("wallet present in manager");
        info.core_wallet
            .first_bip44_managed_account()
            .expect("bip44 managed account")
            .utxos
            .get(&collateral)
            .cloned()
            .expect("the wallet holds its collateral")
    };
    let err = core
        .finalize_transaction_with_options(
            largest_first_send(DASH).add_inputs([seeded]),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
            true,
        )
        .await
        .expect_err("the seeded collateral must not fund the send");
    assert!(
        matches!(err, PlatformWalletError::CoreInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}

/// Unlocking the collateral hands it back to coin selection:
/// largest-first then spends it.
#[tokio::test]
async fn should_spend_the_masternode_collateral_after_an_explicit_unlock() {
    let (core, signer, collateral, _spare) = collateral_core().await;
    {
        let mut wm = core.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&core.wallet_id())
            .expect("wallet present in manager");
        assert!(info.core_wallet.unlock_outpoint(&collateral));
    }
    let finalized = core
        .finalize_transaction(
            largest_first_send(DASH),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect("the unlocked collateral funds the send");
    let inputs: Vec<_> = finalized
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(
        inputs,
        vec![collateral],
        "largest-first takes the collateral"
    );
    core.abandon_transaction(&finalized).await;
}

const BIP44: [AccountTypePreference; 1] = [AccountTypePreference::BIP44];

/// A BIP44 wallet holding one final coin per value in `outputs`.
async fn core_with_coins(outputs: &[u64]) -> (CoreWallet<AlwaysOkBroadcaster>, WalletSigner) {
    let (manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    (
        CoreWallet::new(
            sdk,
            manager,
            wallet_id,
            Arc::new(AlwaysOkBroadcaster),
            generation,
        ),
        signer,
    )
}

/// Sets the finality of the BIP44 coin worth `value` and returns the coin
/// as the wallet then holds it: still in the mempool (`false, false`) or
/// InstantSend-locked there (`false, true`).
async fn set_coin_finality<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    value: u64,
    is_confirmed: bool,
    is_instantlocked: bool,
) -> key_wallet::Utxo {
    let mut manager = core.wallet_manager.write().await;
    let info = manager
        .get_wallet_info_mut(&core.wallet_id())
        .expect("wallet present in manager");
    let account = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("bip44 account");
    let utxo = account
        .utxos
        .values_mut()
        .find(|utxo| utxo.value() == value)
        .expect("a coin of that value");
    utxo.is_confirmed = is_confirmed;
    utxo.is_instantlocked = is_instantlocked;
    utxo.clone()
}

fn payment(tag: u8, amount: u64) -> TransactionBuilder {
    core_transaction_builder().add_output(
        &DashAddress::dummy(Network::Testnet, usize::from(tag)),
        amount,
    )
}

/// A coin the network has neither confirmed nor InstantSend-locked is not
/// offered to selection.
#[tokio::test]
async fn should_not_spend_a_coin_that_is_not_final() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    let waiting = set_coin_finality(&core, 900_000, false, false).await;

    let finalized = core
        .finalize_transaction(payment(100, 300_000), &BIP44, 0, &signer)
        .await
        .expect("the final coin covers the payment");
    let inputs: Vec<_> = finalized
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs.len(), 1, "one coin covers the payment");
    assert_ne!(
        inputs[0], waiting.outpoint,
        "the coin that is not final must not be spent"
    );
    core.abandon_transaction(&finalized).await;
}

/// A payment the final coins cannot cover, and the waiting ones would, is
/// refused as waiting and not as a shortfall, from one source and from the
/// pooled sources alike.
#[tokio::test]
async fn should_report_funds_awaiting_finality_when_waiting_coins_would_cover_the_payment() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    let single = core
        .finalize_transaction(payment(101, 1_000_000), &BIP44, 0, &signer)
        .await
        .expect_err("the final coin alone cannot cover the payment");
    assert!(
        matches!(
            single,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected the waiting coin to be named, got {single:?}"
    );

    let pooled = core
        .finalize_transaction(
            payment(102, 1_000_000),
            &crate::SEND_FUNDING_SOURCES,
            0,
            &signer,
        )
        .await
        .expect_err("the final coin alone cannot cover the pooled payment");
    assert!(
        matches!(
            pooled,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected the waiting coin to be named, got {pooled:?}"
    );
}

/// A payment no coin of the wallet could cover stays a shortfall: waiting
/// would not help.
#[tokio::test]
async fn should_keep_insufficient_funds_when_waiting_coins_would_not_cover_the_payment() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    let err = core
        .finalize_transaction(payment(103, 5_000_000), &BIP44, 0, &signer)
        .await
        .expect_err("no coin of the wallet covers the payment");
    assert!(
        matches!(err, PlatformWalletError::CoreInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}

/// The refused payment builds once the network InstantSend-locks the
/// waiting coin; a block is not needed.
#[tokio::test]
async fn should_spend_the_coin_once_it_is_instant_locked() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    let err = core
        .finalize_transaction(payment(104, 1_000_000), &BIP44, 0, &signer)
        .await
        .expect_err("the coin is not final yet");
    assert!(
        matches!(err, PlatformWalletError::CoreFundsAwaitingFinality { .. }),
        "expected a waiting refusal, got {err:?}"
    );

    set_coin_finality(&core, 900_000, false, true).await;
    let finalized = core
        .finalize_transaction(payment(104, 1_000_000), &BIP44, 0, &signer)
        .await
        .expect("an InstantSend-locked coin is final");
    assert_eq!(
        finalized.transaction().input.len(),
        2,
        "the payment needs both coins"
    );
    core.abandon_transaction(&finalized).await;
}

/// The trial that tells waiting from short reserves nothing: after the
/// refusal the final coin still funds a payment it covers.
#[tokio::test]
async fn should_build_again_after_an_awaiting_finality_refusal() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    let err = core
        .finalize_transaction(payment(105, 1_000_000), &BIP44, 0, &signer)
        .await
        .expect_err("the final coin alone cannot cover the payment");
    assert!(
        matches!(err, PlatformWalletError::CoreFundsAwaitingFinality { .. }),
        "expected a waiting refusal, got {err:?}"
    );

    let finalized = core
        .finalize_transaction(payment(106, 300_000), &BIP44, 0, &signer)
        .await
        .expect("the refusal must leave the final coin unreserved");
    core.abandon_transaction(&finalized).await;
}

/// The balance a host gates amount entry on counts the coins a build
/// selects from, so a coin that is not final is left out of it and of the
/// maximum, and counted again once it is InstantSend-locked.
#[tokio::test]
async fn should_count_only_final_coins_in_the_pooled_balance_and_max_sendable() {
    let (core, _signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    assert_eq!(
        core.pooled_spendable_balance(&BIP44, 0)
            .await
            .expect("balance"),
        600_000,
        "only the final coin is spendable"
    );
    let max = core
        .pooled_max_sendable(&BIP44, 0, None)
        .await
        .expect("max sendable");
    assert!(
        max > 0 && max < 600_000,
        "the maximum is the final coin less its fee, got {max}"
    );

    set_coin_finality(&core, 900_000, false, true).await;
    assert_eq!(
        core.pooled_spendable_balance(&BIP44, 0)
            .await
            .expect("balance"),
        1_500_000,
        "an InstantSend-locked coin is spendable"
    );
    let max_with_locked = core
        .pooled_max_sendable(&BIP44, 0, None)
        .await
        .expect("max sendable");
    assert!(
        max_with_locked > 600_000 && max_with_locked < 1_500_000,
        "the maximum is both coins less their fee, got {max_with_locked}"
    );
}

/// Coin control: a coin the caller chose by hand is not spent before it is
/// final either, and the refusal says the chosen coin is waiting.
#[tokio::test]
async fn should_report_awaiting_finality_for_a_seeded_coin_that_is_not_final() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    let seeded = set_coin_finality(&core, 900_000, false, false).await;

    let err = core
        .finalize_transaction_with_options(
            payment(107, 500_000).add_inputs([seeded]),
            &BIP44,
            0,
            &signer,
            true,
        )
        .await
        .expect_err("the only chosen coin is not final");
    assert!(
        matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected the chosen coin to be named as waiting, got {err:?}"
    );

    let seeded = set_coin_finality(&core, 900_000, false, true).await;
    let finalized = core
        .finalize_transaction_with_options(
            payment(107, 500_000).add_inputs([seeded.clone()]),
            &BIP44,
            0,
            &signer,
            true,
        )
        .await
        .expect("the chosen coin is final once InstantSend-locked");
    assert_eq!(
        finalized.transaction().input[0].previous_output,
        seeded.outpoint
    );
    core.abandon_transaction(&finalized).await;
}

/// A coin seeded while final and no longer final in the account (a reorg
/// dropped its confirmation) is refused before signing, the refusal
/// releases its reservation, and the same stale copy builds once the
/// account's coin is final again.
#[tokio::test]
async fn should_refuse_a_seeded_coin_that_lost_its_finality_after_seeding() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    let seeded = set_coin_finality(&core, 900_000, true, false).await;
    set_coin_finality(&core, 900_000, false, false).await;

    let err = core
        .finalize_transaction_with_options(
            payment(109, 500_000).add_inputs([seeded.clone()]),
            &BIP44,
            0,
            &signer,
            true,
        )
        .await
        .expect_err("the account's coin is no longer final");
    assert!(
        matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected the chosen coin to be named as waiting, got {err:?}"
    );

    set_coin_finality(&core, 900_000, false, true).await;
    let finalized = core
        .finalize_transaction_with_options(
            payment(109, 500_000).add_inputs([seeded.clone()]),
            &BIP44,
            0,
            &signer,
            true,
        )
        .await
        .expect("the refusal must leave the coin unreserved");
    assert_eq!(
        finalized.transaction().input[0].previous_output,
        seeded.outpoint
    );
    core.abandon_transaction(&finalized).await;
}

/// The wallet's own change in the mempool is trusted by key-wallet, which
/// counts it as spendable. It is still not final: the pooled balance and
/// maximum leave it out, and a payment that needs it is refused as waiting.
#[tokio::test]
async fn should_not_spend_the_wallets_own_trusted_change_before_it_is_final() {
    let (core, signer) = core_with_coins(&[900_000, 600_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;
    {
        let mut manager = core.wallet_manager.write().await;
        let info = manager
            .get_wallet_info_mut(&core.wallet_id())
            .expect("wallet present in manager");
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account");
        let change = account
            .utxos
            .values_mut()
            .find(|utxo| utxo.value() == 900_000)
            .expect("the waiting coin");
        change.is_trusted = true;
        assert_eq!(
            account
                .spendable_utxos(0)
                .iter()
                .map(|utxo| utxo.value())
                .sum::<u64>(),
            1_500_000,
            "key-wallet offers trusted change to selection"
        );
    }

    assert_eq!(
        core.pooled_spendable_balance(&BIP44, 0)
            .await
            .expect("balance"),
        600_000,
        "trusted change is not final"
    );
    let err = core
        .finalize_transaction(payment(110, 1_000_000), &BIP44, 0, &signer)
        .await
        .expect_err("the payment needs the trusted change");
    assert!(
        matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected the trusted change to be named as waiting, got {err:?}"
    );
}

/// A builder that did not come from `core_transaction_builder` is held to
/// final coins by the finalizer.
#[tokio::test]
async fn should_require_final_inputs_for_a_builder_made_outside_the_wallet() {
    let (core, signer) = core_with_coins(&[900_000]).await;
    set_coin_finality(&core, 900_000, false, false).await;

    #[expect(
        clippy::disallowed_methods,
        reason = "the case under test is a builder the wallet did not create"
    )]
    let builder = TransactionBuilder::new()
        .set_fee_rate(core_fee_rate())
        .add_output(&DashAddress::dummy(Network::Testnet, 108), 300_000);
    let err = core
        .finalize_transaction(builder, &BIP44, 0, &signer)
        .await
        .expect_err("the only coin is not final");
    assert!(
        matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 }
        ),
        "expected a waiting refusal, got {err:?}"
    );
}
