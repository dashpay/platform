use super::{
    asset_lock::{build_asset_lock, signed, AssetLock, AssetLockKind},
    core_client,
    lock_stream::{self, LockLimits},
    utxo::{source, Utxo},
};
use crate::{
    config::E2eConfig,
    context::{CaseContext, HarnessError},
    runner::{Case, Fixture, Funding, RunOptions},
    wait,
};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use dapi_grpc::{core::v0::BroadcastTransactionRequest, tonic::Code};
use dash_sdk::Sdk;
use dpp::dashcore::{
    consensus::serialize, Address, Network, OutPoint, PrivateKey, Transaction, TxOut, Txid,
};
use std::{
    cmp::Reverse,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Mutex,
    },
    time::Duration,
};

pub const FUNDING_FEE_DUFFS: u64 = 100_000;
pub const MIN_CHANGE_DUFFS: u64 = 10_000;
pub const MAX_INPUTS: usize = 50;
pub const MAX_SLOTS: usize = 250;
pub const SHARED_CONTRACT_DUFFS: u64 = 30_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotOwner {
    Case(&'static str),
    Fixture(Fixture),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub owner: SlotOwner,
    pub kind: Funding,
}

pub fn schedule(selected: &[&Case]) -> Vec<Slot> {
    let mut slots = Vec::new();
    for case in selected {
        slots.extend(case.funding.iter().map(|&kind| Slot {
            owner: SlotOwner::Case(case.name),
            kind,
        }));
        for &fixture in case.fixtures {
            let owner = SlotOwner::Fixture(fixture);
            if !slots.iter().any(|s| s.owner == owner) {
                let kind = match fixture {
                    Fixture::SharedDocumentsContract => Funding::AssetLock(SHARED_CONTRACT_DUFFS),
                };
                slots.push(Slot { owner, kind });
            }
        }
    }
    slots
}

pub fn slot_value(kind: Funding) -> u64 {
    match kind {
        Funding::AssetLock(n) | Funding::UnbroadcastAssetLock(n) => n.saturating_add(2000),
        Funding::Payment(n) => n.saturating_add(1000),
    }
}

pub fn cost(slots: &[Slot]) -> u64 {
    if slots.is_empty() {
        return 0;
    }
    slots.iter().fold(FUNDING_FEE_DUFFS, |sum, s| {
        sum.saturating_add(slot_value(s.kind))
    })
}

pub struct FundingPlan {
    pub inputs: Vec<Utxo>,
    pub outputs: Vec<(Slot, u64)>,
    pub change: u64,
    pub fee: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum FundingError {
    #[error("Faucet has {have} duffs, needs {need} duffs")]
    Short { have: u64, need: u64 },
    #[error("Consolidate the faucet balance into at most {MAX_INPUTS} inputs")]
    TooFragmented,
    #[error("More than {MAX_SLOTS} funding slots requested")]
    TooManySlots,
    #[error("Funding amount overflow")]
    Overflow,
}

pub fn plan(slots: &[Slot], confirmed: &[Utxo]) -> Result<FundingPlan, FundingError> {
    if slots.len() > MAX_SLOTS {
        return Err(FundingError::TooManySlots);
    }
    let need = cost(slots);
    if need == u64::MAX {
        return Err(FundingError::Overflow);
    }
    let mut coins = confirmed.to_vec();
    coins.sort_by_key(|u| Reverse(u.value));
    let mut have = 0u64;
    let mut inputs = Vec::new();
    for coin in coins {
        if have >= need {
            break;
        }
        have = have.checked_add(coin.value).ok_or(FundingError::Overflow)?;
        inputs.push(coin)
    }
    let surplus = have
        .checked_sub(need)
        .ok_or(FundingError::Short { have, need })?;
    if inputs.len() > MAX_INPUTS {
        return Err(FundingError::TooFragmented);
    }
    let change = if surplus >= MIN_CHANGE_DUFFS {
        surplus
    } else {
        0
    };
    let fee = if slots.is_empty() {
        0
    } else {
        FUNDING_FEE_DUFFS + (surplus - change)
    };
    Ok(FundingPlan {
        inputs,
        outputs: slots.iter().map(|s| (*s, slot_value(s.kind))).collect(),
        change,
        fee,
    })
}

impl FundingPlan {
    pub(super) fn transaction(&self, key: &PrivateKey, network: Network) -> Result<Transaction> {
        let script_pubkey = Address::p2pkh(&key.public_key(), network).script_pubkey();
        let mut outputs: Vec<_> = self
            .outputs
            .iter()
            .map(|&(_, value)| TxOut {
                value,
                script_pubkey: script_pubkey.clone(),
            })
            .collect();
        if self.change > 0 {
            outputs.push(TxOut {
                value: self.change,
                script_pubkey,
            })
        }
        signed(&self.inputs, outputs, None, key, network)
    }
}

pub(super) struct SlotPool {
    available: Mutex<Vec<(Slot, Utxo)>>,
    spent: AtomicU64,
}

impl SlotPool {
    pub(super) fn new(plan: &FundingPlan, tx: &Transaction) -> Self {
        let id = tx.txid();
        let slots = plan
            .outputs
            .iter()
            .enumerate()
            .map(|(i, &(slot, value))| {
                (
                    slot,
                    Utxo {
                        outpoint: OutPoint::new(id, i as u32),
                        value,
                        script_pubkey: tx.output[i].script_pubkey.clone(),
                        confirmations: 1,
                    },
                )
            })
            .collect();
        Self {
            available: Mutex::new(slots),
            spent: plan.fee.into(),
        }
    }

    pub(super) fn take(&self, owner: SlotOwner, kind: Funding) -> Result<Utxo, HarnessError> {
        let mut pool = self.available.lock().unwrap();
        let i = pool
            .iter()
            .position(|(s, _)| *s == Slot { owner, kind })
            .ok_or_else(|| match owner {
                SlotOwner::Fixture(fixture) => HarnessError(format!(
                    "An earlier setup attempt already used the {kind:?} slot for {fixture:?}"
                )),
                SlotOwner::Case(_) => {
                    HarnessError(format!("No unused slot for {owner:?} {kind:?}"))
                }
            })?;
        Ok(pool.remove(i).1)
    }

    pub(super) fn spent_duffs(&self) -> u64 {
        self.spent.load(Relaxed)
    }
}

pub(super) enum SendError {
    Cancelled(anyhow::Error),
    Refused(String),
    Transport(String),
}

#[async_trait]
pub(super) trait Broadcast: Sync {
    async fn send(&self, tx: &Transaction, opts: &RunOptions) -> Result<(), SendError>;
    async fn known(&self, id: Txid) -> Result<bool>;
}

struct Gateway<'a> {
    sdk: &'a Sdk,
    config: &'a E2eConfig,
}

#[async_trait]
impl Broadcast for Gateway<'_> {
    async fn send(&self, tx: &Transaction, opts: &RunOptions) -> Result<(), SendError> {
        let mut client = core_client(self.sdk, self.config)
            .await
            .map_err(|e| SendError::Transport(format!("{e:#}")))?;
        let request = BroadcastTransactionRequest {
            transaction: serialize(tx),
            ..Default::default()
        };
        opts.permit_broadcast().map_err(SendError::Cancelled)?;
        let reply = client
            .broadcast_transaction(request)
            .await
            .map_err(|s| match s.code() {
                Code::Unknown
                | Code::Cancelled
                | Code::Unavailable
                | Code::DeadlineExceeded
                | Code::Internal => SendError::Transport(s.to_string()),
                _ => SendError::Refused(s.to_string()),
            })?;
        if reply.into_inner().transaction_id != tx.txid().to_string() {
            return Err(SendError::Refused("DAPI returned a different txid".into()));
        }
        Ok(())
    }

    async fn known(&self, id: Txid) -> Result<bool> {
        Ok(self.sdk.get_transaction(&id.to_string()).await?.is_some())
    }
}

