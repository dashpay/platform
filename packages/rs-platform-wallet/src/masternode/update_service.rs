//! ProUpServTx (provider update service) orchestration.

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
use dashcore::{Address as DashAddress, Network, Transaction, Txid};
use dpp::bls::SecretKey as BlsSecretKey;
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionBuilder, TransactionSigner,
};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

use super::locator::bls_public_keys;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction, SEND_FUNDING_SOURCES};
use crate::wallet::platform_wallet::PlatformWallet;

/// What an update-service (unban) request lets the caller choose. Everything
/// else — service address, masternode type, platform node id and HTTP port —
/// is taken from the live masternode-list entry.
#[derive(Debug, Clone)]
pub struct MasternodeUpdateServiceParams {
    /// ProRegTx hash of the masternode to update, in WIRE order (the same
    /// order `MasternodeListSummary::pro_tx_hash` uses).
    pub pro_tx_hash: [u8; 32],
    /// Platform P2P port for an evonode payload; `None` for a regular
    /// masternode. Pass it for every evonode: a pre-v3 list entry does not
    /// carry it, so it is required there, while a v3 entry's address map is
    /// re-asserted as is, so there it is optional and must match a Platform
    /// P2P port the entry lists. Once V24 is active, a pre-v3 evonode's
    /// update writes this port into its new v3 address map, after which
    /// this wallet re-asserts it and cannot change it; on mainnet that
    /// update takes only port 26656.
    pub platform_p2p_port: Option<u16>,
    /// Operator payout address. Consensus REPLACES the current operator
    /// payout script with this payload's, and an empty script clears it —
    /// see [`resolve_operator_payout_script`] for the rule that keeps that
    /// from happening silently.
    pub operator_payout_address: Option<String>,
}

/// Build, operator-BLS-sign, fund, input-sign, and broadcast a ProUpServTx
/// that re-asserts `pro_tx_hash`'s current service values — the transaction
/// Core produces for `protx update_service` — which revives the masternode
/// if it is PoSe-banned.
///
/// `operator_secret` is the operator's BLS12-381 secret scalar in big-endian
/// bytes (the same convention as [`bls_public_keys`]); it is verified against
/// the masternode-list entry's operator public key (both basic and legacy
/// serializations) before any network work. `signer` signs the wallet's
/// funding inputs and never sees the operator key.
pub async fn execute_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let signed =
        prepare_masternode_update_service(wallet, spv, params, operator_secret, signer).await?;
    wallet.core().broadcast_finalized_transaction(&signed).await
}

/// Everything [`execute_masternode_update_service`] does except the
/// broadcast: the same preflights, payload, funding, operator-BLS signature
/// and input signatures, stopping at a fully signed transaction whose inputs
/// stay reserved.
///
/// For hosts that show the ProUpServTx before sending it. The returned
/// transaction is exactly what a broadcast would put on the network, so a
/// preview built from it cannot drift from what is sent. The caller then
/// either broadcasts it (`CoreWallet::broadcast_finalized_transaction`) or
/// abandons it (`CoreWallet::abandon_transaction`) — dropping it without
/// either strands the reservation until the TTL backstop reclaims it.
pub async fn prepare_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let entries = spv
        .masternode_list_entries()
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)?;
    let (entry, list_shows_v24) = update_service_target(&entries, &params.pro_tx_hash)?;

    verify_operator_secret(entry.operator_public_key.as_ref(), &operator_secret)?;

    let operator_reward = fetch_operator_reward(wallet, &params.pro_tx_hash).await?;
    let script_payout = resolve_operator_payout_script(
        operator_reward,
        params.operator_payout_address.as_deref(),
        wallet.network(),
    )?;

    let placeholder = update_service_placeholder(
        list_shows_v24,
        |v24_active| {
            prepare_update_service_placeholder(
                entry,
                wallet.network(),
                v24_active,
                params.platform_p2p_port,
                script_payout.clone(),
            )
        },
        None::<std::future::Ready<_>>,
    )
    .await?;

    build_sign_update_service(wallet.core(), placeholder, operator_secret, signer).await
}

