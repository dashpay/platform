//! Tracked masternodes: nodes the user follows that belong to NO wallet.

use crate::WalletResult;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dashcore::transaction::special_transaction::provider_registration::ProviderMasternodeType;
use dashcore::transaction::TransactionPayload;
use dashcore::{Address as DashAddress, Network, OutPoint, Transaction};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyType, Purpose};
use dpp::prelude::Identifier;
use key_wallet_manager::WalletManager;
use serde_json::{json, Value};

use super::list::MasternodeListSummary;
use super::locator::{
    operator_identity_ids, p2pkh_script_hash, MasternodeKeyReference, MasternodeKeyRole,
};
use super::record::{
    outpoint_parts, owner_payout_script, platform_http_port, ListMembership, MasternodeRecord,
    MasternodeSource, MasternodeStatus,
};
use super::update_service::{display_hex, require_requested_transaction};
use crate::changeset::{CommitQueue, PersistenceCapabilities, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::manager::PlatformWalletManager;
use crate::wallet::masternode_withdrawal::{
    drive_payout_script, execute_masternode_withdrawal, MasternodeWithdrawalKey, PayoutRule,
    RawSecretCoreSigner,
};
use crate::wallet::outpoint_locks::{
    named_collateral, persist_outpoint_locks, track_masternode_collaterals,
    untrack_masternode_collateral_blocking,
};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::write_evidence::Written;

/// What the ProRegTx said at registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationDetails {
    /// Confirmation height of the ProRegTx (0 = still unknown).
    pub height: u32,
    /// Collateral outpoint (txid wire bytes, vout) as the ProRegTx states it: an all-zero txid
    /// means an output of the ProRegTx itself. [`TrackedMasternode::record`] resolves it.
    pub collateral: ([u8; 32], u32),
    pub owner_key_hash: [u8; 20],
    pub voting_key_hash: [u8; 20],
    pub operator_public_key: [u8; 48],
    /// Raw payout script as registered; empty when the registration names
    /// no single payout script (see `owner_payout_script`).
    pub payout_script: Vec<u8>,
    /// `"ip:port"` as registered; `None` for a version-3 registration that
    /// advertises no IPv4/IPv6 address.
    pub service_address: Option<String>,
    pub is_evonode: bool,
    pub platform_node_id: Option<[u8; 20]>,
    pub platform_http_port: Option<u16>,
}

/// Keys and payout information learned from the node's Platform identities, which the
/// masternode list does not carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlatformKeySnapshot {
    /// OWNER key of the owner identity.
    pub owner_key_hash: Option<[u8; 20]>,
    /// Core output script resolved from the owner identity at the last refresh.
    pub payout_script: Option<Vec<u8>>,
    /// Active P2PKH payout key of the owner identity. A script hash cannot sign.
    pub payout_key_hash: Option<[u8; 20]>,
    /// Active P2PKH payout key of the operator identity.
    pub operator_payout_key_hash: Option<[u8; 20]>,
    /// Owner identity balance in credits at the last refresh (the claimable amount). Display hint
    /// only — hosts re-read live before a withdrawal.
    pub owner_identity_balance: Option<u64>,
}

impl PlatformKeySnapshot {
    /// A successful owner fetch records the balance even when there is no payout key.
    fn owner_fetched(&self) -> bool {
        self.owner_identity_balance.is_some()
    }

    fn update_owner(&mut self, identity: &Identity, rule: PayoutRule) {
        self.owner_key_hash = enabled_key_hash(identity, Purpose::OWNER);
        // An explicit output can be signed by a re-enabled key outside Drive's default
        // payout window, so this need not be the key `drive_payout_script` reads.
        self.payout_key_hash = enabled_key_hash(identity, Purpose::TRANSFER);
        self.payout_script = drive_payout_script(identity, rule)
            .into_script()
            .map(|script| script.to_bytes());
        self.owner_identity_balance = Some(identity.balance());
    }

    fn update_operator(&mut self, identity: &Identity) {
        self.operator_payout_key_hash = enabled_key_hash(identity, Purpose::TRANSFER);
    }
}

/// The hash of `identity`'s enabled `ECDSA_HASH160` key for `purpose`, the newest by key id
/// (the key map's order) if several are. Drive disables a masternode identity's replaced keys
/// instead of removing them, so a disabled key is stale.
fn enabled_key_hash(identity: &Identity, purpose: Purpose) -> Option<[u8; 20]> {
    identity
        .public_keys()
        .values()
        .rev()
        .find(|key| {
            key.purpose() == purpose
                && !key.is_disabled()
                && key.key_type() == KeyType::ECDSA_HASH160
        })
        .and_then(|key| key.data().as_slice().try_into().ok())
}

/// Everything learned about a tracked masternode so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackedMasternodeSnapshot {
    /// The node's DML entry as of the last refresh.
    pub list: Option<MasternodeListSummary>,
    /// The node has been seen on the list at least once — distinguishes
    /// "retired" (was listed, now gone) from "never confirmed".
    pub ever_listed: bool,
    pub registration: Option<RegistrationDetails>,
    pub platform: Option<PlatformKeySnapshot>,
    /// Unix seconds of the last fully successful [`TrackedMasternodes::refresh`]: every step
    /// succeeded and the pass read a masternode list that follows the chain.
    pub refreshed_at: Option<u64>,
}