#[derive(Debug)]
pub(crate) enum BroadcastEvidence {
    MatchingReply,
    FoundAfterTransportError(Txid, String),
}

impl BroadcastEvidence {
    pub(crate) fn require_reply(self) -> Result<()> {
        match self {
            Self::MatchingReply => Ok(()),
            Self::FoundAfterTransportError(id, error) => {
                bail!("Payment {id} was accepted but DAPI did not return its txid: {error}")
            }
        }
    }
}

pub(super) async fn broadcast(
    api: &impl Broadcast,
    tx: &Transaction,
    opts: &RunOptions,
) -> Result<BroadcastEvidence> {
    opts.permit_broadcast()?;
    let id = tx.txid();
    match api.send(tx, opts).await {
        Ok(()) => Ok(BroadcastEvidence::MatchingReply),
        Err(SendError::Cancelled(e)) => Err(e),
        Err(SendError::Refused(e)) => {
            let hint = if e.contains("bad-txns-inputs-missingorspent")
                || e.contains("txn-mempool-conflict")
            {
                ". Use only one runner per faucet key."
            } else {
                ""
            };
            Err(HarnessError(format!("DAPI refused {id}: {e}{hint}")).into())
        }
        Err(SendError::Transport(e)) => {
            wait::until(
                &format!("DAPI transaction {id}"),
                Duration::from_secs(10),
                Duration::from_millis(500),
                || async { Ok(api.known(id).await?.then_some(())) },
            )
            .await
            .map_err(|err| HarnessError(format!("Broadcast of {id} failed: {e}. {err}")))?;
            Ok(BroadcastEvidence::FoundAfterTransportError(id, e))
        }
    }
}

