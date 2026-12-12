//! Reusable test doubles shared across crate unit tests:
//! - [`ScriptedBroadcaster`]: programmable `TransactionBroadcaster`
//! - [`NoopEventHandler`]: no-op `EventHandler` + `PlatformEventHandler`
//! - [`StaticContractProvider`]: `ContextProvider` serving static `DataContract`s
//! - [`ScriptedIdentitySigner`]: programmable `Signer<IdentityPublicKey>`
//! - [`StubPlatformSigner`]: programmable `Signer<PlatformAddress>`
//! - [`UnreachableProver`]: `OrchardProver` that panics if invoked

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::{ContextProvider, DataContract, Identifier};
use dash_spv::EventHandler;
use dashcore::{Transaction, Txid};
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::BinaryData;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use tokio::sync::Notify;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::events::PlatformEventHandler;
use crate::util::lock_unpoisoned;

// ---------------------------------------------------------------------------
// ScriptedBroadcaster
// ---------------------------------------------------------------------------

/// Outcome returned by [`ScriptedBroadcaster`].
#[derive(Clone, Debug)]
pub(crate) enum BroadcastOutcome {
    Ok,
    Rejected(String),
    MaybeSent(String),
}

type BroadcastProbe = Box<dyn Fn(&Transaction) + Send + Sync>;

/// Programmable `TransactionBroadcaster` replacing one-off mock structs.
pub(crate) struct ScriptedBroadcaster {
    default_outcome: BroadcastOutcome,
    scripted: Mutex<VecDeque<BroadcastOutcome>>,
    recorded: Mutex<Vec<Transaction>>,
    probe: Option<BroadcastProbe>,
    gate: Option<(Arc<Notify>, Arc<Notify>)>,
    calls: AtomicUsize,
}

#[allow(dead_code)]
impl ScriptedBroadcaster {
    pub(crate) fn accepting() -> Self {
        Self::with_default(BroadcastOutcome::Ok)
    }

    pub(crate) fn rejecting(reason: impl Into<String>) -> Self {
        Self::with_default(BroadcastOutcome::Rejected(reason.into()))
    }

    pub(crate) fn maybe_sent(reason: impl Into<String>) -> Self {
        Self::with_default(BroadcastOutcome::MaybeSent(reason.into()))
    }

    pub(crate) fn with_default(default_outcome: BroadcastOutcome) -> Self {
        Self {
            default_outcome,
            scripted: Mutex::default(),
            recorded: Mutex::default(),
            probe: None,
            gate: None,
            calls: AtomicUsize::new(0),
        }
    }

    pub(crate) fn with_sequence(outcomes: impl IntoIterator<Item = BroadcastOutcome>) -> Self {
        let mut b = Self::accepting();
        b.scripted = Mutex::new(outcomes.into_iter().collect());
        b
    }

    pub(crate) fn with_probe(
        mut self,
        probe: impl Fn(&Transaction) + Send + Sync + 'static,
    ) -> Self {
        self.probe = Some(Box::new(probe));
        self
    }

    /// Pause each `broadcast` call after signaling `entered` until `release` fires.
    pub(crate) fn with_gate(mut self, entered: Arc<Notify>, release: Arc<Notify>) -> Self {
        self.gate = Some((entered, release));
        self
    }

    pub(crate) fn push_outcome(&self, outcome: BroadcastOutcome) {
        lock_unpoisoned(&self.scripted).push_back(outcome);
    }

    pub(crate) fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(crate) fn transactions(&self) -> Vec<Transaction> {
        lock_unpoisoned(&self.recorded).clone()
    }

    pub(crate) fn txids(&self) -> Vec<Txid> {
        lock_unpoisoned(&self.recorded)
            .iter()
            .map(Transaction::txid)
            .collect()
    }
}

#[async_trait]
impl TransactionBroadcaster for ScriptedBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock_unpoisoned(&self.recorded).push(transaction.clone());
        if let Some(probe) = &self.probe {
            probe(transaction);
        }
        if let Some((entered, release)) = &self.gate {
            entered.notify_one();
            release.notified().await;
        }
        let outcome = lock_unpoisoned(&self.scripted)
            .pop_front()
            .unwrap_or_else(|| self.default_outcome.clone());
        match outcome {
            BroadcastOutcome::Ok => Ok(transaction.txid()),
            BroadcastOutcome::Rejected(reason) => Err(BroadcastError::Rejected { reason }),
            BroadcastOutcome::MaybeSent(reason) => Err(BroadcastError::MaybeSent { reason }),
        }
    }
}

// ---------------------------------------------------------------------------
// NoopEventHandler
// ---------------------------------------------------------------------------

/// No-op `EventHandler` and `PlatformEventHandler` shared across tests.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct NoopEventHandler;

impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

// ---------------------------------------------------------------------------
// StaticContractProvider
// ---------------------------------------------------------------------------

/// In-memory `ContextProvider` returning registered `DataContract`s by ID.
#[derive(Debug, Default)]
pub(crate) struct StaticContractProvider {
    contracts: BTreeMap<Identifier, Arc<DataContract>>,
}

#[allow(dead_code)]
impl StaticContractProvider {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_contract(mut self, contract: Arc<DataContract>) -> Self {
        self.contracts.insert(contract.id(), contract);
        self
    }

