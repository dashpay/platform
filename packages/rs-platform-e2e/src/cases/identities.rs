use super::documents;
use crate::{
    case,
    context::{CaseContext, WriteKind},
    core::{
        asset_lock::{AssetLock as Lock, AssetLockKind},
        masternodes,
    },
    identity::{IdentityOptions, TestIdentity},
    runner::{
        Case, Fixture,
        Funding::{AssetLock, UnbroadcastAssetLock},
        Requirement,
    },
    submit::{submit_expecting_refusal, RefusalStage},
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
    dashcore::{transaction::TransactionPayload, InstantLock},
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
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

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
            funding: &[AssetLock(595_000), AssetLock(228_000), AssetLock(1_000_000)],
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

async fn invalid_lock(ctx: &CaseContext) -> Result<Lock> {
    let (transaction, one_time_key) = ctx.unbroadcast_asset_lock(1_000_000).await?;
    let instant_lock = InstantLock {
        txid: transaction.txid(),
        inputs: transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect(),
        signature: [1; 96].into(),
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
    let transition = IdentityCreditTransferTransition::try_from_identity(
        &sender.identity,
        recipient.identity.id(),
        sender.identity.balance() + 1,
        0,
        sender.signer,
        Some(&sender.keys[3].0),
        ctx.next_identity_nonce(id).await?,
        ctx.e2e().sdk.version(),
        None,
    )
    .await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution).await?;
    refused.expect_code(40210)?;
    ensure!(
        matches!(&refused.cause, ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) if e.identity_id() == &id),
        "Unexpected node-reported sender for {id}: {:?}",
        refused.cause
    );
    Ok(())
}

async fn drained(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let sdk = &ctx.e2e().sdk;
    // Registration leaves about 112,000–114,000 duffs, too little for the large document.
    let owner = ctx
        .new_identity_with(IdentityOptions {
            funding_duffs: if ctx.e2e().facts.protocol_version >= 16 {
                595_000
            } else {
                228_000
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
    let (before, height) = ctx
        .eventually("starting balance", || async {
            let (identity, meta) = Identity::fetch_with_metadata(sdk, id, None).await?;
            Ok(identity.map(|i| (i.balance(), meta.height)))
        })
        .await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission).await?;
    refused.expect_code(40210)?;
    let after = ctx
        .eventually("balance above the pre-broadcast height", || async {
            let (identity, meta) = Identity::fetch_with_metadata(sdk, id, None).await?;
            Ok(identity
                .filter(|_| meta.height > height)
                .map(|i| i.balance()))
        })
        .await?;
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

async fn update(
    ctx: &CaseContext,
    user: &TestIdentity,
    add: Vec<IdentityPublicKey>,
    disable: Vec<u32>,
) -> Result<Identity> {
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
    let stored = ctx
        .eventually("updated identity revision", || async {
            Ok(Identity::fetch(sdk, next.id())
                .await?
                .filter(|i| i.revision() >= next.revision()))
        })
        .await?;
    ensure!(
        stored.revision() == user.identity.revision() + 1,
        "Unexpected revision after identity update"
    );
    Ok(stored)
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
    user.identity = update(&ctx, &user, vec![key.clone()], vec![]).await?;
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
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let stored = update(&ctx, &user, vec![], vec![2]).await?;
    let disabled_at = stored
        .get_public_key_by_id(2)
        .and_then(|k| k.disabled_at())
        .context("Key 2 missing or still enabled")?;
    ensure!(
        disabled_at >= now,
        "Key disabled at {disabled_at}, before update at {now}"
    );
    ensure!(
        stored
            .get_public_key_by_id(0)
            .is_some_and(|k| !k.is_disabled()),
        "Master key missing or disabled"
    );
    Ok(())
}

async fn masternode_identities(ctx: Arc<CaseContext>) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    let mut list = masternodes::list(sdk).await?;
    let population = list.entries.len();
    let sample = list.identity_sample();
    tracing::info!(population, sample = ?sample.iter().map(|m| m.pro_tx_hash).collect::<Vec<_>>(), "Checking masternode identities");
    for entry in sample {
        let hash = entry.pro_tx_hash;
        let owner = Identifier::from(hash.to_byte_array());
        ensure!(
            Identity::fetch(sdk, owner).await?.is_some(),
            "Missing masternode identity for {hash}"
        );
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
        if payload.operator_reward > 0 {
            let operator = Identifier::create_operator_identifier(
                &hash.to_byte_array(),
                &entry.operator_public_key,
            );
            ensure!(
                Identity::fetch(sdk, operator).await?.is_some(),
                "Missing operator identity for {hash}"
            );
        }
        if payload.voting_key_hash != payload.owner_key_hash {
            let voter = voter_identity_id(hash, &payload.voting_key_hash.to_byte_array());
            ensure!(
                Identity::fetch(sdk, voter).await?.is_some(),
                "Missing voter identity for {hash}"
            );
        }
    }
    Ok(())
}