pub struct Faucet {
    pool: SlotPool,
    key: PrivateKey,
    network: Network,
}

impl Faucet {
    pub async fn start(config: &E2eConfig, sdk: &Sdk, slots: Vec<Slot>) -> Result<Self> {
        Self::start_with_options(config, sdk, slots, &RunOptions::default()).await
    }

    pub async fn start_with_options(
        config: &E2eConfig,
        sdk: &Sdk,
        slots: Vec<Slot>,
        opts: &RunOptions,
    ) -> Result<Self> {
        anyhow::ensure!(!slots.is_empty(), "Cannot start a faucet with no slots");
        let faucet = config.faucet.as_ref().context("Missing faucet key")?;
        let source = source(config, sdk)?;
        let confirmed = source.confirmed(&faucet.address).await?;
        let balance = confirmed
            .iter()
            .try_fold(0u64, |sum, c| sum.checked_add(c.value))
            .context("Faucet balance overflow")?;
        println!(
            "Faucet {} confirmed {balance} duffs, cost {} duffs",
            faucet.address,
            cost(&slots)
        );
        let plan = plan(&slots, &confirmed).map_err(|err| match err {
            FundingError::Short { .. } => anyhow::anyhow!(
                "{err}. Fund {} or mint a fresh local faucet with scripts/configure_e2e.sh --mint \
                 while the regtest network is stopped.",
                faucet.address
            ),
            _ => err.into(),
        })?;
        source.verify(&plan.inputs).await?;
        let key = faucet.key.expose().clone();
        let network = config.network.core();
        let tx = plan.transaction(&key, network)?;
        broadcast(&Gateway { sdk, config }, &tx, opts).await?;
        let id = tx.txid().to_string();
        // A cancellation can interrupt the confirmation wait before the runner owns the faucet.
        println!(
            "Broadcast funding transaction {id} with a fee of {} duffs",
            plan.fee
        );
        wait::until(
            &format!("funding transaction {id} to be mined"),
            Duration::from_secs(60 + 3 * u64::from(config.core_block_seconds)),
            Duration::from_secs(1),
            || async { Ok(sdk.get_transaction(&id).await?.filter(|t| t.height > 0)) },
        )
        .await?;
        Ok(Self {
            pool: SlotPool::new(&plan, &tx),
            key,
            network,
        })
    }

