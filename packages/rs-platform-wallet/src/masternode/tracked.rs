//! Tracked masternodes: nodes followed independently of any wallet, persisted per network
//! without storing secrets.

use super::list::MasternodeListSummary;
use super::locator::{
    operator_identity_ids, p2pkh_script_hash, MasternodeKeyReference, MasternodeKeyRole,
};
use super::record::{
    owner_payout_script, platform_http_port, provider_hash_to_20, provider_hash_to_32,
    ListMembership, MasternodeRecord, MasternodeSource, MasternodeStatus,
};
use super::special_tx::{display_hex, require_requested_transaction};
use crate::changeset::{PersistenceCapabilities, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::manager::PlatformWalletManager;
use crate::spv::SpvRuntime;
use crate::util::{lock_unpoisoned, now_secs};
use crate::wallet::masternode_withdrawal::{
    execute_masternode_withdrawal, provider_owner_key_path, MasternodeWithdrawalKey,
    RawSecretCoreSigner,
};
use crate::wallet::outpoint_locks::{
    named_collateral, persist_outpoint_locks, track_masternode_collaterals,
    untrack_masternode_collateral_blocking,
};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use dash_sdk::platform::Fetch;
use dashcore::address::{NetworkUnchecked, Payload};
use dashcore::transaction::special_transaction::provider_registration::ProviderMasternodeType;
use dashcore::transaction::TransactionPayload;
use dashcore::{Address as DashAddress, Network, OutPoint, PubkeyHash, Transaction};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, Purpose};
use dpp::prelude::Identifier;
use key_wallet_manager::WalletManager;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationDetails {
    pub height: u32,
    pub collateral: ([u8; 32], u32),
    pub owner_key_hash: [u8; 20],
    pub voting_key_hash: [u8; 20],
    pub operator_public_key: [u8; 48],
    pub payout_script: Vec<u8>,
    pub service_address: Option<String>,
    pub is_evonode: bool,
    pub platform_node_id: Option<[u8; 20]>,
    pub platform_http_port: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlatformKeySnapshot {
    pub owner_key_hash: Option<[u8; 20]>,
    pub payout_key_hash: Option<[u8; 20]>,
    pub operator_payout_key_hash: Option<[u8; 20]>,
    pub owner_identity_balance: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackedMasternodeSnapshot {
    pub list: Option<MasternodeListSummary>,
    pub ever_listed: bool,
    pub registration: Option<RegistrationDetails>,
    pub platform: Option<PlatformKeySnapshot>,
    pub refreshed_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedMasternode {
    pub pro_tx_hash: [u8; 32],
    pub label: Option<String>,
    pub added_at: u64,
    pub snapshot: TrackedMasternodeSnapshot,
}

impl TrackedMasternode {
    fn key_reference_with(&self, list: Option<&MasternodeListSummary>) -> MasternodeKeyReference {
        let r = self.snapshot.registration.as_ref();
        let p = self.snapshot.platform.as_ref();
        MasternodeKeyReference {
            owner_key_hash: p
                .and_then(|p| p.owner_key_hash)
                .or(r.map(|r| r.owner_key_hash)),
            voting_key_id: list
                .map(|l| l.voting_key_id)
                .or(r.map(|r| r.voting_key_hash)),
            operator_public_key: list
                .map(|l| l.operator_public_key)
                .or(r.map(|r| r.operator_public_key)),
            platform_node_id: list
                .and_then(|l| l.platform_node_id)
                .or(r.and_then(|r| r.platform_node_id)),
            payout_key_hash: p
                .and_then(|p| p.payout_key_hash)
                .or(r.and_then(|r| p2pkh_script_hash(&r.payout_script))),
            operator_payout_key_hash: p.and_then(|p| p.operator_payout_key_hash),
        }
    }
    pub fn key_reference(&self) -> MasternodeKeyReference {
        self.key_reference_with(self.snapshot.list.as_ref())
    }
    pub fn record(&self, list_now: Option<Option<&MasternodeListSummary>>) -> MasternodeRecord {
        let list = list_now.flatten().or(self.snapshot.list.as_ref());
        let reg = self.snapshot.registration.as_ref();
        let keys = self.key_reference_with(list);
        let membership = match list_now {
            None => ListMembership::ListUnavailable,
            Some(None) => ListMembership::Absent,
            Some(Some(e)) if e.is_valid => ListMembership::ValidEntry,
            Some(Some(_)) => ListMembership::InvalidEntry,
        };
        let payout = self
            .snapshot
            .platform
            .as_ref()
            .and_then(|p| p.payout_key_hash)
            .map(|h| p2pkh_script(&h))
            .or_else(|| {
                reg.map(|r| r.payout_script.clone())
                    .filter(|s| !s.is_empty())
            });
        let svc = list
            .and_then(|l| l.service_address.map(|a| a.to_string()))
            .or_else(|| reg.and_then(|r| r.service_address.clone()));
        let http = list
            .and_then(|l| l.platform_http_port)
            .or(reg.and_then(|r| r.platform_http_port));
        MasternodeRecord {
            pro_tx_hash: self.pro_tx_hash,
            has_registration: reg.is_some(),
            registration_height: reg.map_or(0, |r| r.height),
            service_address: svc,
            platform_http_port: http,
            is_evonode: list.map_or_else(|| reg.is_some_and(|r| r.is_evonode), |l| l.is_evonode),
            owner_key_hash: keys.owner_key_hash,
            voting_key_hash: keys.voting_key_id,
            operator_public_key: keys.operator_public_key,
            platform_node_id: keys.platform_node_id,
            payout_script: payout,
            collateral: reg.map(|r| r.collateral),
            status: MasternodeStatus::from_membership(membership),
            source: MasternodeSource::Tracked,
            label: self.label.clone(),
            ..Default::default()
        }
    }
}
fn p2pkh_script(hash: &[u8; 20]) -> Vec<u8> {
    [&[0x76, 0xa9, 0x14][..], hash, &[0x88, 0xac]].concat()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MasternodeCapabilities {
    pub can_withdraw: bool,
    pub can_vote: bool,
    pub can_update_service: bool,
    pub identifies_platform_node: bool,
}

pub fn capabilities_for_roles(
    roles: impl IntoIterator<Item = MasternodeKeyRole>,
) -> MasternodeCapabilities {
    let mut caps = MasternodeCapabilities::default();
    for role in roles {
        match role {
            MasternodeKeyRole::Owner | MasternodeKeyRole::OwnerPayout => caps.can_withdraw = true,
            MasternodeKeyRole::Voting => caps.can_vote = true,
            MasternodeKeyRole::Operator => caps.can_update_service = true,
            MasternodeKeyRole::PlatformNode => caps.identifies_platform_node = true,
            MasternodeKeyRole::OperatorPayout => {}
        }
    }
    caps
}

// Snapshot JSON codec (unconditional `serde_json::Value`; no `serde` derive dependency).
const SNAPSHOT_JSON_VERSION: u64 = 1;
fn hex_opt<const N: usize>(b: Option<[u8; N]>) -> Value {
    b.map(hex::encode).map_or(Value::Null, Value::String)
}
fn parse_hex<const N: usize>(v: &Value, key: &str) -> Option<[u8; N]> {
    hex::decode(v[key].as_str()?)
        .ok()?
        .as_slice()
        .try_into()
        .ok()
}

pub fn snapshot_to_json(snapshot: &TrackedMasternodeSnapshot) -> String {
    let list = snapshot.list.as_ref().map(|l| {
        let addrs: Vec<_> = l
            .service_addresses
            .iter()
            .map(ToString::to_string)
            .collect();
        json!({
            "proTxHash": hex::encode(l.pro_tx_hash),
            "serviceAddress": l.service_address.map(|a| a.to_string()),
            "serviceAddresses": addrs,
            "platformHttpPort": l.platform_http_port,
            "operatorPubKey": hex::encode(l.operator_public_key),
            "votingKeyId": hex::encode(l.voting_key_id),
            "platformNodeId": hex_opt(l.platform_node_id),
            "isValid": l.is_valid,
            "isEvonode": l.is_evonode,
            "hasExtendedNetInfo": l.has_extended_net_info,
            "operatorKeyIsLegacy": l.operator_key_is_legacy,
        })
    });
    let registration = snapshot.registration.as_ref().map(|r| {
        json!({
            "height": r.height,
            "collateralTxid": hex::encode(r.collateral.0),
            "collateralVout": r.collateral.1,
            "ownerKeyHash": hex::encode(r.owner_key_hash),
            "votingKeyHash": hex::encode(r.voting_key_hash),
            "operatorPubKey": hex::encode(r.operator_public_key),
            "payoutScript": hex::encode(&r.payout_script),
            "serviceAddress": r.service_address,
            "isEvonode": r.is_evonode,
            "platformNodeId": hex_opt(r.platform_node_id),
            "platformHttpPort": r.platform_http_port,
        })
    });
    let platform = snapshot.platform.as_ref().map(|p| {
        json!({
            "ownerKeyHash": hex_opt(p.owner_key_hash),
            "payoutKeyHash": hex_opt(p.payout_key_hash),
            "operatorPayoutKeyHash": hex_opt(p.operator_payout_key_hash),
            "ownerIdentityBalance": p.owner_identity_balance,
        })
    });
    json!({
        "v": SNAPSHOT_JSON_VERSION,
        "everListed": snapshot.ever_listed,
        "refreshedAt": snapshot.refreshed_at,
        "list": list,
        "registration": registration,
        "platform": platform,
    })
    .to_string()
}

pub fn snapshot_from_json(text: &str) -> TrackedMasternodeSnapshot {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return TrackedMasternodeSnapshot::default();
    };
    let list = (|| {
        let lv = &v["list"];
        let addr: Option<SocketAddr> = lv["serviceAddress"].as_str().and_then(|s| s.parse().ok());
        let addrs = lv["serviceAddresses"]
            .as_array()
            .map(|a| a.iter().filter_map(|e| e.as_str()?.parse().ok()).collect())
            .unwrap_or_else(|| addr.into_iter().collect());
        Some(MasternodeListSummary {
            pro_tx_hash: parse_hex(lv, "proTxHash")?,
            service_address: addr,
            service_addresses: addrs,
            platform_http_port: lv["platformHttpPort"].as_u64().map(|p| p as u16),
            operator_public_key: parse_hex(lv, "operatorPubKey")?,
            voting_key_id: parse_hex(lv, "votingKeyId")?,
            platform_node_id: parse_hex(lv, "platformNodeId"),
            is_valid: lv["isValid"].as_bool()?,
            is_evonode: lv["isEvonode"].as_bool()?,
            has_extended_net_info: lv["hasExtendedNetInfo"].as_bool().unwrap_or(false),
            operator_key_is_legacy: lv["operatorKeyIsLegacy"].as_bool().unwrap_or(false),
        })
    })();
    let registration = (|| {
        let rv = &v["registration"];
        Some(RegistrationDetails {
            height: rv["height"].as_u64()? as u32,
            collateral: (
                parse_hex(rv, "collateralTxid")?,
                rv["collateralVout"].as_u64()? as u32,
            ),
            owner_key_hash: parse_hex(rv, "ownerKeyHash")?,
            voting_key_hash: parse_hex(rv, "votingKeyHash")?,
            operator_public_key: parse_hex(rv, "operatorPubKey")?,
            payout_script: hex::decode(rv["payoutScript"].as_str()?).ok()?,
            service_address: rv["serviceAddress"].as_str().map(str::to_string),
            is_evonode: rv["isEvonode"].as_bool()?,
            platform_node_id: parse_hex(rv, "platformNodeId"),
            platform_http_port: rv["platformHttpPort"].as_u64().map(|p| p as u16),
        })
    })();
    let pv = &v["platform"];
    let platform = pv.is_object().then(|| PlatformKeySnapshot {
        owner_key_hash: parse_hex(pv, "ownerKeyHash"),
        payout_key_hash: parse_hex(pv, "payoutKeyHash"),
        operator_payout_key_hash: parse_hex(pv, "operatorPayoutKeyHash"),
        owner_identity_balance: pv["ownerIdentityBalance"].as_u64(),
    });
    TrackedMasternodeSnapshot {
        list,
        ever_listed: v["everListed"].as_bool().unwrap_or(false),
        registration,
        platform,
        refreshed_at: v["refreshedAt"].as_u64(),
    }
}
pub(crate) type TrackedMasternodeMap = BTreeMap<[u8; 32], TrackedMasternode>;
fn inv(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(msg.into())
}
fn id_err(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(msg.into())
}
fn not_tracked(pro_tx_hash: &[u8; 32]) -> PlatformWalletError {
    inv(format!(
        "masternode {} is not tracked",
        display_hex(pro_tx_hash)
    ))
}
fn find_entry<'a>(
    list: Option<&'a [MasternodeListSummary]>,
    pro_tx_hash: &[u8; 32],
) -> Option<Option<&'a MasternodeListSummary>> {
    list.map(|s| s.iter().find(|e| e.pro_tx_hash == *pro_tx_hash))
}
fn key_hash20(identity: &Identity, purpose: Purpose) -> Option<[u8; 20]> {
    identity
        .public_keys()
        .values()
        .find(|k| k.purpose() == purpose)
        .and_then(|k| k.data().as_slice().try_into().ok())
}
fn number_records(records: &mut [MasternodeRecord]) {
    let (mut evo, mut reg) = (0u32, 0u32);
    for (idx, r) in records.iter_mut().enumerate() {
        r.order_index = idx as u32;
        let counter = if r.is_evonode { &mut evo } else { &mut reg };
        *counter += 1;
        r.type_index = *counter;
    }
}

#[derive(Default)]
pub(crate) struct TrackedMasternodeRegistry {
    rows: RwLock<TrackedMasternodeMap>,
    gates: Mutex<BTreeMap<[u8; 32], Arc<tokio::sync::Mutex<()>>>>,
}

impl TrackedMasternodeRegistry {
    fn read_rows(&self) -> RwLockReadGuard<'_, TrackedMasternodeMap> {
        self.rows.read().unwrap_or_else(PoisonError::into_inner)
    }
    fn write_rows(&self) -> RwLockWriteGuard<'_, TrackedMasternodeMap> {
        self.rows.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct TrackedMasternodes {
    registry: Arc<TrackedMasternodeRegistry>,
    spv: Arc<SpvRuntime>,
    sdk: Arc<dash_sdk::Sdk>,
    persister: Arc<dyn PlatformWalletPersistence>,
    network: Network,
    wallet_manager: Arc<tokio::sync::RwLock<WalletManager<PlatformWalletInfo>>>,
}
fn mutate_registry_and_persist<T>(
    registry: &TrackedMasternodeRegistry,
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    mutation: impl FnOnce(&mut TrackedMasternodeMap) -> Result<T, PlatformWalletError>,
) -> Result<T, PlatformWalletError> {
    let mut guard = registry.write_rows();
    let before = guard.clone();
    let result = match mutation(&mut guard) {
        Ok(r) => r,
        Err(e) => {
            *guard = before;
            return Err(e);
        }
    };
    let records: Vec<TrackedMasternode> = guard.values().cloned().collect();
    if let Err(e) = persister.persist_tracked_masternodes(network, &records) {
        *guard = before;
        return Err(PlatformWalletError::WalletCreation(format!(
            "failed to persist tracked masternodes: {e}"
        )));
    }
    Ok(result)
}

#[derive(Default)]
struct RefreshOutcome {
    list_now: Option<Vec<MasternodeListSummary>>,
    first_error: Option<PlatformWalletError>,
}
async fn refresh_row_and_persist<F, Fut>(
    registry: &TrackedMasternodeRegistry,
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    pro_tx_hash: &[u8; 32],
    learn: F,
) -> Result<(TrackedMasternode, RefreshOutcome), PlatformWalletError>
where
    F: FnOnce(TrackedMasternodeSnapshot) -> Fut,
    Fut: std::future::Future<Output = (TrackedMasternodeSnapshot, RefreshOutcome)>,
{
    let gate = {
        let mut gates = lock_unpoisoned(&registry.gates);
        gates.retain(|_, g| Arc::strong_count(g) > 1);
        Arc::clone(gates.entry(*pro_tx_hash).or_default())
    };
    let _gate = gate.lock_owned().await;
    let mut tracked = registry
        .read_rows()
        .get(pro_tx_hash)
        .cloned()
        .ok_or_else(|| not_tracked(pro_tx_hash))?;
    let (snapshot, outcome) = learn(tracked.snapshot).await;
    tracked.snapshot = snapshot;
    tracked.label = mutate_registry_and_persist(registry, persister, network, |guard| {
        let live = guard
            .get_mut(pro_tx_hash)
            .ok_or_else(|| not_tracked(pro_tx_hash))?;
        live.snapshot = tracked.snapshot.clone();
        Ok(live.label.clone())
    })?;
    Ok((tracked, outcome))
}
async fn first_operator_identity<F, Fut, E>(
    ids: impl IntoIterator<Item = Identifier>,
    mut fetch: F,
) -> Result<Option<Identity>, E>
where
    F: FnMut(Identifier) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Identity>, E>>,
{
    for id in ids {
        if let Some(identity) = fetch(id).await? {
            return Ok(Some(identity));
        }
    }
    Ok(None)
}

impl std::fmt::Debug for TrackedMasternodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackedMasternodes")
            .field("network", &self.network)
            .finish_non_exhaustive()
    }
}