/// One tracked masternode — the persisted registry row. No secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedMasternode {
    /// proTxHash, wire order (like every other `[u8; 32]` proTxHash in
    /// this crate).
    pub pro_tx_hash: [u8; 32],
    pub label: Option<String>,
    /// Unix seconds when the user tracked it.
    pub added_at: u64,
    pub snapshot: TrackedMasternodeSnapshot,
}

impl TrackedMasternode {
    /// The key references this node's snapshot can verify a key against.
    /// Current values win over registration-time values.
    pub fn key_reference(&self) -> MasternodeKeyReference {
        let list = self.snapshot.list.as_ref();
        let reg = self.snapshot.registration.as_ref();
        let platform = self.snapshot.platform.as_ref();
        MasternodeKeyReference {
            owner_key_hash: self.current_owner_key_hash(),
            voting_key_id: list
                .map(|l| l.voting_key_id)
                .or(reg.map(|r| r.voting_key_hash)),
            operator_public_key: list
                .map(|l| l.operator_public_key)
                .or(reg.map(|r| r.operator_public_key)),
            platform_node_id: list
                .and_then(|l| l.platform_node_id)
                .or(reg.and_then(|r| r.platform_node_id)),
            payout_key_hash: match platform {
                Some(p) if p.owner_fetched() => p.payout_key_hash,
                _ => reg.and_then(|r| p2pkh_script_hash(&r.payout_script)),
            },
            operator_payout_key_hash: platform.and_then(|p| p.operator_payout_key_hash),
        }
    }

    /// The owner key: the owner identity's once it has been read, else the registered one.
    fn current_owner_key_hash(&self) -> Option<[u8; 20]> {
        match self.snapshot.platform.as_ref() {
            Some(p) if p.owner_fetched() => p.owner_key_hash,
            _ => self
                .snapshot
                .registration
                .as_ref()
                .map(|r| r.owner_key_hash),
        }
    }

    /// Build the display record.
    pub fn record(&self, list_now: Option<Option<&MasternodeListSummary>>) -> MasternodeRecord {
        let live = list_now.flatten();
        let cached = self.snapshot.list.as_ref();
        let list = live.or(cached);
        let reg = self.snapshot.registration.as_ref();
        let platform = self.snapshot.platform.as_ref();

        let membership = match list_now {
            None => ListMembership::ListUnavailable,
            Some(None) => ListMembership::Absent,
            Some(Some(entry)) => {
                if entry.is_valid {
                    ListMembership::ValidEntry
                } else {
                    ListMembership::InvalidEntry
                }
            }
        };

        // Older snapshots stored an untyped hash that could belong to a P2SH script.
        // Only a refresh can establish the current payout when the script is missing.
        let payout_script = match platform {
            Some(p) if p.owner_fetched() => p.payout_script.clone(),
            _ => reg
                .filter(|r| !r.payout_script.is_empty())
                .map(|r| r.payout_script.clone()),
        };

        MasternodeRecord {
            pro_tx_hash: self.pro_tx_hash,
            has_registration: reg.is_some(),
            registration_height: reg.map(|r| r.height).unwrap_or(0),
            service_address: list
                .and_then(|l| l.service_address.map(|a| a.to_string()))
                .or_else(|| reg.and_then(|r| r.service_address.clone())),
            platform_http_port: list
                .and_then(|l| l.platform_http_port)
                .or(reg.and_then(|r| r.platform_http_port)),
            is_evonode: list
                .map(|l| l.is_evonode)
                .unwrap_or_else(|| reg.map(|r| r.is_evonode).unwrap_or(false)),
            owner_key_hash: self.current_owner_key_hash(),
            voting_key_hash: list
                .map(|l| l.voting_key_id)
                .or(reg.map(|r| r.voting_key_hash)),
            operator_public_key: list
                .map(|l| l.operator_public_key)
                .or(reg.map(|r| r.operator_public_key)),
            platform_node_id: list
                .and_then(|l| l.platform_node_id)
                .or(reg.and_then(|r| r.platform_node_id)),
            payout_script,
            collateral: reg
                .map(|r| outpoint_parts(named_collateral(&self.pro_tx_hash, r.collateral))),
            revoked: false,
            revocation_reason: 0,
            tx_count: 0,
            type_index: 0, // assigned by the lister
            status: MasternodeStatus::from_membership(membership),
            source: MasternodeSource::Tracked,
            order_index: 0, // assigned by the lister
            operator_key_index: None,
            platform_key_index: None,
            platform_ownership_checked: false,
            label: self.label.clone(),
            service_height: 0,
            voting_height: 0,
            operator_height: 0,
            platform_node_height: 0,
            payout_height: 0,
        }
    }
}

/// What a host can do with a masternode given the key roles it holds for it. Pure policy shared by
/// both mobile hosts, so the gating never diverges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MasternodeCapabilities {
    /// Withdraw the owner identity's claimable balance (owner key — the identity's OWNER key — or
    /// the payout-address TRANSFER key; a withdrawal transition accepts either purpose).
    pub can_withdraw: bool,
    /// Cast governance / contested-resource votes.
    pub can_vote: bool,
    /// Sign ProUpServTx (operator BLS key).
    pub can_update_service: bool,
    /// Prove which Tenderdash node this is (no wallet action uses it).
    pub identifies_platform_node: bool,
}

/// Capabilities for the roles a host holds keys for.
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

const SNAPSHOT_JSON_VERSION: u64 = 1;

