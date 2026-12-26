use super::documents;
use crate::{
    case,
    context::{CaseContext, WriteKind},
    core::{
        asset_lock::{AssetLock as Lock, AssetLockKind},
        masternodes::{self, MasternodeInfo},
    },
    identity::{IdentityOptions, TestIdentity},
    runner::{
        Case, Fixture,
        Funding::{AssetLock, UnbroadcastAssetLock},
        Requirement,
    },
    submit::{submit_expecting_refusal, Refusal, RefusalStage},
    wait,
};
use anyhow::{bail, ensure, Context, Result};
use dash_sdk::platform::{
    transition::{
        broadcast::BroadcastStateTransition, masternode_vote_keys::voter_identity_id,
        top_up_identity::TopUpIdentityWithWaitResult, transfer::TransferToIdentityWithWaitResult,
    },
    types::identity::PublicKeyHash,
    Fetch,
};
use dpp::{
    consensus::{state::state_error::StateError, ConsensusError},
    dashcore::{
        blockdata::transaction::special_transaction::provider_registration::ProviderRegistrationPayload,
        transaction::TransactionPayload, InstantLock, ProTxHash,
    },
    identifier::MasternodeIdentifiers,
    identity::{
        accessors::{IdentityGettersV0, IdentitySettersV0},
        identity_public_key::{
            accessors::v0::IdentityPublicKeyGettersV0,
            methods::hash::IdentityPublicKeyHashMethodsV0,
        },
        state_transition::asset_lock_proof::InstantAssetLockProof,
        IdentityPublicKey, KeyType, SecurityLevel,
    },
    native_bls::NativeBlsModule,
    platform_value::Value,
    prelude::{AssetLockProof, Identifier, Identity},
    state_transition::{
        identity_create_transition::{
            accessors::IdentityCreateTransitionAccessorsV0,
            methods::IdentityCreateTransitionMethodsV0, IdentityCreateTransition,
        },
        identity_credit_transfer_transition::{
            methods::IdentityCreditTransferTransitionMethodsV0, IdentityCreditTransferTransition,
        },
        identity_topup_transition::{
            methods::IdentityTopUpTransitionMethodsV0, IdentityTopUpTransition,
        },
        identity_update_transition::{
            methods::IdentityUpdateTransitionMethodsV0, IdentityUpdateTransition,
        },
        proof_result::StateTransitionProofResult,
        public_key_in_creation::accessors::{
            IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
        },
        StateTransition,
    },
};
use rand::{rngs::StdRng, SeedableRng};
use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

pub(crate) const LATER_BALANCE_TIMEOUT: Duration = Duration::from_secs(240);
#[cfg(test)]
pub(crate) const DRAINED_CASE: &str =
    "identities::should_let_a_drained_identity_pay_again_after_a_top_up";