impl TrackedMasternodes {
    pub fn durable(&self) -> bool {
        self.persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::TRACKED_MASTERNODES)
    }
    pub(crate) fn load_from_persistence(&self) {
        match self.persister.load_tracked_masternodes(self.network) {
            Ok(rows) => {
                let mut guard = self.registry.write_rows();
                for row in rows {
                    guard.insert(row.pro_tx_hash, row);
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to load tracked masternodes; starting empty")
            }
        }
    }
    pub(crate) fn known_collaterals(&self) -> BTreeSet<OutPoint> {
        self.registry
            .read_rows()
            .values()
            .filter_map(|t| {
                let reg = t.snapshot.registration.as_ref()?;
                Some(named_collateral(&t.pro_tx_hash, reg.collateral))
            })
            .collect()
    }
    pub fn hashes(&self) -> BTreeSet<[u8; 32]> {
        self.registry.read_rows().keys().copied().collect()
    }
    pub fn get(&self, pro_tx_hash: &[u8; 32]) -> Option<TrackedMasternode> {
        self.registry.read_rows().get(pro_tx_hash).cloned()
    }
    pub fn track_blocking(
        &self,
        pro_tx_hash: [u8; 32],
        label: Option<String>,
    ) -> Result<MasternodeRecord, PlatformWalletError> {
        let list = self.spv.masternode_list_summaries_blocking();
        let entry = find_entry(list.as_deref(), &pro_tx_hash);
        let tracked = mutate_registry_and_persist(
            &self.registry,
            self.persister.as_ref(),
            self.network,
            |guard| {
                if guard.contains_key(&pro_tx_hash) {
                    return Err(inv("this masternode is already tracked"));
                }
                let flat = entry.flatten();
                let tracked = TrackedMasternode {
                    pro_tx_hash,
                    label: label.filter(|l| !l.trim().is_empty()),
                    added_at: now_secs(),
                    snapshot: TrackedMasternodeSnapshot {
                        list: flat.cloned(),
                        ever_listed: flat.is_some(),
                        ..Default::default()
                    },
                };
                guard.insert(pro_tx_hash, tracked.clone());
                Ok(tracked)
            },
        )?;
        Ok(tracked.record(entry))
    }
    pub fn untrack_blocking(&self, pro_tx_hash: &[u8; 32]) -> Result<bool, PlatformWalletError> {
        let removed = mutate_registry_and_persist(
            &self.registry,
            self.persister.as_ref(),
            self.network,
            |guard| Ok(guard.remove(pro_tx_hash)),
        )?;
        if let Some(col) = removed
            .as_ref()
            .and_then(|t| t.snapshot.registration.as_ref())
            .map(|r| named_collateral(pro_tx_hash, r.collateral))
        {
            if !self.known_collaterals().contains(&col) {
                untrack_masternode_collateral_blocking(self.wallet_manager.as_ref(), &col);
            }
        }
        Ok(removed.is_some())
    }
    pub fn set_label_blocking(
        &self,
        pro_tx_hash: &[u8; 32],
        label: Option<String>,
    ) -> Result<(), PlatformWalletError> {
        mutate_registry_and_persist(&self.registry, self.persister.as_ref(), self.network, |g| {
            let t = g
                .get_mut(pro_tx_hash)
                .ok_or_else(|| not_tracked(pro_tx_hash))?;
            t.label = label.filter(|l| !l.trim().is_empty());
            Ok(())
        })
    }
    pub fn list_blocking(&self) -> Vec<MasternodeRecord> {
        let list = self.spv.masternode_list_summaries_blocking();
        let mut rows: Vec<_> = self.registry.read_rows().values().cloned().collect();
        rows.sort_by_key(|t| (t.added_at, t.pro_tx_hash));
        let mut records: Vec<_> = rows
            .iter()
            .map(|t| t.record(find_entry(list.as_deref(), &t.pro_tx_hash)))
            .collect();
        number_records(&mut records);
        records
    }
    pub async fn refresh(
        &self,
        pro_tx_hash: &[u8; 32],
    ) -> Result<MasternodeRecord, PlatformWalletError> {
        let (tracked, outcome) = refresh_row_and_persist(
            &self.registry,
            self.persister.as_ref(),
            self.network,
            pro_tx_hash,
            |snapshot| self.learn(pro_tx_hash, snapshot),
        )
        .await?;
        if let Some(reg) = tracked.snapshot.registration.as_ref() {
            let col = named_collateral(&tracked.pro_tx_hash, reg.collateral);
            let locked =
                track_masternode_collaterals(&self.wallet_manager, &BTreeSet::from([col])).await;
            persist_outpoint_locks(self.persister.as_ref(), locked);
        }
        if let Some(e) = outcome.first_error {
            return Err(e);
        }
        Ok(tracked.record(find_entry(outcome.list_now.as_deref(), pro_tx_hash)))
    }
    async fn learn(
        &self,
        pro_tx_hash: &[u8; 32],
        mut snap: TrackedMasternodeSnapshot,
    ) -> (TrackedMasternodeSnapshot, RefreshOutcome) {
        let list_now = self.spv.masternode_list_summaries().await;
        if let Some(e) = find_entry(list_now.as_deref(), pro_tx_hash).flatten() {
            snap.list = Some(e.clone());
            snap.ever_listed = true;
        }
        let mut display = *pro_tx_hash;
        display.reverse();
        let mut first_error = None;
        let mut note = |what: &str, e: dash_sdk::Error| {
            first_error.get_or_insert(id_err(format!("failed to fetch {what}: {e}")));
        };
        match Identity::fetch(self.sdk.as_ref(), Identifier::from(display)).await {
            Ok(Some(id)) => {
                let p = snap.platform.get_or_insert_with(Default::default);
                p.owner_key_hash = key_hash20(&id, Purpose::OWNER).or(p.owner_key_hash);
                p.payout_key_hash = key_hash20(&id, Purpose::TRANSFER).or(p.payout_key_hash);
                p.owner_identity_balance = Some(id.balance());
            }
            Ok(None) => {}
            Err(e) => note("the masternode's owner identity", e),
        }
        let op_key = snap
            .list
            .as_ref()
            .map(|l| l.operator_public_key)
            .or(snap.registration.as_ref().map(|r| r.operator_public_key));
        if let Some(op_key) = op_key {
            let ids = operator_identity_ids(&display, &op_key);
            match first_operator_identity(ids, |id| Identity::fetch(self.sdk.as_ref(), id)).await {
                Ok(Some(id)) => {
                    let p = snap.platform.get_or_insert_with(Default::default);
                    p.operator_payout_key_hash =
                        key_hash20(&id, Purpose::TRANSFER).or(p.operator_payout_key_hash);
                }
                Ok(None) => {}
                Err(e) => note("the masternode's operator identity", e),
            }
        }
        if snap.registration.is_none() {
            match self.sdk.get_transaction(&hex::encode(display)).await {
                Ok(Some(f)) => match fetched_registration(pro_tx_hash, &f.transaction, f.height) {
                    Ok(Some(d)) => snap.registration = Some(d),
                    Ok(None) => {}
                    Err(e) => {
                        first_error.get_or_insert(e);
                    }
                },
                Ok(None) => {}
                Err(e) => note("the registration transaction", e),
            }
        }
        if first_error.is_none() {
            snap.refreshed_at = Some(now_secs());
        }
        (
            snap,
            RefreshOutcome {
                list_now,
                first_error,
            },
        )
    }
    pub async fn withdraw(
        &self,
        pro_tx_hash: &[u8; 32],
        amount_credits: u64,
        role: MasternodeKeyRole,
        secret: &[u8; 32],
        destination: Option<String>,
    ) -> Result<u64, PlatformWalletError> {
        let tracked = self
            .get(pro_tx_hash)
            .ok_or_else(|| not_tracked(pro_tx_hash))?;
        let r = tracked.key_reference();
        let net = self.network;
        let signer = RawSecretCoreSigner::from_bytes(secret)?;
        let key_hash = signer.public_key_hash160();
        let (signing_key, expected, dest) = match role {
            MasternodeKeyRole::Owner => {
                if destination.is_some() {
                    return Err(inv("an owner-key withdrawal pays the registered payout address; a destination cannot be chosen"));
                }
                let exp = r.owner_key_hash.ok_or_else(|| {
                    inv("the masternode's owner key isn't known yet — refresh the node first")
                })?;
                (MasternodeWithdrawalKey::Owner, exp, None)
            }
            MasternodeKeyRole::OwnerPayout => {
                let exp = r.payout_key_hash.ok_or_else(|| {
                    inv("the masternode's payout address isn't known yet — refresh the node first")
                })?;
                let txt = destination.unwrap_or_else(|| {
                    DashAddress::new(net, Payload::PubkeyHash(PubkeyHash::from_byte_array(exp)))
                        .to_string()
                });
                let addr = txt
                    .parse::<DashAddress<NetworkUnchecked>>()
                    .map_err(|e| inv(format!("destination is not a valid Dash address: {e}")))?
                    .require_network(net)
                    .map_err(|e| inv(format!("destination is for another network: {e}")))?;
                (MasternodeWithdrawalKey::Transfer, exp, Some(addr))
            }
            _ => {
                return Err(inv(
                    "a withdrawal signs with the owner key or the payout-address key",
                ))
            }
        };
        if key_hash != expected {
            let lbl = if role == MasternodeKeyRole::Owner {
                "owner key"
            } else {
                "payout address key"
            };
            return Err(inv(format!(
                "this key does not match the masternode's {lbl} (hash160 {} vs {})",
                hex::encode(key_hash),
                hex::encode(expected),
            )));
        }
        let path = provider_owner_key_path(net, 0)?;
        execute_masternode_withdrawal(
            self.sdk.as_ref(),
            *pro_tx_hash,
            amount_credits,
            signing_key,
            expected,
            path,
            dest,
            &signer,
        )
        .await
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    pub fn tracked_masternodes_service(&self) -> TrackedMasternodes {
        TrackedMasternodes {
            registry: Arc::clone(&self.tracked_masternodes),
            spv: self.spv_arc(),
            sdk: self.sdk_arc(),
            persister: Arc::clone(&self.persister) as _,
            network: self.sdk().network,
            wallet_manager: Arc::clone(&self.wallet_manager),
        }
    }
    pub(crate) fn load_tracked_masternodes_from_persistence(&self) {
        self.tracked_masternodes_service().load_from_persistence();
    }
    pub fn tracked_masternode_hashes(&self) -> BTreeSet<[u8; 32]> {
        self.tracked_masternodes_service().hashes()
    }
    pub fn tracked_masternode(&self, pro_tx_hash: &[u8; 32]) -> Option<TrackedMasternode> {
        self.tracked_masternodes_service().get(pro_tx_hash)
    }
}
fn fetched_registration(
    pro_tx_hash: &[u8; 32],
    transaction: &Transaction,
    height: u32,
) -> Result<Option<RegistrationDetails>, PlatformWalletError> {
    require_requested_transaction(transaction, pro_tx_hash, "registration transaction")?;
    Ok(registration_from_transaction(transaction, height))
}

pub fn registration_from_transaction(tx: &Transaction, height: u32) -> Option<RegistrationDetails> {
    let Some(TransactionPayload::ProviderRegistrationPayloadType(p)) =
        &tx.special_transaction_payload
    else {
        return None;
    };
    let operator: &[u8; 48] = p.operator_public_key.as_ref();
    Some(RegistrationDetails {
        height,
        collateral: (
            provider_hash_to_32(p.collateral_outpoint.txid.as_ref()),
            p.collateral_outpoint.vout,
        ),
        owner_key_hash: provider_hash_to_20(p.owner_key_hash.as_ref()),
        voting_key_hash: provider_hash_to_20(p.voting_key_hash.as_ref()),
        operator_public_key: *operator,
        payout_script: owner_payout_script(&p.script_payout, p.payouts.as_deref())
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default(),
        service_address: p
            .service_address
            .primary_service_address()
            .map(|a| a.to_string()),
        is_evonode: p.masternode_type == ProviderMasternodeType::HighPerformance,
        platform_node_id: p.platform_node_id.map(|id| id.to_byte_array()),
        platform_http_port: platform_http_port(&p.service_address, p.platform_http_port),
    })
}

#[cfg(test)]
mod tests {
    use super::super::list::test_support::{evonode, masternode};
    use super::super::record::core_v24_vectors::*;
    use super::super::test_fixtures::{decode_tx_hex, identity_with_keys, LEGACY_PROREG_HEX};
    use super::{
        MasternodeKeyRole as Role, MasternodeStatus as St, TrackedMasternodeSnapshot as Snap, *,
    };
    use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletChangeSet};
    use crate::wallet::platform_wallet::WalletId;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn snapshot_full() -> Snap {
        Snap {
            list: Some(evonode(7)),
            ever_listed: true,
            registration: Some(RegistrationDetails {
                height: 1000,
                collateral: ([9u8; 32], 1),
                owner_key_hash: [1u8; 20],
                voting_key_hash: [2u8; 20],
                operator_public_key: [3u8; 48],
                payout_script: p2pkh_script(&[4u8; 20]),
                service_address: Some("1.2.3.4:9999".into()),
                is_evonode: true,
                platform_node_id: Some([5u8; 20]),
                platform_http_port: Some(443),
            }),
            platform: Some(PlatformKeySnapshot {
                owner_key_hash: Some([1u8; 20]),
                payout_key_hash: Some([6u8; 20]),
                operator_payout_key_hash: Some([7u8; 20]),
                owner_identity_balance: Some(123_456_789_000),
            }),
            refreshed_at: Some(1_700_000_000),
        }
    }
    fn bare(
        hash: [u8; 32],
        label: Option<&str>,
        added_at: u64,
        snapshot: Snap,
    ) -> TrackedMasternode {
        TrackedMasternode {
            pro_tx_hash: hash,
            label: label.map(str::to_string),
            added_at,
            snapshot,
        }
    }
    struct RegPersister {
        reg: Arc<TrackedMasternodeRegistry>,
        reject: AtomicBool,
        locked: AtomicBool,
        writes: Mutex<Vec<Vec<TrackedMasternode>>>,
    }
    impl PlatformWalletPersistence for RegPersister {
        fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn persist_tracked_masternodes(
            &self,
            _: Network,
            rows: &[TrackedMasternode],
        ) -> Result<(), PersistenceError> {
            self.locked
                .store(self.reg.rows.try_read().is_err(), Ordering::SeqCst);
            if self.reject.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("tracked write rejected"));
            }
            lock_unpoisoned(&self.writes).push(rows.to_vec());
            Ok(())
        }
    }
    fn reg_persister(
        init: TrackedMasternodeMap,
    ) -> (Arc<TrackedMasternodeRegistry>, Arc<RegPersister>) {
        let reg = Arc::new(TrackedMasternodeRegistry {
            rows: RwLock::new(init),
            gates: Default::default(),
        });
        let p = Arc::new(RegPersister {
            reg: Arc::clone(&reg),
            reject: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            writes: Mutex::new(Vec::new()),
        });
        (reg, p)
    }

    #[test]
    fn should_round_trip_json_persist_atomically_and_lift_records_and_registrations() {
        let partial = Snap {
            list: Some(masternode(3)),
            ever_listed: true,
            ..Default::default()
        };
        for snap in [Snap::default(), snapshot_full(), partial] {
            assert_eq!(snapshot_from_json(&snapshot_to_json(&snap)), snap);
        }
        for bad in ["not json", "{\"v\":999}"] {
            assert_eq!(snapshot_from_json(bad), Snap::default());
        }
        let (reg, p) = reg_persister(TrackedMasternodeMap::new());
        let row = bare([7u8; 32], Some("my node"), 1, snapshot_full());
        mutate_registry_and_persist(&reg, p.as_ref(), Network::Testnet, |rows| {
            rows.insert(row.pro_tx_hash, row.clone());
            Ok(())
        })
        .unwrap();
        assert!(p.locked.load(Ordering::SeqCst));
        assert_eq!(*lock_unpoisoned(&p.writes), vec![vec![row.clone()]]);
        let init = TrackedMasternodeMap::from([(row.pro_tx_hash, row.clone())]);
        let (reg, p) = reg_persister(init.clone());
        p.reject.store(true, Ordering::SeqCst);
        let err = mutate_registry_and_persist(&reg, p.as_ref(), Network::Testnet, |rows| {
            rows.get_mut(&row.pro_tx_hash).unwrap().label = Some("changed".into());
            rows.insert([8; 32], bare([8; 32], None, 2, Default::default()));
            Ok(())
        })
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("failed to persist tracked masternodes"));
        assert_eq!(*reg.read_rows(), init);
        let mut live = evonode(7);
        live.platform_http_port = Some(1443);
        let rec = row.record(Some(Some(&live)));
        assert_eq!(
            (rec.status, rec.platform_http_port),
            (St::Active, Some(1443))
        );
        assert_eq!(rec.source, MasternodeSource::Tracked);
        assert_eq!(rec.payout_script, Some(p2pkh_script(&[6; 20])));
        assert_eq!(row.record(Some(None)).status, St::Retired);
        assert_eq!(row.record(None).status, St::Unknown);
        live.is_valid = false;
        assert_eq!(row.record(Some(Some(&live))).status, St::Inactive);
        let empty = bare([1; 32], None, 0, Default::default());
        assert_eq!(empty.key_reference(), MasternodeKeyReference::default());
        assert_eq!(empty.record(None).status, St::Unknown);
        let cap = |r| capabilities_for_roles([r]);
        assert_eq!(
            capabilities_for_roles([]),
            MasternodeCapabilities::default()
        );
        assert!(cap(Role::Owner).can_withdraw && cap(Role::OwnerPayout).can_withdraw);
        assert!(!cap(Role::Voting).can_withdraw && cap(Role::Voting).can_vote);
        assert!(cap(Role::Operator).can_update_service);
        assert!(cap(Role::PlatformNode).identifies_platform_node);
        let mut r0 = row.record(None);
        r0.is_evonode = false;
        let mut recs = vec![r0, row.record(None), row.record(None)];
        number_records(&mut recs);
        assert_eq!(
            (recs[0].type_index, recs[1].type_index, recs[2].type_index),
            (1, 1, 2)
        );
        let d = registration_from_transaction(&decode_tx_hex(LEGACY_PROREG_HEX), 4242).unwrap();
        assert_eq!(d.height, 4242);
        assert_eq!(
            (d.service_address.as_deref(), d.is_evonode),
            (Some("1.2.5.6:19999"), false)
        );
        let plain = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        assert_eq!(registration_from_transaction(&plain, 1), None);
        let one = decode(PRO_REG_TX_ONE_PAYOUT);
        let h_ok = fetched_registration(&one.txid().to_byte_array(), &one, 15_146);
        assert!(h_ok.unwrap().is_some());
        let h_bad = fetched_registration(&[0x99; 32], &one, 15_146);
        assert!(matches!(
            h_bad,
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
        let p_one = registration_from_transaction(&one, 15_146)
            .unwrap()
            .payout_script;
        let p_p2sh = registration_from_transaction(&decode(PRO_REG_TX_P2SH_PAYOUT), 15_166)
            .unwrap()
            .payout_script;
        assert_eq!(devnet_address(&p_one), "yQohnoFhM5avKnzVzAX79xT8uCKviaPxj4");
        assert_eq!(
            devnet_address(&p_p2sh),
            "8yyRcXHGCXypDWTCNZMHUYZJJEC87GqLfK"
        );
        let two = registration_from_transaction(&decode(PRO_REG_TX_TWO_PAYOUTS), 15_153);
        let sr = bare(
            [0x31; 32],
            None,
            0,
            Snap {
                registration: two,
                ..Default::default()
            },
        );
        assert_eq!(sr.record(None).payout_script, None);
        assert_eq!(sr.key_reference().payout_key_hash, None);
        let evo = registration_from_transaction(&evonode_registration(), 15_146).unwrap();
        assert!(evo.is_evonode && evo.platform_http_port == Some(1443));
        assert_eq!(evo.service_address.as_deref(), Some("68.67.122.237:20001"));
    }

    #[tokio::test]
    async fn should_serialize_interleaved_refreshes_and_resolve_operator_identities() {
        let hash = [7u8; 32];
        let row = bare(hash, Some("my node"), 1, Default::default());
        let (reg, p) = reg_persister(TrackedMasternodeMap::from([(hash, row)]));
        let (l_tx, l_rx) = tokio::sync::oneshot::channel();
        let (r1_tx, r1_rx) = tokio::sync::oneshot::channel();
        let (r2_tx, r2_rx) = tokio::sync::oneshot::channel();
        let (reg1, p1, reg2, p2) = (
            Arc::clone(&reg),
            Arc::clone(&p),
            Arc::clone(&reg),
            Arc::clone(&p),
        );
        let learner = tokio::spawn(async move {
            let go = |mut s: Snap| async move {
                let _ = l_tx.send(());
                let _ = r1_rx.await;
                s.registration = snapshot_full().registration;
                (s, RefreshOutcome::default())
            };
            refresh_row_and_persist(&reg1, p1.as_ref(), Network::Testnet, &hash, go).await
        });
        l_rx.await.unwrap();
        let blind = tokio::spawn(async move {
            let go = |s| async move {
                let _ = r2_rx.await;
                (s, RefreshOutcome::default())
            };
            refresh_row_and_persist(&reg2, p2.as_ref(), Network::Testnet, &hash, go).await
        });
        tokio::task::yield_now().await;
        let _ = r1_tx.send(());
        learner.await.unwrap().unwrap();
        let _ = r2_tx.send(());
        blind.await.unwrap().unwrap();
        let live = reg.read_rows().get(&hash).unwrap().clone();
        assert_eq!(live.snapshot.registration, snapshot_full().registration);
        let last = lock_unpoisoned(&p.writes).last().cloned().unwrap();
        assert_eq!(last, vec![live]);
        let (lst, leg) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let mk = |id: Identifier| identity_with_keys(id.to_buffer(), vec![]);
        let run = |mode: u8| async move {
            let mut req = Vec::new();
            let res = first_operator_identity([lst, leg], |id| {
                req.push(id);
                let out = match mode {
                    0 => Ok((id == leg).then(|| mk(id))),
                    1 => Ok(Some(mk(id))),
                    _ if id == lst => Err("err".to_string()),
                    _ => Ok(Some(mk(id))),
                };
                std::future::ready(out)
            })
            .await
            .map(|o| o.map(|i| i.id()));
            (res, req)
        };
        assert_eq!(run(0).await, (Ok(Some(leg)), vec![lst, leg]));
        assert_eq!(run(1).await, (Ok(Some(lst)), vec![lst]));
        assert_eq!(run(2).await, (Err("err".into()), vec![lst]));
    }
}