fn hex_opt<const N: usize>(bytes: Option<[u8; N]>) -> Value {
    bytes
        .map(hex::encode)
        .map(Value::String)
        .unwrap_or(Value::Null)
}

fn parse_hex<const N: usize>(value: &Value) -> Option<[u8; N]> {
    let bytes = hex::decode(value.as_str()?).ok()?;
    bytes.as_slice().try_into().ok()
}

fn list_to_json(list: &MasternodeListSummary) -> Value {
    json!({
        "proTxHash": hex::encode(list.pro_tx_hash),
        "serviceAddress": list.service_address.map(|a| a.to_string()),
        "serviceAddresses": list
            .service_addresses
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>(),
        "platformHttpPort": list.platform_http_port,
        "operatorPubKey": hex::encode(list.operator_public_key),
        "votingKeyId": hex::encode(list.voting_key_id),
        "platformNodeId": hex_opt(list.platform_node_id),
        "isValid": list.is_valid,
        "isEvonode": list.is_evonode,
        "hasExtendedNetInfo": list.has_extended_net_info,
        "operatorKeyIsLegacy": list.operator_key_is_legacy,
    })
}

fn list_from_json(value: &Value) -> Option<MasternodeListSummary> {
    let service_address: Option<std::net::SocketAddr> = value["serviceAddress"]
        .as_str()
        .and_then(|s| s.parse().ok());
    Some(MasternodeListSummary {
        pro_tx_hash: parse_hex(&value["proTxHash"])?,
        service_address,
        service_addresses: value["serviceAddresses"]
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|e| e.as_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_else(|| service_address.into_iter().collect()),
        platform_http_port: value["platformHttpPort"].as_u64().map(|p| p as u16),
        operator_public_key: parse_hex(&value["operatorPubKey"])?,
        voting_key_id: parse_hex(&value["votingKeyId"])?,
        platform_node_id: parse_hex(&value["platformNodeId"]),
        is_valid: value["isValid"].as_bool()?,
        is_evonode: value["isEvonode"].as_bool()?,
        has_extended_net_info: value["hasExtendedNetInfo"].as_bool().unwrap_or(false),
        operator_key_is_legacy: value["operatorKeyIsLegacy"].as_bool().unwrap_or(false),
    })
}

fn registration_to_json(reg: &RegistrationDetails) -> Value {
    json!({
        "height": reg.height,
        "collateralTxid": hex::encode(reg.collateral.0),
        "collateralVout": reg.collateral.1,
        "ownerKeyHash": hex::encode(reg.owner_key_hash),
        "votingKeyHash": hex::encode(reg.voting_key_hash),
        "operatorPubKey": hex::encode(reg.operator_public_key),
        "payoutScript": hex::encode(&reg.payout_script),
        "serviceAddress": reg.service_address,
        "isEvonode": reg.is_evonode,
        "platformNodeId": hex_opt(reg.platform_node_id),
        "platformHttpPort": reg.platform_http_port,
    })
}

fn registration_from_json(value: &Value) -> Option<RegistrationDetails> {
    Some(RegistrationDetails {
        height: value["height"].as_u64()? as u32,
        collateral: (
            parse_hex(&value["collateralTxid"])?,
            value["collateralVout"].as_u64()? as u32,
        ),
        owner_key_hash: parse_hex(&value["ownerKeyHash"])?,
        voting_key_hash: parse_hex(&value["votingKeyHash"])?,
        operator_public_key: parse_hex(&value["operatorPubKey"])?,
        payout_script: hex::decode(value["payoutScript"].as_str()?).ok()?,
        service_address: value["serviceAddress"].as_str().map(str::to_string),
        is_evonode: value["isEvonode"].as_bool()?,
        platform_node_id: parse_hex(&value["platformNodeId"]),
        platform_http_port: value["platformHttpPort"].as_u64().map(|p| p as u16),
    })
}

fn platform_to_json(platform: &PlatformKeySnapshot) -> Value {
    json!({
        "ownerKeyHash": hex_opt(platform.owner_key_hash),
        "payoutScript": platform.payout_script.as_ref().map(hex::encode),
        "payoutKeyHash": hex_opt(platform.payout_key_hash),
        "operatorPayoutKeyHash": hex_opt(platform.operator_payout_key_hash),
        "ownerIdentityBalance": platform.owner_identity_balance,
    })
}

fn platform_from_json(value: &Value) -> Option<PlatformKeySnapshot> {
    if !value.is_object() {
        return None;
    }
    Some(PlatformKeySnapshot {
        owner_key_hash: parse_hex(&value["ownerKeyHash"]),
        payout_script: value["payoutScript"]
            .as_str()
            .and_then(|script| hex::decode(script).ok()),
        payout_key_hash: parse_hex(&value["payoutKeyHash"]),
        operator_payout_key_hash: parse_hex(&value["operatorPayoutKeyHash"]),
        owner_identity_balance: value["ownerIdentityBalance"].as_u64(),
    })
}

/// Serialize a snapshot for the persistence row.
pub fn snapshot_to_json(snapshot: &TrackedMasternodeSnapshot) -> String {
    json!({
        "v": SNAPSHOT_JSON_VERSION,
        "everListed": snapshot.ever_listed,
        "refreshedAt": snapshot.refreshed_at,
        "list": snapshot.list.as_ref().map(list_to_json),
        "registration": snapshot.registration.as_ref().map(registration_to_json),
        "platform": snapshot.platform.as_ref().map(platform_to_json),
    })
    .to_string()
}