    pub fn spent_duffs(&self) -> u64 {
        self.pool.spent_duffs()
    }

    fn build(
        &self,
        owner: SlotOwner,
        amount: u64,
        kind: Funding,
    ) -> Result<(Transaction, PrivateKey)> {
        let input = self.pool.take(owner, kind)?;
        let one_time = PrivateKey::from_byte_array(&rand::random(), self.network)?;
        let tx = build_asset_lock(&input, &self.key, amount, &one_time, self.network)?;
        Ok((tx, one_time))
    }
}

impl CaseContext {
    fn faucet(&self) -> Result<&Faucet> {
        self.e2e()
            .faucet
            .as_ref()
            .ok_or_else(|| HarnessError(format!("{} has no faucet", self.case.name)).into())
    }

    async fn spend(&self, tx: &Transaction, slot: Funding) -> Result<BroadcastEvidence> {
        let faucet = self.faucet()?;
        let evidence = broadcast(
            &Gateway {
                sdk: &self.e2e().sdk,
                config: &self.e2e().config,
            },
            tx,
            &self.options,
        )
        .await?;
        faucet.pool.spent.fetch_add(slot_value(slot), Relaxed);
        Ok(evidence)
    }

    pub async fn asset_lock(&self, amount_duffs: u64, kind: AssetLockKind) -> Result<AssetLock> {
        self.lock_for(SlotOwner::Case(self.case.name), amount_duffs, kind)
            .await
            .context(HarnessError("Asset lock setup failed".into()))
    }

    pub(crate) async fn lock_for(
        &self,
        owner: SlotOwner,
        amount: u64,
        kind: AssetLockKind,
    ) -> Result<AssetLock> {
        let faucet = self.faucet()?;
        let slot = Funding::AssetLock(amount);
        let (transaction, one_time_key) = faucet.build(owner, amount, slot)?;
        let sdk = &self.e2e().sdk;
        let events =
            lock_stream::subscribe(self.e2e(), &transaction.txid(), &faucet.key.public_key())
                .await?;
        self.spend(&transaction, slot).await?;
        let proof = lock_stream::await_proof(
            events,
            &transaction,
            kind,
            sdk,
            LockLimits::new(self.e2e().facts.core_block_seconds),
        )
        .await?;
        Ok(AssetLock {
            transaction,
            proof,
            one_time_key,
        })
    }

    pub async fn unbroadcast_asset_lock(
        &self,
        amount_duffs: u64,
    ) -> Result<(Transaction, PrivateKey)> {
        self.faucet()?
            .build(
                SlotOwner::Case(self.case.name),
                amount_duffs,
                Funding::UnbroadcastAssetLock(amount_duffs),
            )
            .context(HarnessError("Unbroadcast asset lock setup failed".into()))
    }

    pub async fn pay(&self, to: &Address, amount_duffs: u64) -> Result<Transaction> {
        let (tx, _) = self.pay_with_evidence(to, amount_duffs).await?;
        Ok(tx)
    }

    pub(crate) async fn pay_with_evidence(
        &self,
        to: &Address,
        amount_duffs: u64,
    ) -> Result<(Transaction, BroadcastEvidence)> {
        let faucet = self.faucet()?;
        let slot = Funding::Payment(amount_duffs);
        let input = faucet.pool.take(SlotOwner::Case(self.case.name), slot)?;
        let tx = signed(
            &[input],
            vec![TxOut {
                value: amount_duffs,
                script_pubkey: to.script_pubkey(),
            }],
            None,
            &faucet.key,
            faucet.network,
        )?;
        let evidence = self.spend(&tx, slot).await?;
        Ok((tx, evidence))
    }
}