pub(crate) fn update_service_target<'a>(
    entries: &'a [MasternodeListEntry],
    pro_tx_hash: &[u8; 32],
) -> Result<(&'a MasternodeListEntry, bool), PlatformWalletError> {
    let entry = entries
        .iter()
        .find(|entry| entry.pro_reg_tx_hash.as_byte_array() == pro_tx_hash)
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "masternode {} is not in the masternode list",
                display_hex(pro_tx_hash)
            ))
        })?;
    let list_shows_v24 = entries
        .iter()
        .any(|entry| entry.version >= ProTxVersion::ExtAddr as u16);
    Ok((entry, list_shows_v24))
}

const V24_COINBASE_PAYLOAD_VERSION: u16 = 4;

fn refused_after_v24(payload: &ProviderUpdateServicePayload) -> bool {
    payload.mn_type == Some(ProviderMasternodeType::HighPerformance as u16)
        && payload.version < ProTxVersion::ExtAddr as u16
}

/// The placeholder for the V24 state Core will check it against.
async fn update_service_placeholder(
    list_shows_v24: bool,
    build: impl Fn(bool) -> Result<ProviderUpdateServicePayload, PlatformWalletError>,
    latest_coinbase: Option<impl Future<Output = Option<CoinbasePayload>>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let placeholder = build(list_shows_v24)?;
    if !refused_after_v24(&placeholder) {
        return Ok(placeholder);
    }
    let Some(latest_coinbase) = latest_coinbase else {
        return Ok(placeholder);
    };
    let coinbase = latest_coinbase.await.ok_or_else(|| {
        PlatformWalletError::TransactionBuild(
            "cannot tell whether Dash Core's V24 fork is active (the SPV client has no \
             coinbase from a masternode list diff yet); try again once it has synced"
                .to_string(),
        )
    })?;
    if coinbase.version >= V24_COINBASE_PAYLOAD_VERSION {
        return build(true);
    }
    Ok(placeholder)
}

async fn fetch_operator_reward(
    wallet: &PlatformWallet,
    pro_tx_hash: &[u8; 32],
) -> Result<u16, PlatformWalletError> {
    let display = display_hex(pro_tx_hash);
    let fetched = wallet
        .sdk()
        .get_transaction(&display)
        .await
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "failed to fetch the registration transaction: {e}"
            ))
        })?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "registration transaction {display} was not found; cannot determine the \
                 operator reward"
            ))
        })?;
    operator_reward_from_registration(pro_tx_hash, &fetched.transaction)
}

/// Read `operatorReward` out of a fetched registration transaction,
/// binding the response to the request first: DAPI's get-transaction reply
/// is not authenticated, so the decoded transaction must hash to the
/// requested proTxHash before its payload is trusted. Only the operator
/// reward is read from it; the service values come from the synced
/// masternode list's entry for that proTxHash. Without the hash check a
/// reply carrying an unrelated zero-reward ProRegTx would steer
/// [`resolve_operator_payout_script`] into clearing a real operator payout.
pub(crate) fn operator_reward_from_registration(
    pro_tx_hash: &[u8; 32],
    transaction: &dashcore::Transaction,
) -> Result<u16, PlatformWalletError> {
    let expected = Txid::from_byte_array(*pro_tx_hash);
    let actual = transaction.txid();
    if actual != expected {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "DAPI returned transaction {actual} for requested registration transaction \
             {expected}"
        )));
    }
    match &transaction.special_transaction_payload {
        Some(TransactionPayload::ProviderRegistrationPayloadType(registration)) => {
            Ok(registration.operator_reward)
        }
        _ => Err(PlatformWalletError::InvalidParameter(format!(
            "transaction {expected} is not a provider registration transaction"
        ))),
    }
}