/// Read a persisted snapshot.
pub fn snapshot_from_json(text: &str) -> TrackedMasternodeSnapshot {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return TrackedMasternodeSnapshot::default();
    };
    TrackedMasternodeSnapshot {
        list: list_from_json(&value["list"]),
        ever_listed: value["everListed"].as_bool().unwrap_or(false),
        registration: registration_from_json(&value["registration"]),
        platform: platform_from_json(&value["platform"]),
        refreshed_at: value["refreshedAt"].as_u64(),
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn not_tracked(pro_tx_hash: &[u8; 32]) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(format!(
        "masternode {} is not tracked",
        display_hex(pro_tx_hash)
    ))
}

fn number_records(records: &mut [MasternodeRecord]) {
    let (mut evonode_n, mut masternode_n) = (0u32, 0u32);
    for (idx, record) in records.iter_mut().enumerate() {
        record.order_index = idx as u32;
        if record.is_evonode {
            evonode_n += 1;
            record.type_index = evonode_n;
        } else {
            masternode_n += 1;
            record.type_index = masternode_n;
        }
    }
}

/// The manager's tracked-masternode registry: the rows plus the per-node refresh gates. Both live
/// behind one `Arc`, so every [`TrackedMasternodes`] handle a manager hands out shares the rows AND
/// the gates that order the refreshes writing to them.
#[derive(Default)]
pub(crate) struct TrackedMasternodeRegistry {
    rows: std::sync::RwLock<TrackedMasternodeMap>,
    /// Whether `rows` was built from the stored set. A change stores all of `rows` in place of that
    /// set, so it must not be stored before. Set only under the write lock of `rows`.
    read_from_store: AtomicBool,
    gates: std::sync::Mutex<BTreeMap<[u8; 32], std::sync::Arc<tokio::sync::Mutex<()>>>>,
}

impl TrackedMasternodeRegistry {
    /// Read the stored set into the rows, unless an earlier read succeeded: from then on every
    /// change is stored as it is made, and the store has nothing newer. A failed read is tried
    /// again by the next call. Returns whether this call read it.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::PersisterLoad`] when the persister cannot read the set.
    fn ensure_read(
        &self,
        persister: &dyn PlatformWalletPersistence,
        network: Network,
    ) -> WalletResult<bool> {
        if self.read_from_store.load(Ordering::Acquire) {
            return Ok(false);
        }
        // Held across the read, so no other call can change or read the set meanwhile.
        let mut rows = self
            .rows
            .write()
            .expect("tracked masternode registry lock poisoned");
        if self.read_from_store.load(Ordering::Acquire) {
            return Ok(false);
        }
        let stored = persister
            .load_tracked_masternodes(network)
            .map_err(PlatformWalletError::from_load_failure)?;
        rows.extend(stored.into_iter().map(|row| (row.pro_tx_hash, row)));
        self.read_from_store.store(true, Ordering::Release);
        Ok(true)
    }

    /// Take `pro_tx_hash`'s refresh gate. The `std` lock over the gate map is released before the
    /// `await`, so waiting for a gate never blocks the runtime thread.
    async fn refresh_gate(&self, pro_tx_hash: &[u8; 32]) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut gates = self
                .gates
                .lock()
                .expect("tracked masternode gate map lock poisoned");
            gates.retain(|_, gate| std::sync::Arc::strong_count(gate) > 1);
            std::sync::Arc::clone(gates.entry(*pro_tx_hash).or_default())
        };
        gate.lock_owned().await
    }
}

/// Shared handle to the tracked-masternode registry and everything its operations need (SPV for the
/// list, the SDK for Platform / DAPI, the persister for durability).
#[derive(Clone)]
pub struct TrackedMasternodes {
    registry: std::sync::Arc<TrackedMasternodeRegistry>,
    spv: std::sync::Arc<crate::spv::SpvRuntime>,
    sdk: std::sync::Arc<dash_sdk::Sdk>,
    commits: std::sync::Arc<CommitQueue>,
    network: Network,
    wallet_manager: std::sync::Arc<tokio::sync::RwLock<WalletManager<PlatformWalletInfo>>>,
}

