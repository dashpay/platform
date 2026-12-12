//! ProUpServTx (provider update service) orchestration for reviving PoSe-banned
//! masternodes/evonodes or reactivating after an operator-key rotation.

use super::list::{all_socket_addresses, MasternodeListSummary};
use super::locator::bls_public_keys;
pub use super::special_tx::broadcast_special_transaction_guarded;
use super::special_tx::{
    build_and_sign_special_tx, display_hex, fetch_registration_tx_checked, registration_payload,
    resolve_payout_script, SpecialTxPayload,
};
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::core::SignedCoreTransaction;
use crate::wallet::platform_wallet::PlatformWallet;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::blockdata::transaction::special_transaction::coinbase::CoinbasePayload;
use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderMasternodeType;
use dashcore::blockdata::transaction::special_transaction::provider_update_service::{
    ProTxVersion, ProviderUpdateServicePayload,
};
use dashcore::blockdata::transaction::special_transaction::{
    SpecialTransactionBasePayloadEncodable, TransactionPayload,
};
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::hash_types::{InputsHash, SpecialTransactionPayloadHash};
use dashcore::hashes::sha256d;
use dashcore::sml::masternode_list_entry::net_info::{
    Bip155Network, ExtNetInfo, ExtNetInfoError, NetInfoEntry, NetInfoPurpose,
};
use dashcore::sml::masternode_list_entry::{
    EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
};
use dashcore::{Network, PlatformNodeId, Txid};
use dpp::bls::SecretKey as BlsSecretKey;
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionSigner,
};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

const V24_COINBASE_PAYLOAD_VERSION: u16 = 4;
const MAINNET_CORE_P2P_PORT: u16 = Network::Mainnet.default_p2p_port();
const MAINNET_PLATFORM_P2P_PORT: u16 = 26656;
const MAINNET_PLATFORM_HTTP_PORT: u16 = 443;

/// Revive-only update-service parameters; all other fields are re-asserted from the live DML entry.
#[derive(Debug, Clone)]
pub struct MasternodeUpdateServiceParams {
    /// ProRegTx hash in wire order.
    pub pro_tx_hash: [u8; 32],
    pub platform_p2p_port: Option<u16>,
    pub operator_payout_address: Option<String>,
}

/// Explicit service values for stage-two reactivation after an operator-key rotation.
#[derive(Debug, Clone)]
pub struct UpdateServiceValues {
    pub service_address: String,
    pub platform_node_id: Option<[u8; 20]>,
    pub platform_p2p_port: Option<u16>,
    pub platform_http_port: Option<u16>,
}
enum ServiceSource {
    CurrentEntry { platform_p2p_port: Option<u16> },
    ExplicitValues(UpdateServiceValues),
}

impl SpecialTxPayload for ProviderUpdateServicePayload {
    type Secret = Zeroizing<[u8; 32]>;
    const TX_KIND: &'static str = "ProUpServTx";
    fn into_transaction_payload(self) -> TransactionPayload {
        TransactionPayload::ProviderUpdateServicePayloadType(self)
    }
    fn from_transaction_payload(payload: &TransactionPayload) -> Option<&Self> {
        match payload {
            TransactionPayload::ProviderUpdateServicePayloadType(p) => Some(p),
            _ => None,
        }
    }
    fn set_inputs_hash(&mut self, inputs_hash: InputsHash) {
        self.inputs_hash = inputs_hash;
    }
    fn sign_payload(&mut self, operator_secret: &Self::Secret) -> Result<(), BuilderError> {
        // Hash fallibly instead of calling `base_payload_hash` (which panics on version/netinfo mismatch).
        let mut engine = sha256d::Hash::engine();
        self.base_payload_data_encode(&mut engine).map_err(|e| {
            BuilderError::InvalidData(format!("the ProUpServTx payload cannot be encoded: {e}"))
        })?;
        let sign_hash =
            SpecialTransactionPayloadHash::from_raw_hash(sha256d::Hash::from_engine(engine));
        let secret = BlsSecretKey::from_be_bytes(operator_secret).ok_or_else(|| {
            BuilderError::SigningFailed("the operator key is not a valid BLS secret".into())
        })?;
        let sig = secret
            .sign(sign_hash.as_byte_array())
            .map_err(|e| BuilderError::SigningFailed(format!("BLS payload signing failed: {e}")))?;
        self.payload_sig = BLSSignature::from(sig.to_bytes());
        Ok(())
    }
}