/// The operator payout rule, decided with the wallet owner (2026-08-27):
/// the payload's payout script REPLACES the current one at consensus level
/// and an empty script clears it, while consensus also forbids a payout
/// script entirely when the masternode's `operatorReward` is zero. So:
/// reward 0 ⇒ the script is always empty and an address must not be given;
/// reward non-zero ⇒ the caller must supply the address explicitly — never
/// default to empty, which would silently clear the operator's payout.
pub(crate) fn resolve_operator_payout_script(
    operator_reward: u16,
    operator_payout_address: Option<&str>,
    network: Network,
) -> Result<ScriptBuf, PlatformWalletError> {
    match (operator_reward, operator_payout_address) {
        (0, None) => Ok(ScriptBuf::new()),
        (0, Some(_)) => Err(PlatformWalletError::InvalidParameter(
            "this masternode's operatorReward is 0, so an operator payout address is not \
             allowed"
                .to_string(),
        )),
        (reward, None) => Err(PlatformWalletError::InvalidParameter(format!(
            "this masternode pays a {}.{:02}% operator reward; the operator payout address \
             must be confirmed explicitly — an empty payout script would clear it on-chain",
            reward / 100,
            reward % 100
        ))),
        (_, Some(address)) => {
            let address = address
                .parse::<DashAddress<dashcore::address::NetworkUnchecked>>()
                .map_err(|e| {
                    PlatformWalletError::InvalidParameter(format!(
                        "operator payout address is not a valid Dash address: {e}"
                    ))
                })?
                .require_network(network)
                .map_err(|e| {
                    PlatformWalletError::InvalidParameter(format!(
                        "operator payout address is for another network: {e}"
                    ))
                })?;
            Ok(address.script_pubkey())
        }
    }
}

pub(crate) fn verify_operator_secret(
    expected_operator_key: &[u8; 48],
    operator_secret: &[u8; 32],
) -> Result<(), PlatformWalletError> {
    let (basic, legacy) = bls_public_keys(operator_secret).ok_or_else(|| {
        PlatformWalletError::InvalidParameter(
            "the operator key is not a valid BLS secret key".to_string(),
        )
    })?;
    if expected_operator_key != &basic && expected_operator_key != &legacy {
        return Err(PlatformWalletError::InvalidParameter(
            "the operator key does not match this masternode's operator public key".to_string(),
        ));
    }
    Ok(())
}

const MAINNET_PLATFORM_P2P_PORT: u16 = 26656;

pub(crate) fn prepare_update_service_placeholder(
    entry: &MasternodeListEntry,
    network: Network,
    v24_active: bool,
    platform_p2p_port: Option<u16>,
    script_payout: ScriptBuf,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let (mn_type, platform_node_id) = match &entry.mn_type {
        EntryMasternodeType::HighPerformance {
            platform_node_id, ..
        } => (
            ProviderMasternodeType::HighPerformance,
            Some(*platform_node_id),
        ),
        EntryMasternodeType::Regular => {
            if platform_p2p_port.is_some() {
                return Err(PlatformWalletError::InvalidParameter(
                    "a platform P2P port was given, but this masternode is not an evonode"
                        .to_string(),
                ));
            }
            (ProviderMasternodeType::Regular, None)
        }
    };

    let (version, service_address, scalar_platform_ports) =
        match (&entry.service_address, &entry.mn_type) {
            (MasternodeNetInfo::Extended(net_info), _) => {
                if net_info.purposes.is_empty() {
                    return Err(nothing_to_reassert());
                }
                if let Some(port) = platform_p2p_port {
                    require_listed_platform_p2p_port(net_info, port)?;
                }
                (
                    ProTxVersion::ExtAddr,
                    MasternodeNetInfo::Extended(net_info.clone()),
                    None,
                )
            }
            (MasternodeNetInfo::Legacy(service), _)
                if service.ip().is_unspecified() || service.port() == 0 =>
            {
                return Err(nothing_to_reassert());
            }
            (MasternodeNetInfo::Legacy(service), EntryMasternodeType::Regular) => (
                ProTxVersion::BasicBLS,
                MasternodeNetInfo::Legacy(*service),
                None,
            ),
            (
                MasternodeNetInfo::Legacy(service),
                EntryMasternodeType::HighPerformance {
                    platform_http_port, ..
                },
            ) => {
                let p2p_port = platform_p2p_port.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "an evonode payload requires the platform P2P port (a pre-v3 masternode \
                         list entry does not carry it)"
                            .to_string(),
                    )
                })?;
                if v24_active {
                    if network == Network::Mainnet && p2p_port != MAINNET_PLATFORM_P2P_PORT {
                        return Err(PlatformWalletError::InvalidParameter(format!(
                            "platform P2P port {p2p_port} is not the mainnet evonode port \
                             {MAINNET_PLATFORM_P2P_PORT}"
                        )));
                    }
                    let net_info = legacy_evonode_net_info(*service, p2p_port, *platform_http_port);
                    require_core_accepts_converted_net_info(&net_info)?;
                    (
                        ProTxVersion::ExtAddr,
                        MasternodeNetInfo::Extended(net_info),
                        None,
                    )
                } else {
                    (
                        ProTxVersion::BasicBLS,
                        MasternodeNetInfo::Legacy(*service),
                        Some((p2p_port, *platform_http_port)),
                    )
                }
            }
        };
    let (scalar_p2p_port, scalar_http_port) = scalar_platform_ports.unzip();

    Ok(ProviderUpdateServicePayload {
        version: version as u16,
        mn_type: Some(mn_type as u16),
        pro_tx_hash: Txid::from_byte_array(entry.pro_reg_tx_hash.to_byte_array()),
        service_address,
        script_payout,
        inputs_hash: InputsHash::all_zeros(),
        platform_node_id,
        platform_p2p_port: scalar_p2p_port,
        platform_http_port: scalar_http_port,
        payload_sig: BLSSignature::from([0u8; 96]),
    })
}