/// Apply `mutation` to the tracked rows and store them all in place of the stored set. Refused for
/// rows that were not built from that set: a stored row is never dropped because it was not loaded.
/// Callers go through [`TrackedMasternodes::ensure_read`] first.
fn mutate_registry_and_persist<T>(
    registry: &TrackedMasternodeRegistry,
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    mutation: impl FnOnce(&mut TrackedMasternodeMap) -> WalletResult<T>,
) -> WalletResult<T> {
    if !registry.read_from_store.load(Ordering::Acquire) {
        return Err(PlatformWalletError::Persistence(
            "the stored tracked masternodes were not read".to_string(),
        ));
    }
    let mut guard = registry
        .rows
        .write()
        .expect("tracked masternode registry lock poisoned");
    let before = guard.clone();
    let result = match mutation(&mut guard) {
        Ok(result) => result,
        Err(error) => {
            *guard = before;
            return Err(error);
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

/// What a refresh pass's network half learned besides the snapshot: the masternode list it read
/// (the returned record renders the node's LIVE status from it) and the first error it hit, if any.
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
) -> WalletResult<(TrackedMasternode, RefreshOutcome)>
where
    F: FnOnce(TrackedMasternodeSnapshot) -> Fut,
    Fut: std::future::Future<Output = (TrackedMasternodeSnapshot, RefreshOutcome)>,
{
    let _gate = registry.refresh_gate(pro_tx_hash).await;

    let mut tracked = registry
        .rows
        .read()
        .expect("tracked masternode registry lock poisoned")
        .get(pro_tx_hash)
        .cloned()
        .ok_or_else(|| not_tracked(pro_tx_hash))?;

    let (snapshot, outcome) = learn(tracked.snapshot).await;
    tracked.snapshot = snapshot;

    let label = mutate_registry_and_persist(registry, persister, network, |guard| {
        match guard.get_mut(pro_tx_hash) {
            Some(live) => {
                live.snapshot = tracked.snapshot.clone();
                Ok(live.label.clone())
            }
            None => Err(not_tracked(pro_tx_hash)),
        }
    })?;
    tracked.label = label;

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

fn warn_unread(read: WalletResult<()>) {
    if let Err(error) = read {
        tracing::warn!(%error, "failed to load tracked masternodes; the next use reads them again");
    }
}

impl std::fmt::Debug for TrackedMasternodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackedMasternodes")
            .field("network", &self.network)
            .finish_non_exhaustive()
    }
}

impl TrackedMasternodes {
    /// Whether the configured persister keeps tracked masternodes across
    /// restarts.
    pub fn durable(&self) -> bool {
        self.commits
            .backend()
            .persistence_capabilities()
            .contains(PersistenceCapabilities::TRACKED_MASTERNODES)
    }

    /// Blocking.
    fn mutate_and_persist<T>(
        &self,
        mutation: impl FnOnce(&mut TrackedMasternodeMap) -> WalletResult<T>,
    ) -> WalletResult<T> {
        self.ensure_read_blocking()?;
        mutate_registry_and_persist(
            self.registry.as_ref(),
            self.commits.backend(),
            self.network,
            mutation,
        )
    }

    /// Read the stored set, unless an earlier call did, and have every wallet of the manager watch
    /// its collaterals.
    async fn ensure_read(&self) -> WalletResult<()> {
        if self.registry.read_from_store.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut wallets = self.wallet_manager.write().await;
        let locked = self.read_and_watch(&mut wallets)?;
        persist_outpoint_locks(&self.commits, &wallets.downgrade(), locked);
        Ok(())
    }

    /// [`Self::ensure_read`] for a caller outside the async runtime.
    fn ensure_read_blocking(&self) -> WalletResult<()> {
        if self.registry.read_from_store.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut wallets = self.wallet_manager.blocking_write();
        let locked = self.read_and_watch(&mut wallets)?;
        persist_outpoint_locks(&self.commits, &wallets.downgrade(), locked);
        Ok(())
    }

    /// The read and the wallets' watch are one step under the wallets' lock, with nothing awaited
    /// in between: a dropped call leaves neither or both, an untrack removes its watch before or
    /// after it, and a wallet is added before it (and told here) or after it (and looks the set up
    /// as it is added).
    fn read_and_watch(
        &self,
        wallets: &mut WalletManager<PlatformWalletInfo>,
    ) -> WalletResult<BTreeMap<WalletId, Vec<OutPoint>>> {
        if !self
            .registry
            .ensure_read(self.commits.backend(), self.network)?
        {
            return Ok(BTreeMap::new());
        }
        Ok(track_masternode_collaterals(
            wallets,
            &self.known_collaterals(),
        ))
    }

    /// Read the stored set. A failure does not fail the wallets' load, which would keep a person
    /// from all funds over this list: the wallets run without its collaterals until the next call
    /// that needs the set, which reads it again and is refused if it still cannot.
    pub(crate) async fn load_from_persistence(&self) {
        warn_unread(self.ensure_read().await);
    }

    /// [`Self::load_from_persistence`] for a caller outside the async runtime, before a lookup that
    /// goes on without the set when it cannot be read.
    pub(crate) fn load_from_persistence_blocking(&self) {
        warn_unread(self.ensure_read_blocking());
    }

    /// The collaterals of the tracked masternodes, as far as the set was read. A wallet being added
    /// asks under the wallets' lock, see [`Self::read_and_watch`].
    pub(crate) fn known_collaterals(&self) -> BTreeSet<OutPoint> {
        self.registry
            .rows
            .read()
            .expect("tracked masternode registry lock poisoned")
            .values()
            .filter_map(|tracked| {
                let registration = tracked.snapshot.registration.as_ref()?;
                Some(named_collateral(
                    &tracked.pro_tx_hash,
                    registration.collateral,
                ))
            })
            .collect()
    }

    /// The wire proTxHashes currently tracked (for locate's
    /// `already_tracked` mark).
    pub fn hashes(&self) -> std::collections::BTreeSet<[u8; 32]> {
        self.registry
            .rows
            .read()
            .expect("tracked masternode registry lock poisoned")
            .keys()
            .copied()
            .collect()
    }

    /// The tracked row itself (snapshot included), when present.
    pub fn get(&self, pro_tx_hash: &[u8; 32]) -> Option<TrackedMasternode> {
        self.registry
            .rows
            .read()
            .expect("tracked masternode registry lock poisoned")
            .get(pro_tx_hash)
            .cloned()
    }

    /// Track `pro_tx_hash` (wire order). Without a current list, the initial status is
    /// Unknown and the snapshot has no list entry.
    pub fn track_blocking(
        &self,
        pro_tx_hash: [u8; 32],
        label: Option<String>,
    ) -> WalletResult<MasternodeRecord> {
        let list_now = self.spv.current_masternode_list_summaries_blocking().ok();
        let entry = list_now
            .as_ref()
            .map(|summaries| summaries.iter().find(|s| s.pro_tx_hash == pro_tx_hash));

        let tracked = self.mutate_and_persist(|guard| {
            if guard.contains_key(&pro_tx_hash) {
                return Err(PlatformWalletError::InvalidParameter(
                    "this masternode is already tracked".to_string(),
                ));
            }
            let entry = entry.flatten();
            let tracked = TrackedMasternode {
                pro_tx_hash,
                label: label.filter(|l| !l.trim().is_empty()),
                added_at: now_unix(),
                snapshot: TrackedMasternodeSnapshot {
                    list: entry.cloned(),
                    ever_listed: entry.is_some(),
                    ..Default::default()
                },
            };
            guard.insert(pro_tx_hash, tracked.clone());
            Ok(tracked)
        })?;

        Ok(tracked.record(entry))
    }

    /// Stop tracking. Returns `Ok(true)` when a row was removed. The host owns any attached keys
    /// (secure storage) and deletes them itself. The wallets stop watching the masternode's
    /// collateral; a lock already made stays. Blocking.
    pub fn untrack_blocking(&self, pro_tx_hash: &[u8; 32]) -> WalletResult<bool> {
        let removed = self.mutate_and_persist(|guard| Ok(guard.remove(pro_tx_hash)))?;
        let collateral = removed
            .as_ref()
            .and_then(|tracked| tracked.snapshot.registration.as_ref())
            .map(|registration| named_collateral(pro_tx_hash, registration.collateral));
        if let Some(collateral) = collateral {
            if !self.known_collaterals().contains(&collateral) {
                untrack_masternode_collateral_blocking(self.wallet_manager.as_ref(), &collateral);
            }
        }
        Ok(removed.is_some())
    }

    /// Rename a tracked masternode (`None` / blank clears the label).
    /// Blocking.
    pub fn set_label_blocking(
        &self,
        pro_tx_hash: &[u8; 32],
        label: Option<String>,
    ) -> WalletResult<()> {
        self.mutate_and_persist(|guard| {
            let tracked = guard
                .get_mut(pro_tx_hash)
                .ok_or_else(|| not_tracked(pro_tx_hash))?;
            tracked.label = label.filter(|l| !l.trim().is_empty());
            Ok(())
        })
    }

    /// Every tracked masternode as a display record, with the CURRENT list entry overlaid (status
    /// Active / Inactive / Retired, or Unknown without a current list). Fails when the
    /// stored set cannot be read, which is not an empty one.
    pub fn list_blocking(&self) -> WalletResult<Vec<MasternodeRecord>> {
        self.ensure_read_blocking()?;
        let list_now = self.spv.current_masternode_list_summaries_blocking().ok();
        Ok(self.records_with(list_now))
    }

    fn records_with(&self, list_now: Option<Vec<MasternodeListSummary>>) -> Vec<MasternodeRecord> {
        let mut rows: Vec<TrackedMasternode> = {
            let guard = self
                .registry
                .rows
                .read()
                .expect("tracked masternode registry lock poisoned");
            guard.values().cloned().collect()
        };
        rows.sort_by_key(|t| (t.added_at, t.pro_tx_hash));
        let mut records: Vec<MasternodeRecord> = rows
            .iter()
            .map(|tracked| {
                let entry = list_now
                    .as_ref()
                    .map(|s| s.iter().find(|e| e.pro_tx_hash == tracked.pro_tx_hash));
                tracked.record(entry)
            })
            .collect();
        number_records(&mut records);
        records
    }

    /// Refresh everything the wallet layer can learn about a tracked masternode: its DML entry
    /// (local, only while the list follows the chain; otherwise the cached entry stays and the
    /// status is Unknown), its owner / operator identities on Platform (owner + payout key hashes,
    /// claimable balance), and — once — its ProRegTx via DAPI Core (registration height,
    /// collateral, original keys). Partial results are kept and persisted before an error is
    /// returned, so a flaky step never discards what an earlier step learned; `refreshed_at`
    /// advances only on a fully successful pass that read a current list.
    pub async fn refresh(&self, pro_tx_hash: &[u8; 32]) -> WalletResult<MasternodeRecord> {
        self.ensure_read().await?;
        let (tracked, outcome) = refresh_row_and_persist(
            self.registry.as_ref(),
            self.commits.backend(),
            self.network,
            pro_tx_hash,
            |snapshot| self.learn(pro_tx_hash, snapshot),
        )
        .await?;

        if tracked.snapshot.registration.is_some() {
            // Asked under the wallets' lock: the masternode may have been untracked meanwhile.
            let mut wallets = self.wallet_manager.write().await;
            let locked = track_masternode_collaterals(&mut wallets, &self.known_collaterals());
            persist_outpoint_locks(&self.commits, &wallets.downgrade(), locked);
        }

        let entry = outcome
            .list_now
            .as_ref()
            .map(|s| s.iter().find(|e| e.pro_tx_hash == *pro_tx_hash));
        match outcome.first_error {
            Some(e) => Err(e),
            None => Ok(tracked.record(entry)),
        }
    }

    async fn learn(
        &self,
        pro_tx_hash: &[u8; 32],
        mut snapshot: TrackedMasternodeSnapshot,
    ) -> (TrackedMasternodeSnapshot, RefreshOutcome) {
        // A list that does not follow the chain is no current entry: the cached one stays.
        let list_now = self
            .spv
            .current_masternode_list()
            .await
            .ok()
            .map(|list| list.summaries);
        if let Some(Some(entry)) = list_now
            .as_ref()
            .map(|s| s.iter().find(|e| e.pro_tx_hash == *pro_tx_hash))
        {
            snapshot.list = Some(entry.clone());
            snapshot.ever_listed = true;
        }

        let mut display = *pro_tx_hash;
        display.reverse();
        let mut first_error: Option<PlatformWalletError> = None;

        match fetch_large_identity(self.sdk.as_ref(), Identifier::from(display), None).await {
            Ok((Some(identity), metadata)) => {
                let rule = PayoutRule::fetch(self.sdk.as_ref(), metadata.protocol_version).await;
                snapshot
                    .platform
                    .get_or_insert_default()
                    .update_owner(&identity, rule);
            }
            Ok((None, _)) => {}
            Err(e) => {
                first_error.get_or_insert(PlatformWalletError::InvalidIdentityData(format!(
                    "failed to fetch the masternode's owner identity: {e}"
                )));
            }
        }

        let operator_key = snapshot
            .list
            .as_ref()
            .map(|l| l.operator_public_key)
            .or(snapshot
                .registration
                .as_ref()
                .map(|r| r.operator_public_key));
        if let Some(operator_key) = operator_key {
            match first_operator_identity(
                operator_identity_ids(&display, &operator_key),
                |id| async move {
                    fetch_large_identity(self.sdk.as_ref(), id, None)
                        .await
                        .map(|(identity, _)| identity)
                },
            )
            .await
            {
                Ok(Some(identity)) => {
                    snapshot
                        .platform
                        .get_or_insert_default()
                        .update_operator(&identity);
                }
                Ok(None) => {}
                Err(e) => {
                    first_error.get_or_insert(PlatformWalletError::InvalidIdentityData(format!(
                        "failed to fetch the masternode's operator identity: {e}"
                    )));
                }
            }
        }

        if snapshot.registration.is_none() {
            match self.sdk.get_transaction(&hex::encode(display)).await {
                Ok(Some(fetched)) => {
                    match fetched_registration(pro_tx_hash, &fetched.transaction, fetched.height) {
                        Ok(Some(details)) => snapshot.registration = Some(details),
                        Ok(None) => {}
                        Err(e) => {
                            first_error.get_or_insert(e);
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    first_error.get_or_insert(PlatformWalletError::InvalidIdentityData(format!(
                        "failed to fetch the registration transaction: {e}"
                    )));
                }
            }
        }

        // A pass without a current list is partial, however the rest went.
        if first_error.is_none() && list_now.is_some() {
            snapshot.refreshed_at = Some(now_unix());
        }

        (
            snapshot,
            RefreshOutcome {
                list_now,
                first_error,
            },
        )
    }

    /// Withdraw from a TRACKED masternode's owner identity with a host-supplied key: the owner key
    /// (`role == Owner`; pays the registered payout address, no destination allowed) or the
    /// payout-address key (`role == OwnerPayout`; destination optional, defaults to the payout
    /// address itself). The key is used for this call only — nothing is retained. Returns the
    /// identity's new balance in credits, with what the wait for the withdrawal established
    /// (`WriteStep::IdentityCreditWithdrawal`). Owner withdrawals require a single registered
    /// payout script. A later payout change can cause a refusal until it can be verified.
    pub async fn withdraw(
        &self,
        pro_tx_hash: &[u8; 32],
        amount_credits: u64,
        role: MasternodeKeyRole,
        secret: &[u8; 32],
        destination: Option<String>,
    ) -> WalletResult<Written<u64>> {
        self.ensure_read().await?;
        let tracked = self
            .get(pro_tx_hash)
            .ok_or_else(|| not_tracked(pro_tx_hash))?;
        let reference = tracked.key_reference();
        let network = self.network;

        let signer = RawSecretCoreSigner::from_bytes(secret)?;
        let key_hash = signer.public_key_hash160();

        let (signing_key, expected, destination) = match role {
            MasternodeKeyRole::Owner => {
                if destination.is_some() {
                    return Err(PlatformWalletError::InvalidParameter(
                        "an owner-key withdrawal pays the registered payout address; a \
                         destination cannot be chosen"
                            .to_string(),
                    ));
                }
                let expected = reference.owner_key_hash.ok_or_else(|| {
                    // Once the owner identity has been read, a missing owner key is Platform's
                    // answer: a refresh cannot supply it. Nothing was sent.
                    let owner_fetched = tracked
                        .snapshot
                        .platform
                        .as_ref()
                        .is_some_and(PlatformKeySnapshot::owner_fetched);
                    if owner_fetched {
                        PlatformWalletError::InvalidIdentityData(
                            "the masternode's owner identity has no enabled owner key on Platform"
                                .to_string(),
                        )
                        .before_dispatch()
                    } else {
                        PlatformWalletError::InvalidParameter(
                            "the masternode's owner key isn't known yet — refresh the node first"
                                .to_string(),
                        )
                    }
                })?;
                (MasternodeWithdrawalKey::Owner, expected, None)
            }
            MasternodeKeyRole::OwnerPayout => {
                let expected = reference.payout_key_hash.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "the masternode's payout address isn't known yet — refresh the node first"
                            .to_string(),
                    )
                })?;
                let destination_text = match destination {
                    Some(text) => text,
                    None => p2pkh_address(&expected, network),
                };
                let destination = destination_text
                    .parse::<DashAddress<dashcore::address::NetworkUnchecked>>()
                    .map_err(|e| {
                        PlatformWalletError::InvalidParameter(format!(
                            "destination is not a valid Dash address: {e}"
                        ))
                    })?
                    .require_network(network)
                    .map_err(|e| {
                        PlatformWalletError::InvalidParameter(format!(
                            "destination is for another network: {e}"
                        ))
                    })?;
                (
                    MasternodeWithdrawalKey::Transfer,
                    expected,
                    Some(destination),
                )
            }
            _ => {
                return Err(PlatformWalletError::InvalidParameter(
                    "a withdrawal signs with the owner key or the payout-address key".to_string(),
                ));
            }
        };

        if key_hash != expected {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "this key does not match the masternode's {} (hash160 {} vs {})",
                match role {
                    MasternodeKeyRole::Owner => "owner key",
                    _ => "payout address key",
                },
                hex::encode(key_hash),
                hex::encode(expected),
            )));
        }

        // The signer ignores the path; pass the DIP-3 owner base so logs
        // stay meaningful.
        let path = crate::wallet::masternode_withdrawal::provider_owner_key_path(network, 0)?;
        execute_masternode_withdrawal(
            self.sdk.as_ref(),
            *pro_tx_hash,
            amount_credits,
            signing_key,
            expected,
            path,
            destination,
            // The display record can be derived from Platform itself. Only the
            // Core registration gives us an independent script to check against.
            tracked
                .snapshot
                .registration
                .as_ref()
                .map(|reg| reg.payout_script.as_slice()),
            &signer,
        )
        .await
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// The tracked-masternode registry as a cloneable, manager-independent
    /// service handle. Every handle shares this manager's registry.
    pub fn tracked_masternodes_service(&self) -> TrackedMasternodes {
        TrackedMasternodes {
            registry: std::sync::Arc::clone(&self.tracked_masternodes),
            spv: self.spv_arc(),
            sdk: self.sdk_arc(),
            commits: std::sync::Arc::clone(&self.commits),
            network: self.sdk().network,
            wallet_manager: std::sync::Arc::clone(&self.wallet_manager),
        }
    }

    pub(crate) async fn load_tracked_masternodes_from_persistence(&self) {
        self.tracked_masternodes_service()
            .load_from_persistence()
            .await;
    }

    /// See [`TrackedMasternodes::hashes`].
    pub fn tracked_masternode_hashes(&self) -> std::collections::BTreeSet<[u8; 32]> {
        self.tracked_masternodes_service().hashes()
    }

    /// See [`TrackedMasternodes::get`].
    pub fn tracked_masternode(&self, pro_tx_hash: &[u8; 32]) -> Option<TrackedMasternode> {
        self.tracked_masternodes_service().get(pro_tx_hash)
    }
}