/// Build, BLS-sign, fund, input-sign, and broadcast a revive-only ProUpServTx.
pub async fn execute_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let tx =
        prepare_masternode_update_service(wallet, spv, params, operator_secret, signer).await?;
    broadcast_special_transaction_guarded(wallet.core(), &tx).await
}
/// Prepare (fund and sign without broadcasting) a revive-only ProUpServTx.
pub async fn prepare_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let src = ServiceSource::CurrentEntry {
        platform_p2p_port: params.platform_p2p_port,
    };
    prepare_update_service_inner(
        wallet,
        spv,
        params.pro_tx_hash,
        src,
        params.operator_payout_address,
        operator_secret,
        signer,
    )
    .await
}
/// Build, sign, and broadcast a ProUpServTx using caller-supplied service values.
pub async fn execute_masternode_update_service_with_values<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    pro_tx_hash: [u8; 32],
    values: UpdateServiceValues,
    operator_payout_address: Option<String>,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let tx = prepare_masternode_update_service_with_values(
        wallet,
        spv,
        pro_tx_hash,
        values,
        operator_payout_address,
        operator_secret,
        signer,
    )
    .await?;
    broadcast_special_transaction_guarded(wallet.core(), &tx).await
}
/// Prepare (fund and sign without broadcasting) a ProUpServTx from caller-supplied values.
pub async fn prepare_masternode_update_service_with_values<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    pro_tx_hash: [u8; 32],
    values: UpdateServiceValues,
    operator_payout_address: Option<String>,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let src = ServiceSource::ExplicitValues(values);
    prepare_update_service_inner(
        wallet,
        spv,
        pro_tx_hash,
        src,
        operator_payout_address,
        operator_secret,
        signer,
    )
    .await
}
fn invalid(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(msg.into())
}
async fn prepare_update_service_inner<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    pro_tx_hash: [u8; 32],
    source: ServiceSource,
    operator_payout_address: Option<String>,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let entries = spv
        .current_masternode_list_entries()
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)?;
    let (entry, list_shows_v24) = update_service_target(&entries, &pro_tx_hash)?;
    verify_operator_secret(entry.operator_public_key.as_ref(), &operator_secret)?;
    let summaries: Vec<MasternodeListSummary> = entries
        .iter()
        .map(MasternodeListSummary::from_entry)
        .collect();
    if let ServiceSource::ExplicitValues(values) = &source {
        let summary = MasternodeListSummary::from_entry(entry);
        validate_update_service_values(wallet.network(), &summary, values, &summaries)?;
    }
    let reg_tx = fetch_registration_tx_checked(wallet, &pro_tx_hash).await?;
    let reward = registration_payload(&reg_tx)?.operator_reward;
    let script_payout = resolve_operator_payout_script(
        reward,
        operator_payout_address.as_deref(),
        wallet.network(),
    )?;
    let placeholder = resolve_service_placeholder(
        entry,
        &summaries,
        wallet.network(),
        list_shows_v24,
        &source,
        script_payout,
        spv.latest_coinbase(),
    )
    .await?;
    build_and_sign_special_tx(wallet.core(), placeholder, operator_secret, signer).await
}
async fn resolve_service_placeholder(
    entry: &MasternodeListEntry,
    summaries: &[MasternodeListSummary],
    network: Network,
    list_shows_v24: bool,
    source: &ServiceSource,
    script_payout: ScriptBuf,
    latest_coinbase: impl Future<Output = Option<CoinbasePayload>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let mut ph = build_service_placeholder(
        entry,
        network,
        list_shows_v24,
        source,
        script_payout.clone(),
    )?;
    let is_legacy_evo = ph.mn_type == Some(ProviderMasternodeType::HighPerformance as u16)
        && ph.version < ProTxVersion::ExtAddr as u16;
    if is_legacy_evo {
        let cb = latest_coinbase.await.ok_or_else(|| {
            PlatformWalletError::TransactionBuild(
                "cannot detect Dash Core V24 fork (no coinbase yet); try again once synced".into(),
            )
        })?;
        if cb.version >= V24_COINBASE_PAYLOAD_VERSION {
            ph = build_service_placeholder(entry, network, true, source, script_payout)?;
        }
    }
    let target = ph.pro_tx_hash.to_byte_array();
    let eps = all_socket_addresses(&ph.service_address);
    for other in summaries.iter().filter(|o| o.pro_tx_hash != target) {
        if let Some(taken) = eps.iter().find(|ep| other.service_addresses.contains(ep)) {
            return Err(invalid(format!(
                "{taken} is already advertised by masternode {} (`bad-protx-dup-netinfo-entry`)",
                display_hex(&other.pro_tx_hash)
            )));
        }
    }
    Ok(ph)
}
fn update_service_target<'a>(
    entries: &'a [MasternodeListEntry],
    pro_tx_hash: &[u8; 32],
) -> Result<(&'a MasternodeListEntry, bool), PlatformWalletError> {
    let entry = entries
        .iter()
        .find(|e| e.pro_reg_tx_hash.as_byte_array() == pro_tx_hash)
        .ok_or_else(|| {
            invalid(format!(
                "masternode {} is not in the masternode list",
                display_hex(pro_tx_hash)
            ))
        })?;
    let v24 = entries
        .iter()
        .any(|e| e.version >= ProTxVersion::ExtAddr as u16);
    Ok((entry, v24))
}
fn build_service_placeholder(
    entry: &MasternodeListEntry,
    network: Network,
    v24_active: bool,
    source: &ServiceSource,
    script_payout: ScriptBuf,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let no_addr = || {
        invalid(
            "the masternode list entry has no service address this wallet can re-assert; set its \
             addresses with Dash Core's `protx update_service` or `update_service_evo` first",
        )
    };
    let (mn_type, version, service_address, platform_node_id, scalar_ports) = match source {
        ServiceSource::CurrentEntry { platform_p2p_port } => {
            let (mn_type, node_id, http_opt) = match &entry.mn_type {
                EntryMasternodeType::HighPerformance {
                    platform_node_id,
                    platform_http_port,
                } => (
                    ProviderMasternodeType::HighPerformance,
                    Some(*platform_node_id),
                    Some(*platform_http_port),
                ),
                EntryMasternodeType::Regular => {
                    if platform_p2p_port.is_some() {
                        return Err(invalid(
                            "a platform P2P port was given, but this masternode is not an evonode",
                        ));
                    }
                    (ProviderMasternodeType::Regular, None, None)
                }
            };
            let (v, sa, ports) = match (&entry.service_address, http_opt) {
                (MasternodeNetInfo::Extended(ni), _) if ni.purposes.is_empty() => {
                    return Err(no_addr());
                }
                (MasternodeNetInfo::Extended(ni), _) => {
                    if let Some(port) = platform_p2p_port {
                        let listed: Vec<u16> = ni
                            .purposes
                            .iter()
                            .filter(|(p, _)| *p == NetInfoPurpose::PlatformP2P)
                            .flat_map(|(_, es)| es)
                            .filter_map(NetInfoEntry::port)
                            .collect();
                        if !listed.contains(port) {
                            return Err(invalid(format!(
                                "platform P2P port {port} does not match on-chain ports {listed:?}"
                            )));
                        }
                    }
                    (
                        ProTxVersion::ExtAddr,
                        MasternodeNetInfo::Extended(ni.clone()),
                        None,
                    )
                }
                (MasternodeNetInfo::Legacy(s), _) if s.ip().is_unspecified() || s.port() == 0 => {
                    return Err(no_addr());
                }
                (MasternodeNetInfo::Legacy(s), None) => {
                    (ProTxVersion::BasicBLS, MasternodeNetInfo::Legacy(*s), None)
                }
                (MasternodeNetInfo::Legacy(s), Some(http)) => {
                    let p2p = platform_p2p_port.ok_or_else(|| {
                        invalid("an evonode payload requires the platform P2P port (a pre-v3 masternode list entry does not carry it)")
                    })?;
                    if v24_active && network == Network::Mainnet && p2p != MAINNET_PLATFORM_P2P_PORT
                    {
                        return Err(invalid(format!(
                            "platform P2P port {p2p} is not the mainnet evonode port {MAINNET_PLATFORM_P2P_PORT}"
                        )));
                    }
                    evonode_net_info_version(*s, p2p, http, v24_active)?
                }
            };
            (mn_type, v, sa, node_id, ports)
        }
        ServiceSource::ExplicitValues(v) => {
            let entry_v3 = match &entry.service_address {
                MasternodeNetInfo::Extended(ni) if !ni.purposes.is_empty() => {
                    return Err(invalid(
                        "this masternode still advertises a version-3 address map; the supplied values \
                         name a single address and would replace the whole map, so use the plain \
                         update-service (unban) path, which re-asserts the map as it is",
                    ));
                }
                MasternodeNetInfo::Extended(_) => true,
                MasternodeNetInfo::Legacy(_) => false,
            };
            let svc: SocketAddr = v
                .service_address
                .parse()
                .map_err(|e| invalid(format!("service address is not a valid ip:port: {e}")))?;
            let (mn_type, node_id, (ver, sa, ports)) = match &entry.mn_type {
                EntryMasternodeType::HighPerformance { .. } => {
                    let (Some(nid), Some(p2p), Some(http)) = (
                        v.platform_node_id,
                        v.platform_p2p_port,
                        v.platform_http_port,
                    ) else {
                        return Err(invalid("an evonode payload requires the platform node id, P2P port and HTTP port"));
                    };
                    (
                        ProviderMasternodeType::HighPerformance,
                        Some(PlatformNodeId::from_byte_array(nid)),
                        evonode_net_info_version(svc, p2p, http, entry_v3 || v24_active)?,
                    )
                }
                EntryMasternodeType::Regular => {
                    if v.platform_node_id.is_some()
                        || v.platform_p2p_port.is_some()
                        || v.platform_http_port.is_some()
                    {
                        return Err(invalid(
                            "platform values were given, but this masternode is not an evonode",
                        ));
                    }
                    let net = if entry_v3 {
                        let ni = ExtNetInfo {
                            version: 1,
                            purposes: vec![(
                                NetInfoPurpose::CoreP2P,
                                vec![service_entry(svc.ip(), svc.port())],
                            )],
                        };
                        require_core_accepts_converted_net_info(&ni)?;
                        (ProTxVersion::ExtAddr, MasternodeNetInfo::Extended(ni), None)
                    } else {
                        (ProTxVersion::BasicBLS, MasternodeNetInfo::Legacy(svc), None)
                    };
                    (ProviderMasternodeType::Regular, None, net)
                }
            };
            (mn_type, ver, sa, node_id, ports)
        }
    };
    let (platform_p2p_port, platform_http_port) = scalar_ports.unzip();
    Ok(ProviderUpdateServicePayload {
        version: version as u16,
        mn_type: Some(mn_type as u16),
        pro_tx_hash: Txid::from_byte_array(entry.pro_reg_tx_hash.to_byte_array()),
        service_address,
        script_payout,
        inputs_hash: InputsHash::all_zeros(),
        platform_node_id,
        platform_p2p_port,
        platform_http_port,
        payload_sig: BLSSignature::from([0u8; 96]),
    })
}
type EvonodeNetInfoVersion = (ProTxVersion, MasternodeNetInfo, Option<(u16, u16)>);