fn nothing_to_reassert() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "the masternode list entry has no service address this wallet can re-assert; set its \
         addresses with Dash Core's `protx update_service` or `update_service_evo` first"
            .to_string(),
    )
}

/// A version-3 evonode's address map is re-asserted as is, so a platform
/// P2P port the caller gives must be one the map already lists; any other
/// would be silently dropped.
fn require_listed_platform_p2p_port(
    net_info: &ExtNetInfo,
    port: u16,
) -> Result<(), PlatformWalletError> {
    let listed: Vec<u16> = net_info
        .purposes
        .iter()
        .filter(|(purpose, _)| *purpose == NetInfoPurpose::PlatformP2P)
        .flat_map(|(_, entries)| entries)
        .filter_map(|entry| match entry {
            NetInfoEntry::Service { port, .. } | NetInfoEntry::Domain { port, .. } => Some(*port),
            NetInfoEntry::Invalid => None,
        })
        .collect();
    if listed.contains(&port) {
        return Ok(());
    }
    Err(PlatformWalletError::InvalidParameter(format!(
        "platform P2P port {port} does not match this evonode's on-chain platform P2P ports \
         {listed:?}; its registered endpoints are re-asserted as they are, so give an on-chain \
         port or none"
    )))
}

/// Dash Core v24 refuses a version-3 address map (`ExtNetInfo::Validate`)
/// with `bad-protx-netinfo-port` for port 0 and for every port `IsBadPort`
/// lists, except 443 for Platform HTTPS, and with
/// `bad-protx-dup-netinfo-entry` when it lists one address twice;
/// rust-dashcore's [`ExtNetInfo::validate_ports_and_duplicates`] applies
/// those rules. Pre-v3 entries were never held to them, so a legacy evonode
/// can carry such a port, and its conversion gives all its services the
/// same IP, so two services on one port repeat an address. The conversion
/// is refused here before anything is built rather than broadcast to a
/// network that never confirms it.
fn require_core_accepts_converted_net_info(
    net_info: &ExtNetInfo,
) -> Result<(), PlatformWalletError> {
    let Err(error) = net_info.validate_ports_and_duplicates() else {
        return Ok(());
    };
    let ports: Vec<(NetInfoPurpose, u16)> = net_info
        .purposes
        .iter()
        .flat_map(|(purpose, entries)| {
            entries
                .iter()
                .filter_map(|entry| Some((*purpose, entry.port()?)))
        })
        .collect();
    match error {
        ExtNetInfoError::BadPort(port) => {
            if let Some((purpose, _)) = ports.iter().find(|(_, listed)| *listed == port) {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "Dash Core v24 refuses {purpose:?} port {port}, which this update would write \
                     into the evonode's version-3 address map: ports 0 to 1023 (except 443 for \
                     Platform HTTPS) and some well-known service ports are refused there; move \
                     the service to another port and register it with Dash Core's `protx \
                     update_service_evo`"
                )));
            }
        }
        ExtNetInfoError::Duplicate => {
            for (index, (purpose, port)) in ports.iter().enumerate() {
                if let Some((other, _)) = ports[..index].iter().find(|(_, other)| other == port) {
                    return Err(PlatformWalletError::InvalidParameter(format!(
                        "{other:?} and {purpose:?} would both use port {port}, and Dash Core v24 \
                         refuses a version-3 address map that lists the same address twice; give \
                         each service its own port"
                    )));
                }
            }
        }
        _ => {}
    }
    Err(PlatformWalletError::InvalidParameter(format!(
        "Dash Core v24 refuses the version-3 address map this update would write into the \
         evonode ({error}); register its addresses with Dash Core's `protx update_service_evo`"
    )))
}