    pub(crate) fn with_contracts(
        mut self,
        contracts: impl IntoIterator<Item = Arc<DataContract>>,
    ) -> Self {
        for c in contracts {
            self.contracts.insert(c.id(), c);
        }
        self
    }
}

impl ContextProvider for StaticContractProvider {
    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Ok([0u8; 48])
    }

    fn get_data_contract(
        &self,
        data_contract_id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self.contracts.get(data_contract_id).cloned())
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<
        Option<dpp::data_contract::associated_token::token_configuration::TokenConfiguration>,
        ContextProviderError,
    > {
        Ok(None)
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

// ---------------------------------------------------------------------------
// ScriptedIdentitySigner
// ---------------------------------------------------------------------------

type KeyFilterFn = Box<dyn Fn(&IdentityPublicKey) -> bool + Send + Sync>;
type SignHookFn =
    Box<dyn Fn(&IdentityPublicKey, &[u8]) -> Result<BinaryData, ProtocolError> + Send + Sync>;

/// Programmable `Signer<IdentityPublicKey>` for identity/document/token tests.
pub(crate) struct ScriptedIdentitySigner {
    can_sign: Option<KeyFilterFn>,
    sign_fn: Option<SignHookFn>,
    signed_key_ids: Mutex<Vec<u32>>,
}

#[allow(dead_code)]
impl ScriptedIdentitySigner {
    /// Signs any key with a fixed dummy signature.
    pub(crate) fn fixed() -> Self {
        Self {
            can_sign: None,
            sign_fn: None,
            signed_key_ids: Mutex::default(),
        }
    }

    /// Declines all keys (`can_sign_with` returns `false`).
    pub(crate) fn keyless() -> Self {
        Self::fixed().with_filter(|_| false)
    }

    pub(crate) fn with_filter(
        mut self,
        f: impl Fn(&IdentityPublicKey) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.can_sign = Some(Box::new(f));
        self
    }

    pub(crate) fn with_sign(
        mut self,
        f: impl Fn(&IdentityPublicKey, &[u8]) -> Result<BinaryData, ProtocolError>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.sign_fn = Some(Box::new(f));
        self
    }

    pub(crate) fn signed_key_ids(&self) -> Vec<u32> {
        lock_unpoisoned(&self.signed_key_ids).clone()
    }
}

impl std::fmt::Debug for ScriptedIdentitySigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedIdentitySigner").finish()
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for ScriptedIdentitySigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        lock_unpoisoned(&self.signed_key_ids).push(key.id());
        if let Some(f) = &self.sign_fn {
            f(key, data)
        } else {
            Ok(BinaryData::new(vec![0u8; 65]))
        }
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let sig = self.sign(key, data).await?;
        Ok(AddressWitness::P2pkh { signature: sig })
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.can_sign.as_ref().map(|f| f(key)).unwrap_or(true)
    }
}

// ---------------------------------------------------------------------------
// StubPlatformSigner
// ---------------------------------------------------------------------------

type AddrFilterFn = Box<dyn Fn(&PlatformAddress) -> bool + Send + Sync>;

/// Programmable `Signer<PlatformAddress>` for address transfer/withdrawal tests.
pub(crate) struct StubPlatformSigner {
    can_sign: Option<AddrFilterFn>,
    stores_pubkeys: bool,
    fail_with: Option<String>,
}

#[allow(dead_code)]
impl StubPlatformSigner {
    pub(crate) fn accepting() -> Self {
        Self {
            can_sign: None,
            stores_pubkeys: false,
            fail_with: None,
        }
    }

    pub(crate) fn with_filter(
        mut self,
        f: impl Fn(&PlatformAddress) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.can_sign = Some(Box::new(f));
        self
    }

    pub(crate) fn storing_public_keys(mut self) -> Self {
        self.stores_pubkeys = true;
        self
    }

    pub(crate) fn failing(reason: impl Into<String>) -> Self {
        Self {
            can_sign: None,
            stores_pubkeys: false,
            fail_with: Some(reason.into()),
        }
    }
}

impl std::fmt::Debug for StubPlatformSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StubPlatformSigner").finish()
    }
}

#[async_trait]
impl Signer<PlatformAddress> for StubPlatformSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if let Some(msg) = &self.fail_with {
            return Err(ProtocolError::Generic(msg.clone()));
        }
        Ok(BinaryData::new(vec![0u8; 65]))
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let sig = self.sign(key, data).await?;
        Ok(AddressWitness::P2pkh { signature: sig })
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.can_sign.as_ref().map(|f| f(key)).unwrap_or(true)
    }
}

// ---------------------------------------------------------------------------
// UnreachableProver (shielded)
// ---------------------------------------------------------------------------

/// `OrchardProver` that panics if invoked; for tests that exercise pre-proving paths.
#[cfg(feature = "shielded")]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct UnreachableProver;

#[cfg(feature = "shielded")]
impl dpp::shielded::builder::OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &grovedb_commitment_tree::ProvingKey {
        panic!("UnreachableProver should never be asked for a proving key")
    }
}

#[cfg(feature = "shielded")]
impl dpp::shielded::builder::OrchardProver for &UnreachableProver {
    fn proving_key(&self) -> &grovedb_commitment_tree::ProvingKey {
        panic!("UnreachableProver should never be asked for a proving key")
    }
}

/// Convenience helper: create a mock SDK on `Network::Testnet` without repeating boilerplate.
#[allow(dead_code)]
pub(crate) fn mock_testnet_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .expect("build mock testnet sdk")
}