fn evonode_net_info_version(
    svc: SocketAddr,
    p2p: u16,
    http: u16,
    as_v3: bool,
) -> Result<EvonodeNetInfoVersion, PlatformWalletError> {
    if as_v3 {
        let ip = svc.ip();
        let ni = ExtNetInfo {
            version: 1,
            purposes: vec![
                (NetInfoPurpose::CoreP2P, vec![service_entry(ip, svc.port())]),
                (NetInfoPurpose::PlatformP2P, vec![service_entry(ip, p2p)]),
                (NetInfoPurpose::PlatformHttps, vec![service_entry(ip, http)]),
            ],
        };
        require_core_accepts_converted_net_info(&ni)?;
        Ok((ProTxVersion::ExtAddr, MasternodeNetInfo::Extended(ni), None))
    } else {
        Ok((
            ProTxVersion::BasicBLS,
            MasternodeNetInfo::Legacy(svc),
            Some((p2p, http)),
        ))
    }
}

/// Validate caller-supplied service values against Core's service, platform-field,
/// and network-wide uniqueness rules before funding.
pub(crate) fn validate_update_service_values(
    network: Network,
    entry: &MasternodeListSummary,
    values: &UpdateServiceValues,
    summaries: &[MasternodeListSummary],
) -> Result<(), PlatformWalletError> {
    let service: SocketAddr = values
        .service_address
        .parse()
        .map_err(|e| invalid(format!("service address is not a valid ip:port: {e}")))?;
    let IpAddr::V4(ip) = service.ip() else {
        return Err(invalid(
            "service address must be IPv4 (`bad-protx-netinfo-addr-type`)",
        ));
    };
    if service.port() == 0 {
        return Err(invalid("the service port must not be 0"));
    }
    if ip.is_unspecified() || ip.is_broadcast() {
        return Err(invalid(format!(
            "service address {ip} is invalid (`bad-protx-netinfo-entry`)"
        )));
    }
    let o = ip.octets();
    let routable = !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || (o[0] == 198 && (o[1] & 0xFE) == 18));
    if network != Network::Regtest && !routable {
        return Err(invalid(format!(
            "service address {ip} is not routable (`bad-protx-netinfo-addr-unroutable`)"
        )));
    }
    let on_mainnet = network == Network::Mainnet;
    if on_mainnet != (service.port() == MAINNET_CORE_P2P_PORT) {
        return Err(invalid(format!(
            "service port {} invalid for {network} (`bad-protx-netinfo-port`)",
            service.port()
        )));
    }
    if values.platform_node_id == Some([0u8; 20]) {
        return Err(invalid(
            "platform node id must not be all zeroes (`bad-protx-platform-nodeid`)",
        ));
    }
    let ports = [
        (
            values.platform_p2p_port,
            "platform P2P",
            MAINNET_PLATFORM_P2P_PORT,
        ),
        (
            values.platform_http_port,
            "platform HTTP",
            MAINNET_PLATFORM_HTTP_PORT,
        ),
    ];
    for (port, name, mn_port) in ports {
        let Some(port) = port else { continue };
        if port == 0 {
            return Err(invalid(format!("the {name} port must not be 0")));
        }
        if on_mainnet && port != mn_port {
            return Err(invalid(format!(
                "the {name} port must be {mn_port} on mainnet, got {port}"
            )));
        }
        if port == MAINNET_CORE_P2P_PORT {
            return Err(invalid(format!(
                "the {name} port must not be {MAINNET_CORE_P2P_PORT}"
            )));
        }
        if port == service.port() {
            return Err(invalid(format!(
                "{name} port matches Core P2P port (`bad-protx-platform-dup-ports`)"
            )));
        }
    }
    if let (Some(p2p), Some(http)) = (values.platform_p2p_port, values.platform_http_port) {
        if p2p == http {
            return Err(invalid(
                "platform P2P and HTTP ports must differ (`bad-protx-platform-dup-ports`)",
            ));
        }
    }
    for other in summaries
        .iter()
        .filter(|o| o.pro_tx_hash != entry.pro_tx_hash)
    {
        if other.service_addresses.contains(&service) {
            return Err(invalid(format!(
                "service address {service} already advertised by {} (`bad-protx-dup-netinfo-entry`)",
                display_hex(&other.pro_tx_hash)
            )));
        }
        if values.platform_node_id.is_some() && other.platform_node_id == values.platform_node_id {
            return Err(invalid(format!(
                "platform node id already used by {} (`bad-protx-dup-platformnodeid`)",
                display_hex(&other.pro_tx_hash)
            )));
        }
    }
    Ok(())
}
fn resolve_operator_payout_script(
    operator_reward: u16,
    operator_payout_address: Option<&str>,
    network: Network,
) -> Result<ScriptBuf, PlatformWalletError> {
    match (operator_reward, operator_payout_address) {
        (0, None) => Ok(ScriptBuf::new()),
        (0, Some(_)) => Err(invalid(
            "operatorReward is 0, so an operator payout address is not allowed",
        )),
        (r, None) => Err(invalid(format!(
            "masternode pays {}.{:02}% operator reward; operator payout address must be confirmed",
            r / 100,
            r % 100
        ))),
        (_, Some(address)) => resolve_payout_script(address, network, "operator payout address"),
    }
}
fn verify_operator_secret(
    expected: &[u8; 48],
    secret: &[u8; 32],
) -> Result<(), PlatformWalletError> {
    let (basic, legacy) = bls_public_keys(secret)
        .ok_or_else(|| invalid("the operator key is not a valid BLS secret key"))?;
    if expected != &basic && expected != &legacy {
        return Err(invalid(
            "the operator key does not match this masternode's operator public key",
        ));
    }
    Ok(())
}
fn require_core_accepts_converted_net_info(
    net_info: &ExtNetInfo,
) -> Result<(), PlatformWalletError> {
    let Err(error) = net_info.validate_ports_and_duplicates() else {
        return Ok(());
    };
    let ports: Vec<(NetInfoPurpose, u16)> = net_info
        .purposes
        .iter()
        .flat_map(|(p, es)| es.iter().filter_map(move |e| Some((*p, e.port()?))))
        .collect();
    match error {
        ExtNetInfoError::BadPort(port) => {
            if let Some((purpose, _)) = ports.iter().find(|(_, p)| *p == port) {
                return Err(invalid(format!(
                    "Dash Core v24 refuses {purpose:?} port {port}, in the v3 address map"
                )));
            }
        }
        ExtNetInfoError::Duplicate => {
            for (i, (purpose, port)) in ports.iter().enumerate() {
                if let Some((other, _)) = ports[..i].iter().find(|(_, p)| p == port) {
                    return Err(invalid(format!(
                        "{other:?} and {purpose:?} both use port {port}, which Core v24 refuses"
                    )));
                }
            }
        }
        _ => {}
    }
    Err(invalid(format!(
        "Dash Core v24 refuses converted v3 address map ({error})"
    )))
}
fn service_entry(ip: IpAddr, port: u16) -> NetInfoEntry {
    let (network, addr) = match ip.to_canonical() {
        IpAddr::V4(ip) => (Bip155Network::Ipv4, ip.octets().to_vec()),
        IpAddr::V6(ip) => (Bip155Network::Ipv6, ip.octets().to_vec()),
    };
    NetInfoEntry::Service {
        network,
        addr,
        port,
    }
}

