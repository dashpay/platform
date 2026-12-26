use crate::{
    case,
    context::{CaseContext, WriteKind},
    core::asset_lock::AssetLockKind,
    identity::{IdentityOptions, TestIdentity},
    runner::{Case, Funding::AssetLock, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{ensure, Result};
use dash_sdk::platform::Fetch;
use dash_sdk::platform::{
    transition::{
        top_up_identity::TopUpIdentityWithWaitResult, transfer::TransferToIdentityWithWaitResult,
    },
    types::identity::PublicKeyHash,
};
use dpp::prelude::{Identifier, Identity};
use dpp::{
    identity::{
        accessors::IdentityGettersV0,
        identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0,
    },
    native_bls::NativeBlsModule,
    state_transition::identity_create_transition::{
        methods::IdentityCreateTransitionMethodsV0, IdentityCreateTransition,
    },
};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "identities::should_prove_an_unknown_identity_is_absent",
            Smoke,
            ["proofs#4"],
            absent
        ),
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[AssetLock(1_000_000)],
            steps: &["create", "fetch by id", "fetch by public key hash"],
            ..case!(
                "identities::should_create_an_identity_from_an_instant_asset_lock",
                Smoke,
                ["Identity#1", "Identity#6", "Identity#7", "proofs#3"],
                create
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 2,
            funding: &[AssetLock(1_000_000), AssetLock(1_000_000)],
            ..case!(
                "identities::should_top_up_an_identity",
                Smoke,
                ["Identity#12"],
                top_up
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 2,
            funding: &[AssetLock(1_000_000), AssetLock(1_000_000)],
            ..case!(
                "identities::should_transfer_credits_between_identities",
                Smoke,
                ["Identity#15"],
                transfer
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[AssetLock(197_000)],
            ..case!(
                "identities::should_refuse_an_identity_funded_below_the_minimum",
                Smoke,
                ["Identity#2"],
                underfunded
            )
        },
    ]
}

async fn absent(ctx: Arc<CaseContext>) -> Result<()> {
    let id = Identifier::from(rand::random::<[u8; 32]>());
    ensure!(
        Identity::fetch(&ctx.e2e().sdk, id).await?.is_none(),
        "Unexpected result for {id}"
    );
    Ok(())
}

async fn create(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("create")?;
    let user = ctx
        .new_identity_with(IdentityOptions {
            funding_duffs: 1_000_000,
            kind: AssetLockKind::Instant,
            allow_tight_funding: false,
        })
        .await?;
    let sdk = &ctx.e2e().sdk;
    ctx.step("fetch by id")?;
    let fetched = ctx
        .eventually("created identity", || async {
            Ok(Identity::fetch(sdk, user.identity.id()).await?)
        })
        .await?;
    ensure!(
        fetched == user.identity,
        "Fetched identity differs from created identity"
    );
    ctx.step("fetch by public key hash")?;
    let hash = user.keys[0].0.public_key_hash()?;
    let by_hash = ctx
        .eventually("identity by public key hash", || async {
            Ok(Identity::fetch(sdk, PublicKeyHash(hash)).await?)
        })
        .await?;
    ensure!(
        by_hash == fetched,
        "Identity by hash differs from identity by id"
    );
    Ok(())
}

async fn balance(ctx: &CaseContext, id: Identifier, expected: u64) -> Result<()> {
    ctx.eventually("updated credit balance", || async {
        Ok(Identity::fetch(&ctx.e2e().sdk, id)
            .await?
            .filter(|i| i.balance() == expected)
            .map(|_| ()))
    })
    .await
}

async fn top_up(ctx: Arc<CaseContext>) -> Result<()> {
    let user = ctx.new_identity(1_000_000).await?;
    let lock = ctx.asset_lock(1_000_000, AssetLockKind::Any).await?;
    ctx.permit_broadcast()?;
    let waited = user
        .identity
        .top_up_identity_with_private_key_with_wait_result(
            &ctx.e2e().sdk,
            lock.proof,
            &lock.one_time_key,
            None,
        )
        .await?;
    ctx.accept(&waited, WriteKind::IdentityTopUp)?;
    let before = user.identity.balance();
    ensure!(
        waited.value > before && waited.value - before < 1_000_000_000,
        "Unexpected balance after top-up"
    );
    balance(&ctx, user.identity.id(), waited.value).await
}

async fn transfer(ctx: Arc<CaseContext>) -> Result<()> {
    let from = ctx.new_identity(1_000_000).await?;
    let to = ctx.new_identity(1_000_000).await?.identity;
    let amount = 300_000;
    ctx.permit_broadcast()?;
    let waited = from
        .identity
        .transfer_credits_with_wait_result(
            &ctx.e2e().sdk,
            to.id(),
            amount,
            Some(&from.keys[3].0),
            from.signer,
            None,
        )
        .await?;
    ctx.accept(&waited, WriteKind::CreditTransfer)?;
    let (sender, recipient) = waited.value;
    ensure!(
        recipient.checked_sub(to.balance()) == Some(amount)
            && from
                .identity
                .balance()
                .checked_sub(sender)
                .is_some_and(|n| n > amount),
        "Unexpected transfer balances"
    );
    balance(&ctx, from.identity.id(), sender).await?;
    balance(&ctx, to.id(), recipient).await
}

async fn underfunded(ctx: Arc<CaseContext>) -> Result<()> {
    let lock = ctx.asset_lock(197_000, AssetLockKind::Any).await?;
    let pv = ctx.e2e().sdk.version();
    let user = TestIdentity::for_lock(&lock, pv)?;
    let transition = IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
        &user.identity,
        lock.proof,
        &lock.one_time_key.inner.to_bytes()[..],
        &user.signer,
        &NativeBlsModule,
        0,
        pv,
    )
    .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(10530)?;
    Ok(())
}
