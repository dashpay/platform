#[cfg(test)]
use crate::config::{NetworkKind, QuorumSource};
use crate::{
    config::E2eConfig,
    core::funding::Faucet,
    runner::{Case, CaseLogs, RunOptions},
    wait,
};
use anyhow::Result;
#[cfg(test)]
use dash_sdk::SdkBuilder;
use dash_sdk::{platform::transition::broadcast::TypedWaitResult, Sdk};
use dpp::prelude::DataContract;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, TryFromFloatSecsError},
};
use tokio::sync::OnceCell;

/// The first protocol version whose state transition waits return a receipt.
pub(crate) const RECEIPT_PROTOCOL_VERSION: u32 = 16;

pub struct NetworkFacts {
    pub protocol_version: u32,
    pub core_block_seconds: u32,
}

pub struct E2eContext {
    pub faucet: Option<Faucet>,
    pub shared_documents: OnceCell<Result<Arc<DataContract>, String>>,
    pub config: E2eConfig,
    pub sdk: Sdk,
    pub facts: NetworkFacts,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct HarnessError(pub String);
#[derive(Debug, Clone, Copy)]
pub enum WriteKind {
    IdentityCreate,
    IdentityTopUp,
    IdentityUpdate,
    CreditTransfer,
    Withdrawal,
    ContractCreate,
    ContractUpdate,
    DocumentCreate,
    DocumentReplace,
    DocumentDelete,
    DocumentErase,
    IndexOnlyCreate,
    IndexOnlyDelete,
}

#[derive(Default)]
struct Steps {
    count: usize,
    error: Option<String>,
}

pub struct CaseContext {
    shared: Arc<E2eContext>,
    pub case: Case,
    pub(crate) options: RunOptions,
    steps: Mutex<Steps>,
    pub(crate) logs: CaseLogs,
    weak_writes: AtomicUsize,
    weak_refusals: AtomicUsize,
}

impl CaseContext {
    pub fn new(ctx: Arc<E2eContext>, case: Case, opts: &RunOptions) -> Self {
        Self {
            shared: ctx,
            case,
            options: opts.clone(),
            steps: Default::default(),
            logs: Default::default(),
            weak_writes: AtomicUsize::new(0),
            weak_refusals: AtomicUsize::new(0),
        }
    }

    pub fn step(&self, name: &str) -> Result<()> {
        let mut state = self.steps.lock().unwrap();
        if self.case.steps.get(state.count).copied() != Some(name) {
            let msg = format!(
                "Unexpected step {name:?}, expected {:?}",
                self.case.steps.get(state.count)
            );
            state.error = Some(msg.clone());
            return Err(HarnessError(msg).into());
        }
        state.count += 1;
        Ok(())
    }
    pub(crate) fn step_error(&self) -> Option<String> {
        self.steps.lock().unwrap().error.clone()
    }
    pub(crate) fn reached(&self) -> &[&'static str] {
        &self.case.steps[..self.steps.lock().unwrap().count]
    }

    pub fn e2e(&self) -> &E2eContext {
        &self.shared
    }

    pub(crate) fn timeout_budget(&self) -> Result<Duration, TryFromFloatSecsError> {
        let blocks =
            u64::from(self.case.core_blocks) * u64::from(self.shared.facts.core_block_seconds) * 3;
        Duration::try_from_secs_f64(
            (self.case.timeout.as_secs_f64() + blocks as f64) * self.options.timeout_scale,
        )
    }

    pub fn permit_broadcast(&self) -> Result<()> {
        self.options.permit_broadcast()
    }

    pub fn weak_writes(&self) -> usize {
        self.weak_writes.load(Relaxed)
    }

    pub fn weak_refusals(&self) -> usize {
        self.weak_refusals.load(Relaxed)
    }
    pub(crate) fn record_weak_refusal(&self) {
        self.weak_refusals.fetch_add(1, Relaxed);
    }

    pub fn accept<T>(&self, waited: &TypedWaitResult<T>, kind: WriteKind) -> Result<()> {
        if waited.is_execution_proved() {
            return Ok(());
        }
        if self.shared.facts.protocol_version < RECEIPT_PROTOCOL_VERSION
            && matches!(
                kind,
                WriteKind::IdentityTopUp
                    | WriteKind::CreditTransfer
                    | WriteKind::Withdrawal
                    | WriteKind::ContractUpdate
                    | WriteKind::DocumentErase
                    | WriteKind::IndexOnlyCreate
                    | WriteKind::IndexOnlyDelete
            )
        {
            self.weak_writes.fetch_add(1, Relaxed);
            return Ok(());
        }
        anyhow::bail!("Execution not proved for {kind:?}")
    }

    pub async fn eventually<T, F, Fut>(&self, what: &str, f: F) -> Result<T>
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = Result<Option<T>>> + Send,
    {
        wait::until(what, Duration::from_secs(30), Duration::from_millis(500), f).await
    }
}

#[cfg(test)]
pub(crate) fn offline(protocol_version: u32) -> Arc<E2eContext> {
    Arc::new(E2eContext {
        faucet: None,
        shared_documents: Default::default(),
        sdk: SdkBuilder::new_mock().build().unwrap(),
        config: E2eConfig {
            faucet: None,
            network: NetworkKind::Regtest,
            quorum_source: QuorumSource::CoreRpc,
            dapi_ca_cert: None,
            utxo_source: None,
            insight_url: None,
            dapi_addresses: vec![],
            core_rpc: None,
            core_block_seconds: 60,
            jobs: 4,
        },
        facts: NetworkFacts {
            protocol_version,
            core_block_seconds: 60,
        },
    })
}