fn legacy_evonode_net_info(
    service: SocketAddr,
    platform_p2p_port: u16,
    platform_http_port: u16,
) -> ExtNetInfo {
    let ip = service.ip();
    ExtNetInfo {
        version: 1,
        purposes: vec![
            (
                NetInfoPurpose::CoreP2P,
                vec![service_entry(ip, service.port())],
            ),
            (
                NetInfoPurpose::PlatformP2P,
                vec![service_entry(ip, platform_p2p_port)],
            ),
            (
                NetInfoPurpose::PlatformHttps,
                vec![service_entry(ip, platform_http_port)],
            ),
        ],
    }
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

pub(crate) fn update_service_builder(
    placeholder: ProviderUpdateServicePayload,
    operator_secret: Zeroizing<[u8; 32]>,
) -> Result<TransactionBuilder, PlatformWalletError> {
    Ok(TransactionBuilder::new()
        .add_op_return(&[])
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?
        .set_special_payload(TransactionPayload::ProviderUpdateServicePayloadType(
            placeholder,
        ))
        .set_payload_finalizer(move |unsigned| {
            finalize_update_service_payload(unsigned, &operator_secret)
        }))
}

pub(crate) fn finalize_update_service_payload(
    unsigned: &Transaction,
    operator_secret: &[u8; 32],
) -> Result<TransactionPayload, BuilderError> {
    if unsigned.output.is_empty() {
        return Err(BuilderError::InvalidData(
            "the assembled ProUpServTx has no outputs, which the network refuses".into(),
        ));
    }
    let Some(TransactionPayload::ProviderUpdateServicePayloadType(placeholder)) =
        &unsigned.special_transaction_payload
    else {
        return Err(BuilderError::InvalidData(
            "the ProUpServTx placeholder payload is missing from the assembled transaction".into(),
        ));
    };
    let mut finalized = placeholder.clone();
    finalized.inputs_hash = unsigned.hash_inputs();
    let mut engine = sha256d::Hash::engine();
    finalized
        .base_payload_data_encode(&mut engine)
        .map_err(|e| {
            BuilderError::InvalidData(format!("the ProUpServTx payload cannot be encoded: {e}"))
        })?;
    let sign_hash =
        SpecialTransactionPayloadHash::from_raw_hash(sha256d::Hash::from_engine(engine));

    let secret = BlsSecretKey::from_be_bytes(operator_secret).ok_or_else(|| {
        BuilderError::SigningFailed("the operator key is not a valid BLS secret".into())
    })?;
    let signature = secret
        .sign(sign_hash.as_byte_array())
        .map_err(|e| BuilderError::SigningFailed(format!("BLS payload signing failed: {e}")))?;
    let signature_bytes = signature.to_bytes();
    finalized.payload_sig = BLSSignature::from(signature_bytes);
    Ok(TransactionPayload::ProviderUpdateServicePayloadType(
        finalized,
    ))
}

pub(crate) async fn build_sign_update_service<B, S>(
    core: &CoreWallet<B>,
    placeholder: ProviderUpdateServicePayload,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError>
where
    B: TransactionBroadcaster + ?Sized,
    S: TransactionSigner + ?Sized + Sync,
{
    let builder = update_service_builder(placeholder, operator_secret)?;
    core.finalize_transaction(builder, &SEND_FUNDING_SOURCES, 0, signer)
        .await
}

fn display_hex(pro_tx_hash: &[u8; 32]) -> String {
    let mut display = *pro_tx_hash;
    display.reverse();
    hex::encode(display)
}

#[cfg(test)]
mod tests;