#[cfg(test)]
mod tests {
    use super::super::list::test_support::{evonode, masternode};
    use super::super::record::core_v24_vectors::{decode, EVO_PRO_UP_SERV_TX};
    use super::super::special_tx::{finalize_special_payload, require_requested_transaction};
    use super::super::test_fixtures::{
        assert_err_contains as err_has, assert_special_tx_funding_guards, core_with_outputs,
        funded_core_wallet, operator_list_entry, registration_tx_fixture,
    };
    use super::*;
    use crate::wallet::core::core_fee_rate;
    use dashcore::hash_types::{
        MerkleRootAssetUnlocks, MerkleRootMasternodeList, MerkleRootQuorums,
    };
    use dashcore::{Address as DashAddress, ProTxHash, Transaction};
    use dpp::bls::{PublicKey as BlsPublicKey, Signature as BlsSignature};

    const OP_SEC: [u8; 32] = [7u8; 32];
    const V3_SIGN_HASH: &str = "b6721ca2ba4de4face21a4db3eae09590049149307057456019ed2323c28fb27";
    const V_EXT: u16 = ProTxVersion::ExtAddr as u16;
    const V_BLS: u16 = ProTxVersion::BasicBLS as u16;
    fn op_entry(seed: u8, evo: bool) -> MasternodeListEntry {
        operator_list_entry(seed, evo, &OP_SEC)
    }
    fn ph(
        e: &MasternodeListEntry,
        net: Network,
        v24: bool,
        p2p: Option<u16>,
    ) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
        let src = ServiceSource::CurrentEntry {
            platform_p2p_port: p2p,
        };
        build_service_placeholder(e, net, v24, &src, ScriptBuf::new())
    }
    fn from_vals(
        e: &MasternodeListEntry,
        v24: bool,
        v: &UpdateServiceValues,
    ) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
        let src = ServiceSource::ExplicitValues(v.clone());
        build_service_placeholder(e, Network::Devnet, v24, &src, ScriptBuf::new())
    }
    fn reg_ph() -> ProviderUpdateServicePayload {
        ph(&op_entry(0x44, false), Network::Devnet, false, None).unwrap()
    }
    fn v3_update() -> ProviderUpdateServicePayload {
        let Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) =
            decode(EVO_PRO_UP_SERV_TX).special_transaction_payload
        else {
            panic!();
        };
        p
    }
    fn v3_evo() -> MasternodeListEntry {
        let u = v3_update();
        MasternodeListEntry {
            version: 3,
            pro_reg_tx_hash: ProTxHash::from_byte_array(u.pro_tx_hash.to_byte_array()),
            service_address: u.service_address,
            mn_type: EntryMasternodeType::HighPerformance {
                platform_http_port: 1443,
                platform_node_id: u.platform_node_id.unwrap(),
            },
            ..op_entry(0, true)
        }
    }
    fn leg_evo(addr: &str) -> MasternodeListEntry {
        MasternodeListEntry {
            version: 2,
            service_address: MasternodeNetInfo::Legacy(addr.parse().unwrap()),
            ..v3_evo()
        }
    }
    fn base_bytes(p: &ProviderUpdateServicePayload) -> Vec<u8> {
        let mut b = Vec::new();
        p.base_payload_data_encode(&mut b).unwrap();
        b
    }
    fn assert_v3_vector(mut p: ProviderUpdateServicePayload) {
        let core = v3_update();
        p.inputs_hash = core.inputs_hash;
        let raw = hex::decode(EVO_PRO_UP_SERV_TX.0.trim()).unwrap();
        let exp = hex::encode(&raw[raw.len() - 220..raw.len() - 96]);
        assert_eq!(hex::encode(base_bytes(&p)), exp);
        assert_eq!(
            hex::encode(p.base_payload_hash().as_byte_array()),
            V3_SIGN_HASH
        );
        assert_eq!(
            p,
            ProviderUpdateServicePayload {
                payload_sig: BLSSignature::from([0u8; 96]),
                ..core
            }
        );
    }
    fn assert_op_sig(p: &ProviderUpdateServicePayload) {
        let pk = BlsPublicKey::from(&BlsSecretKey::from_be_bytes(&OP_SEC).unwrap());
        let sig = BlsSignature::from_compressed(p.payload_sig.as_bytes()).unwrap();
        sig.verify(&pk, p.base_payload_hash().as_byte_array())
            .expect("BLS sig");
    }
    fn coinbase(version: u16) -> CoinbasePayload {
        CoinbasePayload {
            version,
            height: 1,
            merkle_root_masternode_list: MerkleRootMasternodeList::all_zeros(),
            merkle_root_quorums: MerkleRootQuorums::all_zeros(),
            best_cl_height: Some(0),
            best_cl_signature: Some(BLSSignature::from([0u8; 96])),
            asset_locked_amount: Some(0),
            merkle_root_asset_unlocks: (version >= V24_COINBASE_PAYLOAD_VERSION)
                .then(MerkleRootAssetUnlocks::all_zeros),
        }
    }
    async fn cb_panic() -> Option<CoinbasePayload> {
        panic!("coinbase must not be read")
    }
    fn reset_entry(seed: u8, evo: bool, v3: bool) -> MasternodeListEntry {
        let sa = if v3 {
            MasternodeNetInfo::Extended(ExtNetInfo {
                version: 1,
                purposes: vec![],
            })
        } else {
            MasternodeNetInfo::Legacy("0.0.0.0:0".parse().unwrap())
        };
        MasternodeListEntry {
            version: if v3 { 3 } else { 2 },
            service_address: sa,
            ..op_entry(seed, evo)
        }
    }
    fn evo_vals() -> UpdateServiceValues {
        UpdateServiceValues {
            service_address: "34.214.48.66:19999".into(),
            platform_node_id: Some([0x77; 20]),
            platform_p2p_port: Some(26656),
            platform_http_port: Some(1443),
        }
    }
    fn plain_vals(service: &str) -> UpdateServiceValues {
        UpdateServiceValues {
            service_address: service.into(),
            platform_node_id: None,
            platform_p2p_port: None,
            platform_http_port: None,
        }
    }
    fn neighbour(ep: &str) -> MasternodeListSummary {
        let ep: SocketAddr = ep.parse().unwrap();
        MasternodeListSummary {
            service_address: Some(ep),
            service_addresses: vec![ep],
            ..masternode(0x21)
        }
    }

    #[test]
    fn should_locate_target_and_build_entry_placeholders_across_v2_and_v3() {
        let (dn, mn, tn) = (Network::Devnet, Network::Mainnet, Network::Testnet);
        let disp = hex::decode("a9cbebcd8f262c822146b9354ce994afe7d0974356d7223284ff510659b2a122")
            .unwrap();
        let mut wire = [0u8; 32];
        wire.copy_from_slice(&disp);
        wire.reverse();
        let (v3, legacy) = (v3_evo(), op_entry(0x22, true));
        let leg_h = legacy.pro_reg_tx_hash.to_byte_array();
        let mixed = vec![legacy.clone(), v3.clone()];
        assert_eq!(update_service_target(&mixed, &wire).unwrap(), (&v3, true));
        assert_eq!(
            update_service_target(&mixed, &leg_h).unwrap(),
            (&legacy, true)
        );
        assert!(
            !update_service_target(&[legacy, op_entry(0x33, false)], &leg_h)
                .unwrap()
                .1
        );
        assert!(update_service_target(&mixed, &disp.try_into().unwrap()).is_err());
        assert_v3_vector(ph(&v3, dn, true, None).unwrap());
        for a in ["68.67.122.237:20001", "[::ffff:68.67.122.237]:20001"] {
            assert_v3_vector(ph(&leg_evo(a), dn, true, Some(26656)).unwrap());
        }
        let leg = leg_evo("68.67.122.237:20001");
        assert!(ph(&leg, dn, true, None).is_err() && ph(&leg, mn, true, Some(26657)).is_err());
        for (net, v24, port, exp) in [
            (mn, true, 26656, V_EXT),
            (tn, true, 36656, V_EXT),
            (mn, false, 26657, V_BLS),
        ] {
            assert_eq!(ph(&leg, net, v24, Some(port)).unwrap().version, exp);
        }
        let payout = DashAddress::dummy(dn, 3).script_pubkey();
        let src = ServiceSource::CurrentEntry {
            platform_p2p_port: Some(26656),
        };
        for e in [&v3, &leg] {
            let p = build_service_placeholder(e, dn, true, &src, payout.clone()).unwrap();
            assert_eq!(p.script_payout, payout);
        }
        assert!(ph(&v3, dn, true, Some(26657)).is_err() && ph(&v3, dn, true, Some(1443)).is_err());
        let reg = op_entry(0x11, false);
        let p = ph(&reg, dn, true, None).unwrap();
        assert_eq!(
            (p.version, p.mn_type, p.platform_node_id),
            (V_BLS, Some(0), None)
        );
        assert!(ph(&reg, dn, false, Some(26656)).is_err());
        let p = ph(&op_entry(0x22, true), dn, false, Some(26656)).unwrap();
        assert_eq!(
            (p.version, p.platform_p2p_port, p.platform_http_port),
            (V_BLS, Some(26656), Some(443))
        );
        assert_eq!(base_bytes(&p).len() + 96, p.size());
        let v3_reg = MasternodeListEntry {
            version: 3,
            service_address: MasternodeNetInfo::Extended(ExtNetInfo {
                version: 1,
                purposes: vec![(
                    NetInfoPurpose::CoreP2P,
                    vec![
                        service_entry("10.0.0.102".parse().unwrap(), 9999),
                        service_entry("2001:db8::66".parse().unwrap(), 9999),
                    ],
                )],
            }),
            ..op_entry(0x66, false)
        };
        let p = ph(&v3_reg, dn, true, None).unwrap();
        assert_eq!(
            (p.version, p.service_address),
            (V_EXT, v3_reg.service_address)
        );
        let empty_v3 = reset_entry(0x33, true, true);
        err_has(ph(&empty_v3, dn, true, None), "no service address");
        for a in ["[::]:0", "0.0.0.0:9999", "10.0.0.51:0"] {
            let sa = MasternodeNetInfo::Legacy(a.parse().unwrap());
            let e = MasternodeListEntry {
                service_address: sa,
                ..op_entry(0x33, false)
            };
            err_has(ph(&e, dn, true, None), "no service address");
        }
    }

    #[test]
    fn should_enforce_v24_converted_map_bad_ports_and_duplicates() {
        let convert = |c: u16, p2p: u16, https: u16| {
            let mut e = leg_evo(&format!("68.67.122.237:{c}"));
            if let EntryMasternodeType::HighPerformance {
                platform_http_port, ..
            } = &mut e.mn_type
            {
                *platform_http_port = https;
            }
            ph(&e, Network::Devnet, true, Some(p2p))
        };
        let bad_ports = [
            1, 80, 1023, 1719, 1720, 1723, 2049, 3659, 4045, 5060, 5061, 6000, 6566, 6665, 6666,
            6667, 6668, 6669, 6697, 8332, 8333, 10080, 18332, 18333,
        ];
        for p in bad_ports.into_iter().chain([443]) {
            err_has(convert(p, 26656, 1443), &format!("CoreP2P port {p},"));
            err_has(convert(20001, p, 1443), &format!("PlatformP2P port {p},"));
        }
        for p in bad_ports.into_iter().chain([0]) {
            err_has(
                convert(20001, 26656, p),
                &format!("PlatformHttps port {p},"),
            );
        }
        assert!(convert(20001, 0, 1443).is_err());
        assert_eq!(convert(20001, 26656, 443).unwrap().version, V_EXT);
        assert!(convert(1024, 1025, 1026).is_ok());
        for (p, other) in [(20001, "CoreP2P"), (1443, "PlatformHttps")] {
            let m = convert(20001, p, 1443).unwrap_err().to_string();
            assert!(
                m.contains(&format!("port {p},")) && m.contains("PlatformP2P") && m.contains(other)
            );
        }
    }

    #[tokio::test]
    async fn should_resolve_v24_from_coinbase_and_check_endpoint_collisions() {
        let (dn, mn) = (Network::Devnet, Network::Mainnet);
        let target = leg_evo("68.67.122.237:20001");
        let cb = |v| async move { Some(coinbase(v)) };
        async fn run(
            e: &MasternodeListEntry,
            sums: &[MasternodeListSummary],
            net: Network,
            v24: bool,
            port: Option<u16>,
            f: impl Future<Output = Option<CoinbasePayload>>,
        ) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
            let src = ServiceSource::CurrentEntry {
                platform_p2p_port: port,
            };
            resolve_service_placeholder(e, sums, net, v24, &src, ScriptBuf::new(), f).await
        }
        for (v, exp) in [(3, V_BLS), (4, V_EXT), (5, V_EXT)] {
            let p = run(&target, &[], dn, false, Some(26656), cb(v))
                .await
                .unwrap();
            assert_eq!(p.version, exp);
            if exp == V_EXT {
                assert_v3_vector(p);
            }
        }
        let no_cb = run(&target, &[], dn, false, Some(26656), async { None }).await;
        err_has(no_cb, "try again");
        assert!(run(&target, &[], mn, false, Some(26657), cb(4))
            .await
            .is_err());
        let reg_v = run(&op_entry(0x11, false), &[], dn, false, None, cb_panic())
            .await
            .unwrap();
        assert_eq!(reg_v.version, V_BLS);
        assert_v3_vector(
            run(&v3_evo(), &[], dn, true, None, cb_panic())
                .await
                .unwrap(),
        );
        assert_v3_vector(
            run(&target, &[], dn, true, Some(26656), cb_panic())
                .await
                .unwrap(),
        );
        assert!(run(&target, &[], dn, false, None, cb_panic())
            .await
            .is_err());
        let nb = [neighbour("68.67.122.237:26656")];
        let dup = run(&target, &nb, dn, false, Some(26656), cb(4)).await;
        err_has(dup, "bad-protx-dup-netinfo-entry");
        assert!(run(&target, &nb, dn, false, Some(26656), cb(3))
            .await
            .is_ok());
        let reset = reset_entry(0x66, true, false);
        let vals = ServiceSource::ExplicitValues(evo_vals());
        async fn run_v(
            reset: &MasternodeListEntry,
            vals: &ServiceSource,
            sums: &[MasternodeListSummary],
            v24: bool,
            f: impl Future<Output = Option<CoinbasePayload>>,
        ) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
            resolve_service_placeholder(
                reset,
                sums,
                Network::Devnet,
                v24,
                vals,
                ScriptBuf::new(),
                f,
            )
            .await
        }
        for taken in [
            "34.214.48.66:19999",
            "34.214.48.66:26656",
            "34.214.48.66:1443",
        ] {
            err_has(
                run_v(&reset, &vals, &[neighbour(taken)], true, cb_panic()).await,
                taken,
            );
        }
        let own = MasternodeListSummary {
            pro_tx_hash: reset.pro_reg_tx_hash.to_byte_array(),
            ..neighbour("34.214.48.66:26656")
        };
        let ok_sums = [own, neighbour("34.214.48.66:26657")];
        assert!(run_v(&reset, &vals, &ok_sums, true, cb_panic())
            .await
            .is_ok());
        let v2_ok = run_v(
            &reset,
            &vals,
            &[neighbour("34.214.48.66:26656")],
            false,
            cb(3),
        )
        .await
        .unwrap();
        assert_eq!(v2_ok.version, V_BLS);
        assert!(run_v(&reset, &vals, &[], false, async { None })
            .await
            .is_err());
    }

    #[test]
    fn should_validate_values_payouts_secrets_and_special_tx_helpers() {
        let (tn, mn, rg) = (Network::Testnet, Network::Mainnet, Network::Regtest);
        let ev = evo_vals();
        let p = from_vals(&reset_entry(0x66, true, false), false, &ev).unwrap();
        assert_eq!((p.version, p.platform_p2p_port), (V_BLS, Some(26656)));
        assert_eq!(p.platform_http_port, Some(1443));
        for (e, v24) in [
            (reset_entry(0x66, true, false), true),
            (reset_entry(0x66, true, true), true),
            (reset_entry(0x66, true, true), false),
        ] {
            let p = from_vals(&e, v24, &ev).unwrap();
            assert_eq!(
                (p.version, p.platform_p2p_port, p.platform_http_port),
                (V_EXT, None, None)
            );
            base_bytes(&p);
        }
        let pv = plain_vals("34.214.48.67:19999");
        let p_leg = from_vals(&reset_entry(0x67, false, false), true, &pv).unwrap();
        let p_v3 = from_vals(&reset_entry(0x67, false, true), true, &pv).unwrap();
        assert_eq!((p_leg.version, p_v3.version), (V_BLS, V_EXT));
        let no_p2p = UpdateServiceValues {
            platform_p2p_port: None,
            ..ev.clone()
        };
        let bad_http = UpdateServiceValues {
            platform_http_port: Some(80),
            ..ev.clone()
        };
        for (e, v24, v) in [
            (reset_entry(0x66, true, false), false, &no_p2p),
            (reset_entry(0x67, false, false), false, &ev),
            (v3_evo(), true, &ev),
            (reset_entry(0x66, true, false), true, &bad_http),
        ] {
            assert!(from_vals(&e, v24, v).is_err());
        }
        let reg_sum = MasternodeListSummary::from_entry(&op_entry(0x66, false));
        let reg_list = [reg_sum.clone(), masternode(0x22)];
        let chk =
            |n, s: &str| validate_update_service_values(n, &reg_sum, &plain_vals(s), &reg_list);
        for (net, ok) in [
            (tn, "34.214.48.68:19999"),
            (rg, "10.0.0.5:19999"),
            (mn, "34.214.48.68:9999"),
        ] {
            assert!(chk(net, ok).is_ok());
        }
        for (net, bad) in [
            (tn, "[2001:db8::1]:19999"),
            (tn, "34.214.48.68:0"),
            (tn, "10.0.0.5:19999"),
            (tn, "127.0.0.1:19999"),
            (tn, "203.0.113.5:19999"),
            (tn, "100.64.0.1:19999"),
            (tn, "198.18.0.1:19999"),
            (tn, "34.214.48.68:9999"),
            (rg, "0.0.0.0:19999"),
            (rg, "255.255.255.255:19999"),
            (mn, "34.214.48.68:19999"),
        ] {
            assert!(chk(net, bad).is_err(), "{net:?} {bad}");
        }
        let mut evo_sum = MasternodeListSummary::from_entry(&op_entry(0x66, true));
        let own_ep: SocketAddr = "34.214.48.70:19999".parse().unwrap();
        (evo_sum.service_address, evo_sum.service_addresses) = (Some(own_ep), vec![own_ep]);
        let mut other = evonode(0x22);
        other.service_addresses = ["34.214.48.71:19999", "34.214.48.72:19999"]
            .map(|s| s.parse().unwrap())
            .to_vec();
        let sums = [evo_sum.clone(), other.clone()];
        let chk_evo = |net, svc: &str, node: [u8; 20], p2p, http| {
            let v = UpdateServiceValues {
                service_address: svc.into(),
                platform_node_id: Some(node),
                platform_p2p_port: Some(p2p),
                platform_http_port: Some(http),
            };
            validate_update_service_values(net, &evo_sum, &v, &sums)
        };
        let (s68, s68m, n77, n99) = (
            "34.214.48.68:19999",
            "34.214.48.68:9999",
            [0x77; 20],
            [0x99; 20],
        );
        assert!(chk_evo(tn, "34.214.48.70:19999", n99, 22000, 22001).is_ok());
        assert!(chk_evo(mn, s68m, n77, 26656, 443).is_ok());
        let dup_n = other.platform_node_id.unwrap();
        for (net, svc, node, p2p, http) in [
            (tn, s68, [0; 20], 22000, 22001),
            (tn, s68, n77, 22000, 22000),
            (tn, s68, n77, 9999, 22001),
            (tn, s68, n77, 22000, 9999),
            (tn, s68, n77, 19999, 22001),
            (tn, s68, n77, 0, 22001),
            (tn, s68, n77, 22000, 0),
            (mn, s68m, n77, 22000, 443),
            (mn, s68m, n77, 26656, 8080),
            (tn, "34.214.48.71:19999", n99, 22000, 22001),
            (tn, "34.214.48.72:19999", n99, 22000, 22001),
            (tn, "34.214.48.73:19999", dup_n, 22000, 22001),
        ] {
            assert!(chk_evo(net, svc, node, p2p, http).is_err());
        }
        let t_addr = DashAddress::dummy(tn, 3);
        let (ts, ms) = (t_addr.to_string(), DashAddress::dummy(mn, 3).to_string());
        let rp = |r, a| resolve_operator_payout_script(r, a, tn);
        assert!(rp(0, None).unwrap().is_empty());
        assert_eq!(rp(500, Some(&ts)).unwrap(), t_addr.script_pubkey());
        for (r, a) in [
            (0, Some(ts.as_str())),
            (500, None),
            (500, Some(ms.as_str())),
        ] {
            assert!(rp(r, a).is_err());
        }
        assert!(resolve_payout_script("bad", tn, "payout").is_err());
        let (basic, legacy) = bls_public_keys(&OP_SEC).unwrap();
        assert!(verify_operator_secret(&basic, &OP_SEC).is_ok());
        assert!(verify_operator_secret(&legacy, &OP_SEC).is_ok());
        assert!(verify_operator_secret(&[0x42; 48], &OP_SEC).is_err());
        assert!(verify_operator_secret(&basic, &[0xFF; 32]).is_err());
        let mut tx = registration_tx_fixture(500);
        assert!(require_requested_transaction(&tx, &tx.txid().to_byte_array(), "reg").is_ok());
        assert!(require_requested_transaction(&tx, &[0x99; 32], "reg").is_err());
        assert_eq!(registration_payload(&tx).unwrap().operator_reward, 500);
        tx.special_transaction_payload = None;
        assert!(registration_payload(&tx).is_err());
        let mut w = [0u8; 32];
        (w[0], w[31]) = (0xab, 0x01);
        let d = display_hex(&w);
        assert!(d.starts_with("01") && d.ends_with("ab") && d.len() == 64);
        let sec = Zeroizing::new(OP_SEC);
        for bad in [
            ProviderUpdateServicePayload {
                version: V_EXT,
                ..reg_ph()
            },
            ProviderUpdateServicePayload {
                version: V_BLS,
                ..v3_update()
            },
        ] {
            let unsigned = Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![dashcore::TxOut {
                    value: 0,
                    script_pubkey: ScriptBuf::new(),
                }],
                special_transaction_payload: Some(
                    TransactionPayload::ProviderUpdateServicePayloadType(bad),
                ),
            };
            let err = finalize_special_payload::<ProviderUpdateServicePayload>(&unsigned, &sec)
                .unwrap_err();
            assert!(
                matches!(&err, BuilderError::InvalidData(m) if m.contains("cannot be encoded"))
            );
        }
    }
    fn ups_payload(tx: &Transaction) -> &ProviderUpdateServicePayload {
        match &tx.special_transaction_payload {
            Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) => p,
            _ => panic!("expected ProUpServTx"),
        }
    }

    #[tokio::test]
    async fn should_fund_sign_broadcast_and_guard_pro_up_serv_tx() {
        let (core, bcast, signer, _wm, _wid) = funded_core_wallet().await;
        let entry = op_entry(0x44, true);
        let p1 = ph(&entry, Network::Devnet, false, Some(26656)).unwrap();
        let prep = build_and_sign_special_tx(&core, p1, Zeroizing::new(OP_SEC), &signer)
            .await
            .unwrap();
        assert_eq!(bcast.call_count(), 0);
        let txid = core.broadcast_finalized_transaction(&prep).await.unwrap();
        let sent = bcast.transactions();
        assert_eq!((sent.len(), sent[0].txid(), sent[0].version), (1, txid, 3));
        assert!(sent[0].input.iter().all(|i| !i.script_sig.is_empty()));
        let payload = ups_payload(&sent[0]);
        assert_eq!(payload.inputs_hash, sent[0].hash_inputs());
        assert_op_sig(payload);
        let (core2, bcast2, signer2, wm2, wid2) = funded_core_wallet().await;
        let p2 = ph(&entry, Network::Testnet, false, Some(26656)).unwrap();
        let prep2 = build_and_sign_special_tx(&core2, p2, Zeroizing::new(OP_SEC), &signer2)
            .await
            .unwrap();
        wm2.write().await.remove_wallet(&wid2).unwrap();
        let res = broadcast_special_transaction_guarded(&core2, &prep2).await;
        assert!(matches!(res, Err(PlatformWalletError::WalletNotFound(_))));
        assert_eq!(bcast2.call_count(), 0);
        let (c3, b3, s3) = core_with_outputs(&[1_000_000]).await;
        let v3_ph = ProviderUpdateServicePayload {
            inputs_hash: InputsHash::all_zeros(),
            payload_sig: BLSSignature::from([0u8; 96]),
            ..v3_update()
        };
        let max_sz =
            TransactionPayload::ProviderUpdateServicePayloadType(v3_ph.clone()).max_signed_size();
        let prep3 = build_and_sign_special_tx(&c3, v3_ph, Zeroizing::new(OP_SEC), &s3)
            .await
            .unwrap();
        let tx3 = prep3.transaction();
        let p3 = ups_payload(tx3);
        assert_eq!((p3.version, p3.size(), max_sz), (V_EXT, 220, 220));
        assert_op_sig(p3);
        let wire_len = dashcore::consensus::encode::serialize(tx3).len();
        assert!(prep3.fee() >= core_fee_rate().calculate_fee(wire_len));
        assert_eq!(b3.call_count(), 0);
        let (c_low, b_low, s_low) = core_with_outputs(&[200]).await;
        let low = build_and_sign_special_tx(&c_low, reg_ph(), Zeroizing::new(OP_SEC), &s_low).await;
        assert!(matches!(
            low,
            Err(PlatformWalletError::CorePooledInsufficientFunds { .. })
        ));
        assert_eq!(b_low.call_count(), 0);
        assert_special_tx_funding_guards(reg_ph, || Zeroizing::new(OP_SEC), 35_500).await;
    }
}