// Enough to register the identity and too little for CheckTx's fee estimate of
// the large document, so that create is refused at admission. Both amounts are
// below the pool's usual floor. Protocol 16 registers post-quantum keys, which
// cost more.
const DRAINED_DUFFS: u64 = 595_000;
const DRAINED_DUFFS_BEFORE_PROTOCOL_16: u64 = 228_000;
const THREE_LOCK_TIMEOUT: Duration = Duration::from_secs(420);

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
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 0,
            funding: &[UnbroadcastAssetLock(1_000_000)],
            ..case!(
                "identities::should_refuse_an_identity_whose_instant_lock_signature_is_invalid",
                Full,
                ["Identity#3"],
                invalid_create
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 2,
            funding: &[AssetLock(1_000_000), AssetLock(1_000_000)],
            ..case!(
                "identities::should_refuse_an_identity_create_reusing_a_spent_asset_lock",
                Full,
                ["Identity#4"],
                spent_create
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[AssetLock(1_000_000)],
            ..case!(
                "identities::should_refuse_an_identity_whose_key_has_no_proof_of_possession",
                Full,
                ["Identity#5"],
                missing_key_proof
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 2,
            funding: &[AssetLock(1_000_000)],
            steps: &["create", "fetch by id"],
            ..case!(
                "identities::should_create_an_identity_from_a_chain_asset_lock",
                Full,
                ["Identity#8", "Identity#9"],
                create_chain
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 3,
            timeout: THREE_LOCK_TIMEOUT + LATER_BALANCE_TIMEOUT,
            funding: &[
                AssetLock(DRAINED_DUFFS),
                AssetLock(DRAINED_DUFFS_BEFORE_PROTOCOL_16),
                AssetLock(1_000_000),
            ],
            fixtures: &[Fixture::SharedDocumentsContract],
            steps: &["refuse while drained", "accept after top-up"],
            ..case!(
                "identities::should_let_a_drained_identity_pay_again_after_a_top_up",
                Full,
                ["Identity#10", "Identity#13"],
                drained
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[AssetLock(1_000_000), UnbroadcastAssetLock(1_000_000)],
            ..case!(
                "identities::should_refuse_a_top_up_whose_instant_lock_signature_is_invalid",
                Full,
                ["Identity#11"],
                invalid_top_up
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 3,
            timeout: THREE_LOCK_TIMEOUT,
            funding: &[
                AssetLock(1_000_000),
                AssetLock(1_000_000),
                AssetLock(1_000_000),
            ],
            ..case!(
                "identities::should_refuse_a_top_up_reusing_a_spent_asset_lock",
                Full,
                ["Identity#14"],
                spent_top_up
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 2,
            funding: &[AssetLock(1_000_000), AssetLock(1_000_000)],
            ..case!(
                "identities::should_refuse_a_credit_transfer_above_the_balance",
                Full,
                ["Identity#16"],
                overdraw
            )
        },
        Case {
            requires: &[Requirement::Faucet],
            core_blocks: 1,
            funding: &[AssetLock(2_000_000)],
            steps: &["add", "disable"],
            ..case!(
                "identities::should_add_and_disable_identity_keys",
                Full,
                ["Identity#17", "Identity#18"],
                update_keys
            )
        },
        case!(
            "identities::should_find_the_identities_of_masternodes",
            Full,
            ["Identity#19"],
            masternode_identities
        ),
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
    let user = create_and_fetch(&ctx, AssetLockKind::Instant).await?;
    let sdk = &ctx.e2e().sdk;
    ctx.step("fetch by public key hash")?;
    let hash = user.keys[0].0.public_key_hash()?;
    let by_hash = ctx
        .eventually("identity by public key hash", || async {
            Ok(Identity::fetch(sdk, PublicKeyHash(hash)).await?)
        })
        .await?;
    ensure!(
        by_hash == user.identity,
        "Identity by hash differs from identity by id"
    );
    Ok(())
}

async fn create_chain(ctx: Arc<CaseContext>) -> Result<()> {
    create_and_fetch(&ctx, AssetLockKind::Chain).await?;
    Ok(())
}

async fn create_and_fetch(ctx: &CaseContext, kind: AssetLockKind) -> Result<TestIdentity> {
    ctx.step("create")?;
    let user = ctx
        .new_identity_with(IdentityOptions {
            funding_duffs: 1_000_000,
            kind,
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
    Ok(user)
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
    apply_top_up(&ctx, &user.identity, &lock).await
}

async fn apply_top_up(ctx: &CaseContext, identity: &Identity, lock: &Lock) -> Result<()> {
    ctx.permit_broadcast()?;
    let waited = identity
        .top_up_identity_with_private_key_with_wait_result(
            &ctx.e2e().sdk,
            lock.proof.clone(),
            &lock.one_time_key,
            None,
        )
        .await?;
    ctx.accept(&waited, WriteKind::IdentityTopUp)?;
    let before = identity.balance();
    ensure!(
        waited.value > before && waited.value - before < 1_000_000_000,
        "Unexpected balance after top-up"
    );
    balance(ctx, identity.id(), waited.value).await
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

async fn create_transition(ctx: &CaseContext, lock: Lock) -> Result<StateTransition> {
    let pv = ctx.e2e().sdk.version();
    let user = TestIdentity::for_lock(&lock, pv)?;
    Ok(
        IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
            &user.identity,
            lock.proof,
            &lock.one_time_key.inner.to_bytes()[..],
            &user.signer,
            &NativeBlsModule,
            0,
            pv,
        )
        .await?,
    )
}

async fn refuse_create(ctx: &CaseContext, lock: Lock, code: u32) -> Result<()> {
    let transition = create_transition(ctx, lock).await?;
    submit_expecting_refusal(ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(code)?;
    Ok(())
}

async fn underfunded(ctx: Arc<CaseContext>) -> Result<()> {
    let lock = ctx.asset_lock(197_000, AssetLockKind::Any).await?;
    refuse_create(&ctx, lock, 10530).await
}

// The compressed BLS12-381 G2 generator decodes as a signature, so Drive
// must check it against the quorum key for the lock.
const WRONG_LOCK_SIGNATURE: [u8; 96] = [
    0x93, 0xe0, 0x2b, 0x60, 0x52, 0x71, 0x9f, 0x60, 0x7d, 0xac, 0xd3, 0xa0, 0x88, 0x27, 0x4f, 0x65,
    0x59, 0x6b, 0xd0, 0xd0, 0x99, 0x20, 0xb6, 0x1a, 0xb5, 0xda, 0x61, 0xbb, 0xdc, 0x7f, 0x50, 0x49,
    0x33, 0x4c, 0xf1, 0x12, 0x13, 0x94, 0x5d, 0x57, 0xe5, 0xac, 0x7d, 0x05, 0x5d, 0x04, 0x2b, 0x7e,
    0x02, 0x4a, 0xa2, 0xb2, 0xf0, 0x8f, 0x0a, 0x91, 0x26, 0x08, 0x05, 0x27, 0x2d, 0xc5, 0x10, 0x51,
    0xc6, 0xe4, 0x7a, 0xd4, 0xfa, 0x40, 0x3b, 0x02, 0xb4, 0x51, 0x0b, 0x64, 0x7a, 0xe3, 0xd1, 0x77,
    0x0b, 0xac, 0x03, 0x26, 0xa8, 0x05, 0xbb, 0xef, 0xd4, 0x80, 0x56, 0xc8, 0xc1, 0x21, 0xbd, 0xb8,
];

async fn invalid_lock(ctx: &CaseContext) -> Result<Lock> {
    let (transaction, one_time_key) = ctx.unbroadcast_asset_lock(1_000_000).await?;
    let instant_lock = InstantLock {
        txid: transaction.txid(),
        inputs: transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect(),
        signature: WRONG_LOCK_SIGNATURE.into(),
        ..Default::default()
    };
    Ok(Lock {
        proof: AssetLockProof::Instant(InstantAssetLockProof {
            instant_lock,
            transaction: transaction.clone(),
            output_index: 0,
        }),
        transaction,
        one_time_key,
    })
}

async fn invalid_create(ctx: Arc<CaseContext>) -> Result<()> {
    refuse_create(&ctx, invalid_lock(&ctx).await?, 10513).await
}

async fn spent_lock(ctx: &CaseContext) -> Result<Lock> {
    let user = ctx.new_identity(1_000_000).await?;
    let lock = ctx.asset_lock(1_000_000, AssetLockKind::Any).await?;
    apply_top_up(ctx, &user.identity, &lock).await?;
    Ok(lock)
}

async fn spent_create(ctx: Arc<CaseContext>) -> Result<()> {
    refuse_create(&ctx, spent_lock(&ctx).await?, 10504).await
}

async fn missing_key_proof(ctx: Arc<CaseContext>) -> Result<()> {
    let lock = ctx.asset_lock(1_000_000, AssetLockKind::Any).await?;
    let mut transition = create_transition(&ctx, lock).await?;
    let StateTransition::IdentityCreate(create) = &mut transition else {
        bail!("Expected an identity create transition")
    };
    let master = create
        .public_keys_mut()
        .iter_mut()
        .find(|key| key.id() == 0)
        .context("No master key in identity create")?;
    let code = match master.key_type() {
        KeyType::ML_DSA_65 => 20019,
        KeyType::ECDSA_SECP256K1 => 20009,
        other => bail!("Unexpected master key type {other:?}"),
    };
    let length = master.signature().len();
    ensure!(length > 0, "Missing original master key signature");
    master.set_signature(vec![0; length].into());
    submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(code)?;
    Ok(())
}

async fn refuse_top_up(
    ctx: &CaseContext,
    identity: &Identity,
    lock: Lock,
    code: u32,
) -> Result<()> {
    let transition = IdentityTopUpTransition::try_from_identity_with_private_key(
        identity,
        lock.proof,
        &lock.one_time_key.inner.to_bytes()[..],
        0,
        ctx.e2e().sdk.version(),
        None,
    )?;
    submit_expecting_refusal(ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(code)?;
    Ok(())
}

async fn invalid_top_up(ctx: Arc<CaseContext>) -> Result<()> {
    let user = ctx.new_identity(1_000_000).await?;
    refuse_top_up(&ctx, &user.identity, invalid_lock(&ctx).await?, 10513).await
}

async fn spent_top_up(ctx: Arc<CaseContext>) -> Result<()> {
    let other = ctx.new_identity(1_000_000).await?;
    refuse_top_up(&ctx, &other.identity, spent_lock(&ctx).await?, 10504).await
}

async fn overdraw(ctx: Arc<CaseContext>) -> Result<()> {
    let sender = ctx.new_identity(1_000_000).await?;
    let recipient = ctx.new_identity(1_000_000).await?;
    let id = sender.identity.id();
    let balance = sender.identity.balance();
    let transition = IdentityCreditTransferTransition::try_from_identity(
        &sender.identity,
        recipient.identity.id(),
        balance + 1,
        0,
        sender.signer,
        Some(&sender.keys[3].0),
        ctx.next_identity_nonce(id).await?,
        ctx.e2e().sdk.version(),
        None,
    )
    .await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission).await?;
    check_overdraw(&refused, id, balance)
}

fn check_overdraw(refused: &Refusal, id: Identifier, balance: u64) -> Result<()> {
    refused.expect_code(40210)?;
    ensure!(
        matches!(
            &refused.cause,
            ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e))
                if e.identity_id() == &id && e.balance() == balance
        ),
        "Expected node-reported sender {id} with {balance} credits, got {:?}",
        refused.cause
    );
    Ok(())
}

async fn later_balance<F, Fut>(height: u64, mut read: F) -> Result<u64>
where
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = Result<Option<(u64, u64)>>> + Send,
{
    // An admission refusal produces no block. A quiet network can take three
    // minutes to commit its next empty block.
    wait::until(
        "balance above the pre-broadcast height",
        LATER_BALANCE_TIMEOUT,
        Duration::from_secs(2),
        || {
            let response = read();
            async move {
                Ok(response
                    .await?
                    .filter(|(_, h)| *h > height)
                    .map(|(balance, _)| balance))
            }
        },
    )
    .await
}

async fn drained(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx
        .new_identity_with(IdentityOptions {
            funding_duffs: if ctx.e2e().facts.protocol_version >= 16 {
                DRAINED_DUFFS
            } else {
                DRAINED_DUFFS_BEFORE_PROTOCOL_16
            },
            kind: AssetLockKind::Any,
            allow_tight_funding: true,
        })
        .await?;
    let id = owner.identity.id();
    let properties = |count| {
        BTreeMap::from([(
            "name".into(),
            Value::Text("Some Very Long Long Long Name".repeat(count)),
        )])
    };
    ctx.step("refuse while drained")?;
    let transition =
        documents::create_transition(&ctx, &contract, "niceDocument", &owner, properties(100))
            .await?;
    let read = || async {
        let (identity, meta) = Identity::fetch_with_metadata(sdk, id, None).await?;
        Ok(identity.map(|i| (i.balance(), meta.height)))
    };
    let (before, height) = ctx.eventually("starting balance", read).await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission).await?;
    refused.expect_code(40210)?;
    let after = later_balance(height, read).await?;
    ensure!(
        before == after,
        "Refused document changed the balance from {before} to {after} credits"
    );
    ctx.step("accept after top-up")?;
    let lock = ctx.asset_lock(1_000_000, AssetLockKind::Any).await?;
    apply_top_up(&ctx, &owner.identity, &lock).await?;
    documents::put(&ctx, &contract, "niceDocument", &owner, properties(1)).await?;
    Ok(())
}

pub(super) async fn update(
    ctx: &CaseContext,
    user: &TestIdentity,
    add: Vec<IdentityPublicKey>,
    disable: Vec<u32>,
) -> Result<(Identity, u64)> {
    let sdk = &ctx.e2e().sdk;
    let mut next = user.identity.clone();
    next.increment_revision()?;
    let transition = IdentityUpdateTransition::try_from_identity_with_signer(
        &next,
        &0,
        add,
        disable,
        ctx.next_identity_nonce(next.id()).await?,
        0,
        &user.signer,
        sdk.version(),
        None,
    )
    .await?;
    ctx.permit_broadcast()?;
    let waited = transition
        .broadcast_and_wait_with_wait_result::<StateTransitionProofResult>(sdk, None)
        .await?;
    ctx.accept(&waited, WriteKind::IdentityUpdate)?;
    let (stored, block_time) = ctx
        .eventually("updated identity revision", || async {
            let (identity, meta) = Identity::fetch_with_metadata(sdk, next.id(), None).await?;
            Ok(identity
                .filter(|i| i.revision() >= next.revision())
                .map(|i| (i, meta.time_ms)))
        })
        .await?;
    ensure!(
        stored.revision() == user.identity.revision() + 1,
        "Unexpected revision after identity update"
    );
    Ok((stored, block_time))
}

async fn update_keys(ctx: Arc<CaseContext>) -> Result<()> {
    let mut user = ctx.new_identity(2_000_000).await?;
    ctx.step("add")?;
    let id = user.identity.public_keys().len() as u32;
    let (key, private) = IdentityPublicKey::random_addable_authentication_key_with_rng(
        id,
        &mut StdRng::from_entropy(),
        SecurityLevel::MEDIUM,
        ctx.e2e().sdk.version(),
    )?;
    user.signer.add_identity_public_key(key.clone(), private);
    let (stored, before_disable) = update(&ctx, &user, vec![key.clone()], vec![]).await?;
    user.identity = stored;
    ensure!(
        user.identity.get_public_key_by_id(id) == Some(&key),
        "Stored key differs from the added key"
    );
    ensure!(
        user.identity
            .get_public_key_by_id(2)
            .is_some_and(|k| !k.is_disabled()),
        "Key 2 missing or disabled before update"
    );
    ctx.step("disable")?;
    let (stored, _) = update(&ctx, &user, vec![], vec![2]).await?;
    let disabled_at = stored
        .get_public_key_by_id(2)
        .and_then(|k| k.disabled_at())
        .context("Key 2 missing or still enabled")?;
    ensure!(
        disabled_at >= before_disable,
        "Key disabled at {disabled_at}, before the preceding proved read at {before_disable}"
    );
    ensure!(
        stored
            .get_public_key_by_id(0)
            .is_some_and(|k| !k.is_disabled()),
        "Master key missing or disabled"
    );
    Ok(())
}

// Core writes an operator key in the legacy or the basic BLS scheme, which differ only in the
// flag bits of the first byte. Drive derives the identity from the bytes Core gave it, and the
// masternode list can give the other form (it does for keys registered in the legacy scheme),
// so the identity of any form is this key's. The listed form comes first.
fn operator_identity_ids(hash: ProTxHash, listed: &[u8; 48]) -> Vec<Identifier> {
    let x = listed[0] & 0x1f;
    let mut encodings = vec![listed[0]];
    // Legacy with either sign, then basic (compressed) with either sign.
    encodings.extend(
        [x, x | 0x80, x | 0xa0]
            .into_iter()
            .filter(|first| *first != listed[0]),
    );
    encodings
        .into_iter()
        .map(|first| {
            let mut key = *listed;
            key[0] = first;
            Identifier::create_operator_identifier(&hash.to_byte_array(), &key)
        })
        .collect()
}

// The identities Drive creates that the registration and the current list entry determine,
// each with the ids it may have.
fn masternode_identity_ids(
    payload: &ProviderRegistrationPayload,
    entry: &MasternodeInfo,
) -> Vec<(&'static str, Vec<Identifier>)> {
    let hash = entry.pro_tx_hash;
    let mut ids = Vec::new();
    // A shared masternode has no owner address, so Platform gives it no owner identity.
    let shared = payload
        .shared_collateral
        .as_ref()
        .is_some_and(|terms| !terms.shares.is_empty());
    if !shared {
        ids.push(("owner", vec![Identifier::from(hash.to_byte_array())]));
    }
    // Every masternode gets an operator identity, whatever its operator reward.
    ids.push((
        "operator",
        operator_identity_ids(hash, &entry.operator_public_key),
    ));
    // The list entry carries the current voting key, which is the one Platform holds.
    if entry.voting_key_hash != payload.owner_key_hash.to_byte_array() {
        ids.push((
            "voter",
            vec![voter_identity_id(hash, &entry.voting_key_hash)],
        ));
    }
    ids
}

// Core can announce a masternode before Platform has created its identities.
async fn require_masternode_identity(
    ctx: &CaseContext,
    hash: ProTxHash,
    role: &str,
    ids: &[Identifier],
) -> Result<()> {
    let listed = ids.first().context("No identity id to look for")?;
    ctx.eventually(&format!("{role} identity {listed} for {hash}"), || async {
        for id in ids {
            if Identity::fetch(&ctx.e2e().sdk, *id).await?.is_some() {
                return Ok(Some(()));
            }
        }
        Ok(None)
    })
    .await
}

async fn masternode_identities(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let list = masternodes::list(sdk).await?;
    let population = list.entries.len();
    let sample = list.identity_sample();
    tracing::info!(population, sample = ?sample.iter().map(|m| m.pro_tx_hash).collect::<Vec<_>>(), "Checking masternode identities");
    for entry in sample {
        let hash = entry.pro_tx_hash;
        let tx = sdk
            .get_transaction(&hash.to_string())
            .await?
            .with_context(|| format!("Missing ProRegTx {hash}"))?
            .transaction;
        let payload = match tx.special_transaction_payload {
            Some(TransactionPayload::ProviderRegistrationPayloadType(payload)) => payload,
            Some(TransactionPayload::RawPayloadType(..)) => {
                bail!("dashcore kept the ProRegTx payload raw for {hash}")
            }
            _ => bail!("Expected ProRegTx payload for {hash}"),
        };
        for (role, ids) in masternode_identity_ids(&payload, entry) {
            require_masternode_identity(&ctx, hash, role, &ids).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::{
        bls::{BlsError, SecretKey, Signature},
        consensus::state::identity::IdentityInsufficientBalanceError,
        dashcore::{
            blockdata::transaction::special_transaction::provider_registration::{
                CollateralShare, ProviderMasternodeType, SharedCollateral,
            },
            hash_types::InputsHash,
            OutPoint, PubkeyHash, ScriptBuf,
        },
    };
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn should_wait_for_a_later_balance_on_a_quiet_network() {
        let start = Instant::now();
        let balance = later_balance(42, || async {
            let observation = if start.elapsed() < Duration::from_secs(180) {
                (100, 42)
            } else {
                (99, 43)
            };
            Ok(Some(observation))
        })
        .await
        .unwrap();
        assert_eq!(balance, 99);
    }

    #[test]
    fn should_supply_a_decodable_but_wrong_instant_lock_signature() {
        let signature = Signature::from_compressed(&WRONG_LOCK_SIGNATURE)
            .expect("Drive must be able to decode the signature before checking the quorum");
        let key = SecretKey::random(StdRng::seed_from_u64(42));
        assert!(matches!(
            signature.verify(&key.public_key(), [0; 32]),
            Err(BlsError::InvalidSignature)
        ));
    }

    #[test]
    fn should_match_the_overdrawn_senders_id_and_balance() {
        let sender = Identifier::from([1; 32]);
        let refused = Refusal {
            stage: RefusalStage::Admission,
            code: 40210,
            cause: IdentityInsufficientBalanceError::new(sender, 100, 101).into(),
            proved: false,
        };
        check_overdraw(&refused, sender, 100).unwrap();
        assert!(check_overdraw(&refused, Identifier::from([2; 32]), 100).is_err());
        assert!(check_overdraw(&refused, sender, 99).is_err());
    }

    fn registration(shares: Vec<CollateralShare>) -> ProviderRegistrationPayload {
        let mut payload = ProviderRegistrationPayload::new(
            ProviderMasternodeType::Regular,
            0,
            OutPoint::default(),
            "127.0.0.1:1".parse().unwrap(),
            PubkeyHash::from_byte_array([1; 20]),
            [2; 48].into(),
            PubkeyHash::from_byte_array([3; 20]),
            100,
            ScriptBuf::new(),
            InputsHash::from_byte_array([0; 32]),
            Vec::new(),
            None,
            None,
            None,
        );
        payload.shared_collateral = Some(SharedCollateral {
            shares,
            ..Default::default()
        });
        payload
    }

    fn listed(voting: u8) -> MasternodeInfo {
        MasternodeInfo {
            pro_tx_hash: ProTxHash::from_byte_array([7; 32]),
            operator_public_key: [4; 48],
            voting_key_hash: [voting; 20],
        }
    }

    fn roles(ids: &[(&'static str, Vec<Identifier>)]) -> Vec<&'static str> {
        ids.iter().map(|(role, _)| *role).collect()
    }

    #[test]
    fn should_expect_no_owner_identity_for_a_shared_masternode() {
        let share = CollateralShare {
            amount: 1,
            script_refund: ScriptBuf::new(),
            script_reward: ScriptBuf::new(),
            owner_key_hash: PubkeyHash::from_byte_array([5; 20]),
        };
        let shared = masternode_identity_ids(&registration(vec![share]), &listed(3));
        assert_eq!(roles(&shared), ["operator", "voter"]);
        let single = masternode_identity_ids(&registration(Vec::new()), &listed(3));
        assert_eq!(roles(&single), ["owner", "operator", "voter"]);
    }

    #[test]
    fn should_expect_the_operator_identity_without_an_operator_reward() {
        let mut unrewarded = registration(Vec::new());
        unrewarded.operator_reward = 0;
        let ids = masternode_identity_ids(&unrewarded, &listed(3));
        assert_eq!(roles(&ids), ["owner", "operator", "voter"]);
    }

    #[test]
    fn should_accept_the_operator_identity_of_either_bls_encoding() {
        let hash = ProTxHash::from_byte_array([7; 32]);
        let operator_id = |first_byte: u8| {
            let mut key = [4; 48];
            key[0] = first_byte;
            Identifier::create_operator_identifier(&hash.to_byte_array(), &key)
        };
        let mut entry = listed(3);
        entry.operator_public_key[0] = 0x8b;
        let ids = masternode_identity_ids(&registration(Vec::new()), &entry);
        let accepted = &ids.iter().find(|(role, _)| *role == "operator").unwrap().1;
        assert_eq!(accepted[0], operator_id(0x8b), "the listed key comes first");
        // The same key without the compression flag, and with either sign bit.
        for first_byte in [0x0b, 0x8b, 0xab] {
            assert!(
                accepted.contains(&operator_id(first_byte)),
                "{first_byte:#x}"
            );
        }
        assert_eq!(accepted.len(), 3, "no encoding is looked for twice");
    }

    #[test]
    fn should_expect_the_voter_identity_of_the_current_voting_key() {
        let rotated = masternode_identity_ids(&registration(Vec::new()), &listed(8));
        let voter = &rotated.iter().find(|(role, _)| *role == "voter").unwrap().1;
        let hash = ProTxHash::from_byte_array([7; 32]);
        assert_eq!(*voter, [voter_identity_id(hash, &[8; 20])]);
        // A voting key equal to the owner key has no separate identity to check.
        let owner_votes = masternode_identity_ids(&registration(Vec::new()), &listed(1));
        assert_eq!(roles(&owner_votes), ["owner", "operator"]);
    }
}