fn p2pkh_address(hash: &[u8; 20], network: Network) -> String {
    use dashcore::address::Payload;
    use dashcore::PubkeyHash;
    DashAddress::new(
        network,
        Payload::PubkeyHash(PubkeyHash::from_byte_array(*hash)),
    )
    .to_string()
}

fn fetched_registration(
    pro_tx_hash: &[u8; 32],
    transaction: &Transaction,
    height: u32,
) -> WalletResult<Option<RegistrationDetails>> {
    require_requested_transaction(transaction, pro_tx_hash, "registration transaction")?;
    Ok(registration_from_transaction(transaction, height))
}

/// Lift a ProRegTx into [`RegistrationDetails`]; `None` for any other
/// transaction.
pub fn registration_from_transaction(
    tx: &dashcore::Transaction,
    height: u32,
) -> Option<RegistrationDetails> {
    let Some(TransactionPayload::ProviderRegistrationPayloadType(p)) =
        &tx.special_transaction_payload
    else {
        return None;
    };
    let mut collateral_txid = [0u8; 32];
    collateral_txid.copy_from_slice(p.collateral_outpoint.txid.as_ref());
    let mut owner_key_hash = [0u8; 20];
    owner_key_hash.copy_from_slice(p.owner_key_hash.as_ref());
    let mut voting_key_hash = [0u8; 20];
    voting_key_hash.copy_from_slice(p.voting_key_hash.as_ref());
    let operator: &[u8; 48] = p.operator_public_key.as_ref();
    Some(RegistrationDetails {
        height,
        collateral: (collateral_txid, p.collateral_outpoint.vout),
        owner_key_hash,
        voting_key_hash,
        operator_public_key: *operator,
        payout_script: owner_payout_script(&p.script_payout, p.payouts.as_deref())
            .map(|script| script.as_bytes().to_vec())
            .unwrap_or_default(),
        service_address: p
            .service_address
            .primary_service_address()
            .map(|address| address.to_string()),
        is_evonode: p.masternode_type == ProviderMasternodeType::HighPerformance,
        platform_node_id: p.platform_node_id.map(|id| id.to_byte_array()),
        platform_http_port: platform_http_port(&p.service_address, p.platform_http_port),
    })
}

pub(crate) type TrackedMasternodeMap = BTreeMap<[u8; 32], TrackedMasternode>;

#[cfg(test)]
mod tests;
