//! ProUpServTx (provider update service) orchestration.
//!
//! Revives a PoSe-banned masternode or evonode by re-asserting its current
//! service values in a ProUpServTx signed with the operator BLS key. The
//! payload commits to the funding inputs (`inputs_hash`) and each funding
//! input's ECDSA sighash covers the finished payload, so the build order is
//! fixed: select and reserve inputs → write `inputs_hash` → BLS-sign the
//! payload → ECDSA-sign the inputs → broadcast. key-wallet's
//! `TransactionBuilder::set_payload_finalizer` is the seam that makes steps
//! two and three possible between selection and input signing.
//!
//! This is deliberately revive-only: every payload field except the payout
//! script re-asserts the live masternode-list entry, and the payout script
//! follows a hard rule (see [`resolve_operator_payout_script`]) so an unban
//! can never silently clear an operator payout on-chain. The payload version
//! follows Dash Core v24's rules (see [`prepare_update_service_placeholder`]).

use dashcore::address::NetworkUnchecked;
use dashcore::blockdata::script::{Script, ScriptBuf};
use dashcore::blockdata::transaction::special_transaction::coinbase::CoinbasePayload;
use dashcore::blockdata::transaction::special_transaction::provider_registration::{
    ProviderMasternodeType, ProviderRegistrationPayload,
};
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
use dashcore::{Address as DashAddress, Network, PlatformNodeId, Transaction, Txid};
use dpp::bls::SecretKey as BlsSecretKey;
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionBuilder, TransactionSigner,
};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use zeroize::Zeroizing;

use super::list::{all_socket_addresses, MasternodeListSummary};
use super::locator::bls_public_keys;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::core::core_transaction_builder;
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
///
/// The fee is paid from `wallet`'s core funds ([`SEND_FUNDING_SOURCES`]).
/// On a definitively rejected broadcast the reserved inputs are released;
/// on an ambiguous outcome the error is
/// [`PlatformWalletError::TransactionBroadcastUnconfirmed`] and the inputs
/// stay reserved for the wallet's normal reconciliation.
pub async fn execute_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let signed =
        prepare_masternode_update_service(wallet, spv, params, operator_secret, signer).await?;
    broadcast_special_transaction_guarded(wallet.core(), &signed).await
}

/// Broadcast a prepared masternode special transaction under the wallet
/// generation's lifecycle gate. The prepare paths drop every manager lock
/// across their awaits (network fetches, the external signer), so the host
/// can remove — or re-create — the wallet between signing and this send;
/// broadcasting then would publish a dead generation's transaction, which
/// can conflict with inputs a re-created generation has since selected
/// (`dashpay/platform#4185`). The gate is held across BOTH the liveness
/// check and the send, so a teardown cannot interleave between them —
/// the same protection `core_wallet_broadcast_signed_transaction` gives
/// the prepare-then-broadcast flow. On a dead generation the transaction
/// is abandoned (generation-bound, so a logged no-op after a genuine
/// removal) and the send refused.
///
/// This is how a caller of this module's `prepare_*` functions sends what
/// they returned. `CoreWallet::broadcast_finalized_transaction` leaves the
/// generation check to its caller, so sending a kept transaction through it
/// after the wallet was re-created would skip the check.
pub async fn broadcast_special_transaction_guarded<B>(
    core: &CoreWallet<B>,
    signed: &SignedCoreTransaction,
) -> Result<Txid, PlatformWalletError>
where
    B: TransactionBroadcaster + ?Sized,
{
    let _lifecycle = core.generation_payment_guard().await;
    if !core.is_current_generation().await {
        core.abandon_transaction(signed).await;
        return Err(PlatformWalletError::WalletNotFound(
            "the wallet was removed (or re-created) while the transaction was being \
             prepared; it was NOT broadcast and its funding reservation was reconciled"
                .to_string(),
        ));
    }
    core.broadcast_finalized_transaction(signed).await
}

/// Everything [`execute_masternode_update_service`] does except the
/// broadcast: the same preflights, payload, funding, operator-BLS signature
/// and input signatures, stopping at a fully signed transaction whose inputs
/// stay reserved.
///
/// For hosts that show the ProUpServTx before sending it. The returned
/// transaction is exactly what a broadcast would put on the network, so a
/// preview built from it cannot drift from what is sent. The caller then
/// either broadcasts it ([`broadcast_special_transaction_guarded`]) or
/// abandons it (`CoreWallet::abandon_transaction`) — dropping it without
/// either strands the reservation until the TTL backstop reclaims it.
pub async fn prepare_masternode_update_service<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateServiceParams,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    // Only a list that follows the chain: the payload restates the entry's
    // own addresses, and a list restored from disk can still hold the ones
    // a later ProUpServTx replaced.
    let entries = spv
        .current_masternode_list_entries()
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

    let placeholder = entry_placeholder(
        entry,
        &entries,
        wallet.network(),
        list_shows_v24,
        params.platform_p2p_port,
        script_payout,
        spv.latest_coinbase(),
    )
    .await?;

    build_sign_update_service(wallet.core(), placeholder, operator_secret, signer).await
}

/// The placeholder that re-asserts `entry`'s own service values, for the
/// V24 state Core will check it against (see [`update_service_placeholder`]),
/// with every endpoint it ends up listing checked against the rest of the
/// masternode list. An entry's own addresses cannot collide, but converting
/// a legacy evonode to version 3 registers Platform endpoints no list has
/// held yet (see [`require_unused_endpoints`]).
async fn entry_placeholder(
    entry: &MasternodeListEntry,
    entries: &[MasternodeListEntry],
    network: Network,
    list_shows_v24: bool,
    platform_p2p_port: Option<u16>,
    script_payout: ScriptBuf,
    latest_coinbase: impl Future<Output = Option<CoinbasePayload>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let placeholder = update_service_placeholder(
        list_shows_v24,
        |v24_active| {
            prepare_update_service_placeholder(
                entry,
                network,
                v24_active,
                platform_p2p_port,
                script_payout.clone(),
            )
        },
        latest_coinbase,
    )
    .await?;
    let summaries: Vec<MasternodeListSummary> = entries
        .iter()
        .map(MasternodeListSummary::from_entry)
        .collect();
    require_unused_endpoints(&placeholder, &summaries)?;
    Ok(placeholder)
}

/// The list entry for `pro_tx_hash` (wire order) and whether the list shows
/// that the V24 hard fork is active. Version-3 entries exist only once V24
/// is active, so any one of them proves it. Their absence proves nothing:
/// Core moves an entry to version 3 only when a version-3 provider
/// transaction for it is mined, so right after activation every entry is
/// still legacy (see [`update_service_placeholder`]).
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

/// The lowest coinbase payload version Dash Core accepts while
/// DEPLOYMENT_V24 is active; before it Core refuses this version
/// (`CheckCbTx`).
const V24_COINBASE_PAYLOAD_VERSION: u16 = 4;

/// Whether Core refuses `payload` once V24 is active: an evonode service
/// update below version 3 (`bad-protx-version-disallowed`).
fn refused_after_v24(payload: &ProviderUpdateServicePayload) -> bool {
    payload.mn_type == Some(ProviderMasternodeType::HighPerformance as u16)
        && payload.version < ProTxVersion::ExtAddr as u16
}

/// The placeholder for the V24 state Core will check it against.
///
/// Once V24 is active Core refuses an evonode service update below version
/// 3, while before it Core refuses version 3, so a wrong guess fails on one
/// side of the fork. Core rejects either with a consensus error and
/// discourages every peer that relays it, and peer-to-peer broadcast reports
/// no rejection, so the version must be right before anything is sent.
///
/// `build` makes the placeholder for a given V24 state. It runs first with
/// the list's view (`list_shows_v24`), which refuses a request missing its
/// P2P port or with nothing to re-assert. A regular masternode's or a
/// version-3 entry's payload is the same on both sides of V24, so for those
/// the list's view is final.
///
/// `latest_coinbase` is awaited only when the list's view gives a payload
/// Core refuses after V24. It yields the coinbase payload of the newest
/// block a masternode list diff proved it in, as the SPV client keeps it.
/// Core requires coinbase payload version 4 or later exactly while V24 is
/// active, so such a version rebuilds the placeholder for V24 and a lower
/// one keeps it. This is what covers the stretch right after activation,
/// when every list entry is still legacy and the list alone shows nothing.
///
/// No coinbase leaves V24 unknown and fails the build with a retryable
/// [`PlatformWalletError::TransactionBuild`]. The coinbase is not checked
/// against the tip: after a restart it is the one stored before, until
/// sync proves a newer one, and right after V24 activates, until a diff
/// for a block past activation arrives, it still reads as pre-V24. The
/// version-2 payload built then is refused; a retry builds version 3.
async fn update_service_placeholder(
    list_shows_v24: bool,
    build: impl Fn(bool) -> Result<ProviderUpdateServicePayload, PlatformWalletError>,
    latest_coinbase: impl Future<Output = Option<CoinbasePayload>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let placeholder = build(list_shows_v24)?;
    if !refused_after_v24(&placeholder) {
        return Ok(placeholder);
    }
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

/// The `operatorReward` (basis points) the masternode was registered with,
/// read from its ProRegTx via DAPI Core. Fails closed when the transaction
/// cannot be fetched — the payout rule cannot be applied without it.
async fn fetch_operator_reward(
    wallet: &PlatformWallet,
    pro_tx_hash: &[u8; 32],
) -> Result<u16, PlatformWalletError> {
    let transaction = fetch_registration_transaction(wallet, pro_tx_hash).await?;
    Ok(registration_payload(&transaction)?.operator_reward)
}

/// The explicit service values a stage-two reactivation re-asserts —
/// captured from the list entry BEFORE a registrar update erased them,
/// since a ProUpRegTx that changes the operator key resets the entry's
/// service fields. For an evonode all three platform values are required;
/// for a regular masternode all must be `None`.
#[derive(Debug, Clone)]
pub struct UpdateServiceValues {
    /// Core P2P endpoint as `"ip:port"`.
    pub service_address: String,
    pub platform_node_id: Option<[u8; 20]>,
    pub platform_p2p_port: Option<u16>,
    pub platform_http_port: Option<u16>,
}

/// [`execute_masternode_update_service`] with caller-supplied service
/// values instead of copying the live list entry — the reactivation half of
/// an operator-key rotation, whose ProUpRegTx left the entry banned with
/// its service fields reset (so there is nothing to copy).
///
/// Every other preflight is unchanged: the entry must still exist, the
/// operator secret must match ITS operator key (after a rotation confirms,
/// that is the new wallet key), and the payout rule reads the ProRegTx's
/// `operatorReward`. The payload version follows Dash Core v24's rules
/// (see [`prepare_update_service_placeholder_from_values`]); an entry whose
/// version-3 address map still lists addresses is refused, which a reset
/// entry never is.
pub async fn execute_masternode_update_service_with_values<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    pro_tx_hash: [u8; 32],
    values: UpdateServiceValues,
    operator_payout_address: Option<String>,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let signed = prepare_masternode_update_service_with_values(
        wallet,
        spv,
        pro_tx_hash,
        values,
        operator_payout_address,
        operator_secret,
        signer,
    )
    .await?;
    broadcast_special_transaction_guarded(wallet.core(), &signed).await
}

/// Prepare-only sibling of
/// [`execute_masternode_update_service_with_values`]; ownership contract as
/// [`prepare_masternode_update_service`].
pub async fn prepare_masternode_update_service_with_values<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    pro_tx_hash: [u8; 32],
    values: UpdateServiceValues,
    operator_payout_address: Option<String>,
    operator_secret: Zeroizing<[u8; 32]>,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    // Only a list that follows the chain: the values replace whatever the
    // entry holds, and the V24 reading next to a list behind the chain is
    // as old as that list.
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
    let summary = MasternodeListSummary::from_entry(entry);
    validate_update_service_values(wallet.network(), &summary, &values, &summaries)?;

    let operator_reward = fetch_operator_reward(wallet, &pro_tx_hash).await?;
    let script_payout = resolve_operator_payout_script(
        operator_reward,
        operator_payout_address.as_deref(),
        wallet.network(),
    )?;

    let placeholder = values_placeholder(
        entry,
        list_shows_v24,
        &values,
        script_payout,
        &summaries,
        spv.latest_coinbase(),
    )
    .await?;

    build_sign_update_service(wallet.core(), placeholder, operator_secret, signer).await
}

/// The values placeholder for the V24 state Core will check it against
/// (see [`update_service_placeholder`]), with every endpoint it ends up
/// listing checked against the rest of the masternode list.
async fn values_placeholder(
    entry: &MasternodeListEntry,
    list_shows_v24: bool,
    values: &UpdateServiceValues,
    script_payout: ScriptBuf,
    summaries: &[MasternodeListSummary],
    latest_coinbase: impl Future<Output = Option<CoinbasePayload>>,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let placeholder = update_service_placeholder(
        list_shows_v24,
        |v24_active| {
            prepare_update_service_placeholder_from_values(
                entry,
                v24_active,
                values,
                script_payout.clone(),
            )
        },
        latest_coinbase,
    )
    .await?;
    require_unused_endpoints(&placeholder, summaries)?;
    Ok(placeholder)
}

/// Refuse a payload listing an endpoint another masternode already
/// advertises. Core's `CheckProUpServTx` checks every address a payload
/// submits, not only the Core P2P one: a version-3 evonode map also lists
/// the Platform P2P and HTTPS endpoints at the same IP, and each must be
/// unused (`bad-protx-dup-netinfo-entry`). [`validate_update_service_values`]
/// sees only the values, before the version is known, so the map that was
/// actually built is checked here, before anything is funded.
fn require_unused_endpoints(
    payload: &ProviderUpdateServicePayload,
    summaries: &[MasternodeListSummary],
) -> Result<(), PlatformWalletError> {
    let target = payload.pro_tx_hash.to_byte_array();
    let endpoints = all_socket_addresses(&payload.service_address);
    for other in summaries.iter().filter(|other| other.pro_tx_hash != target) {
        if let Some(taken) = endpoints
            .iter()
            .find(|endpoint| other.service_addresses.contains(endpoint))
        {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "{taken} is already advertised by masternode {} \
                 (`bad-protx-dup-netinfo-entry`); every address this update registers, the \
                 platform ones included, must be unused",
                display_hex(&other.pro_tx_hash)
            )));
        }
    }
    Ok(())
}

/// Build the placeholder payload from caller-supplied values. The same
/// evonode/regular gating as the entry-copy path: `mn_type` set explicitly
/// so the serializer cannot silently drop the platform triplet, all three
/// platform values required for an evonode and forbidden for a regular
/// masternode.
///
/// The version follows the same Dash Core v24 rules as
/// [`prepare_update_service_placeholder`], with the values standing in for
/// the entry's reset service fields:
/// - an entry whose version-3 address map still lists addresses is refused:
///   the values name one address, so they would replace the whole map. A
///   registrar update never leaves such an entry behind (it empties the
///   map), so this is not a reactivation;
/// - a version-3 entry with an emptied map is re-asserted at version 3,
///   with the map built from the values;
/// - a legacy evonode is written at version 3 once V24 is active
///   (`v24_active`), as Core then refuses an evonode update below it;
/// - any other legacy entry stays at version 2.
pub(crate) fn prepare_update_service_placeholder_from_values(
    entry: &MasternodeListEntry,
    v24_active: bool,
    values: &UpdateServiceValues,
    script_payout: ScriptBuf,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    let entry_is_v3 = match &entry.service_address {
        MasternodeNetInfo::Extended(net_info) if !net_info.purposes.is_empty() => {
            return Err(PlatformWalletError::InvalidParameter(
                "this masternode still advertises a version-3 address map; the supplied values \
                 name a single address and would replace the whole map, so use the plain \
                 update-service (unban) path, which re-asserts the map as it is"
                    .to_string(),
            ));
        }
        MasternodeNetInfo::Extended(_) => true,
        MasternodeNetInfo::Legacy(_) => false,
    };
    let service: SocketAddr = values.service_address.parse().map_err(|e| {
        PlatformWalletError::InvalidParameter(format!(
            "service address is not a valid ip:port: {e}"
        ))
    })?;

    let (mn_type, platform) = match &entry.mn_type {
        EntryMasternodeType::HighPerformance { .. } => {
            let (Some(node_id), Some(p2p), Some(http)) = (
                values.platform_node_id,
                values.platform_p2p_port,
                values.platform_http_port,
            ) else {
                return Err(PlatformWalletError::InvalidParameter(
                    "an evonode payload requires the platform node id, P2P port and HTTP port"
                        .to_string(),
                ));
            };
            (
                ProviderMasternodeType::HighPerformance,
                Some((PlatformNodeId::from_byte_array(node_id), p2p, http)),
            )
        }
        EntryMasternodeType::Regular => {
            if values.platform_node_id.is_some()
                || values.platform_p2p_port.is_some()
                || values.platform_http_port.is_some()
            {
                return Err(PlatformWalletError::InvalidParameter(
                    "platform values were given, but this masternode is not an evonode".to_string(),
                ));
            }
            (ProviderMasternodeType::Regular, None)
        }
    };

    // The version and the address form are chosen together, as in
    // `prepare_update_service_placeholder`.
    let (version, service_address, scalar_platform_ports) = match platform {
        Some((_, p2p, http)) if entry_is_v3 || v24_active => {
            let net_info = legacy_evonode_net_info(service, p2p, http);
            require_core_accepts_converted_net_info(&net_info)?;
            (
                ProTxVersion::ExtAddr,
                MasternodeNetInfo::Extended(net_info),
                None,
            )
        }
        Some((_, p2p, http)) => (
            ProTxVersion::BasicBLS,
            MasternodeNetInfo::Legacy(service),
            Some((p2p, http)),
        ),
        None if entry_is_v3 => {
            let net_info = ExtNetInfo {
                // The only ExtNetInfo version Core defines.
                version: 1,
                purposes: vec![(
                    NetInfoPurpose::CoreP2P,
                    vec![service_entry(service.ip(), service.port())],
                )],
            };
            require_core_accepts_converted_net_info(&net_info)?;
            (
                ProTxVersion::ExtAddr,
                MasternodeNetInfo::Extended(net_info),
                None,
            )
        }
        None => (
            ProTxVersion::BasicBLS,
            MasternodeNetInfo::Legacy(service),
            None,
        ),
    };
    let (scalar_p2p_port, scalar_http_port) = scalar_platform_ports.unzip();

    Ok(ProviderUpdateServicePayload {
        version: version as u16,
        mn_type: Some(mn_type as u16),
        pro_tx_hash: Txid::from_byte_array(entry.pro_reg_tx_hash.to_byte_array()),
        service_address,
        script_payout,
        inputs_hash: InputsHash::all_zeros(),
        platform_node_id: platform.map(|(node_id, _, _)| node_id),
        platform_p2p_port: scalar_p2p_port,
        platform_http_port: scalar_http_port,
        payload_sig: BLSSignature::from([0u8; 96]),
    })
}

/// Mainnet consensus constants from Core's chainparams. The port rules
/// below compare against the MAINNET values on every network — Core reads
/// them via `MainParams()` regardless of the active chain. rust-dashcore
/// carries the Core P2P port; it has no Platform ports.
const MAINNET_CORE_P2P_PORT: u16 = Network::Mainnet.default_p2p_port();
const MAINNET_PLATFORM_P2P_PORT: u16 = 26656;
const MAINNET_PLATFORM_HTTP_PORT: u16 = 443;

/// Core's `CNetAddr::IsRoutable` restricted to IPv4: everything except the
/// reserved ranges (RFC 1918/2544/3927/5737/6598, loopback, 0/8,
/// broadcast). Spelled out because std's `is_global` is unstable.
fn ipv4_is_routable(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let shared = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64; // RFC 6598
    let benchmarking = octets[0] == 198 && (octets[1] & 0xFE) == 18; // RFC 2544
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || octets[0] == 0
        || shared
        || benchmarking)
}

/// Refuse caller-supplied service values a version-2 ProUpServTx cannot
/// carry, before any funding or signing — mirroring the checks Core runs in
/// `MnNetInfo::ValidateService`, `CheckProviderNetworkFields` and
/// `CheckProUpServTx`'s uniqueness pass. The entry-copy (unban) path needs
/// none of this: it re-asserts the entry's own live values, which the
/// network already accepted.
///
/// The version-2 rules are applied whichever version the payload is built
/// at. They are at least as strict as the version-3 address map's, apart
/// from the ports Core refuses only there, which
/// [`prepare_update_service_placeholder_from_values`] checks on the map it
/// builds. So values accepted before V24 stay accepted after it.
///
/// Presence gating of the platform triplet (all three for an evonode, none
/// for a regular masternode) stays with the placeholder builder; this
/// validates the values that were given.
pub(crate) fn validate_update_service_values(
    network: Network,
    entry: &MasternodeListSummary,
    values: &UpdateServiceValues,
    summaries: &[MasternodeListSummary],
) -> Result<(), PlatformWalletError> {
    let service: SocketAddr = values.service_address.parse().map_err(|e| {
        PlatformWalletError::InvalidParameter(format!(
            "service address is not a valid ip:port: {e}"
        ))
    })?;

    // MnNetInfo::ValidateService: IPv4 only, a real port, routable off
    // regtest, and the port rule — the mainnet default Core P2P port on
    // mainnet, never it anywhere else.
    let IpAddr::V4(ip) = service.ip() else {
        return Err(PlatformWalletError::InvalidParameter(
            "the service address must be IPv4 — consensus accepts only IPv4 services in a \
             version-2 payload (`bad-protx-netinfo-addr-type`)"
                .to_string(),
        ));
    };
    if service.port() == 0 {
        return Err(PlatformWalletError::InvalidParameter(
            "the service port must not be 0".to_string(),
        ));
    }
    // `CNetAddr::IsValid` runs before (and independent of) the network's
    // routability requirement, so the unspecified and broadcast addresses
    // are rejected on EVERY network — the regtest exemption below covers
    // only private-but-valid addresses.
    if ip.is_unspecified() || ip.is_broadcast() {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "service address {ip} is not a valid address on any network \
             (`bad-protx-netinfo-entry`)"
        )));
    }
    if network != Network::Regtest && !ipv4_is_routable(ip) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "service address {ip} is not routable — consensus rejects reserved and private \
             ranges (`bad-protx-netinfo-addr-unroutable`)"
        )));
    }
    let on_mainnet = network == Network::Mainnet;
    if on_mainnet != (service.port() == MAINNET_CORE_P2P_PORT) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "service port {}: consensus requires port {MAINNET_CORE_P2P_PORT} on mainnet and \
             forbids it on every other network (`bad-protx-netinfo-port`)",
            service.port()
        )));
    }

    // CheckProviderNetworkFields, for whichever platform values were given.
    if let Some(node_id) = values.platform_node_id {
        if node_id == [0u8; 20] {
            return Err(PlatformWalletError::InvalidParameter(
                "the platform node id must not be all zeroes (`bad-protx-platform-nodeid`)"
                    .to_string(),
            ));
        }
    }
    for (port, name, mainnet_default) in [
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
    ] {
        let Some(port) = port else { continue };
        // Not a consensus rule off mainnet — Core's
        // `CheckProviderNetworkFields` accepts a single zero platform port
        // in a v2 payload (only BOTH zero collides in its dup-ports
        // equality) — but no node can serve on port 0, so a caller-supplied
        // zero is an input error caught before funding.
        if port == 0 {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the {name} port must not be 0"
            )));
        }
        if on_mainnet && port != mainnet_default {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the {name} port must be {mainnet_default} on mainnet, got {port}"
            )));
        }
        if port == MAINNET_CORE_P2P_PORT {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the {name} port must not be the mainnet Core P2P port \
                 ({MAINNET_CORE_P2P_PORT})"
            )));
        }
        if port == service.port() {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the {name} port must differ from the Core P2P service port \
                 (`bad-protx-platform-dup-ports`)"
            )));
        }
    }
    if let (Some(p2p), Some(http)) = (values.platform_p2p_port, values.platform_http_port) {
        if p2p == http {
            return Err(PlatformWalletError::InvalidParameter(
                "the platform P2P and HTTP ports must differ \
                 (`bad-protx-platform-dup-ports`)"
                    .to_string(),
            ));
        }
    }

    // CheckProUpServTx's uniqueness pass: the service endpoint and platform
    // node id are unique properties across the whole list — checked against
    // EVERY endpoint other entries advertise (an extended entry registers
    // each address of its endpoint map), excluding the target itself.
    for other in summaries
        .iter()
        .filter(|other| other.pro_tx_hash != entry.pro_tx_hash)
    {
        if other.service_addresses.contains(&service) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "service address {service} is already advertised by masternode {} \
                 (`bad-protx-dup-netinfo-entry`)",
                display_hex(&other.pro_tx_hash)
            )));
        }
        if let Some(node_id) = values.platform_node_id {
            if other.platform_node_id == Some(node_id) {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "the platform node id is already used by masternode {} \
                     (`bad-protx-dup-platformnodeid`)",
                    display_hex(&other.pro_tx_hash)
                )));
            }
        }
    }
    Ok(())
}

/// Fetch a transaction via DAPI Core and bind it to the txid the caller
/// asked for — the reply is unauthenticated, so nothing from it is trusted
/// until the decoded transaction hashes back to the request. A request
/// failure keeps its typed [`PlatformWalletError::Sdk`] shape so callers
/// can classify transport and retryable errors; the invalid-data shapes are
/// reserved for successful responses whose contents fail validation.
pub(crate) async fn fetch_transaction_checked(
    wallet: &PlatformWallet,
    txid_wire: &[u8; 32],
    what: &str,
) -> Result<Transaction, PlatformWalletError> {
    let display = display_hex(txid_wire);
    let fetched = wallet
        .sdk()
        .get_transaction(&display)
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!("{what} {display} was not found"))
        })?;
    let transaction = fetched.transaction;
    require_requested_transaction(&transaction, txid_wire, what)?;
    Ok(transaction)
}

/// Refuse a transaction DAPI returned that does not hash to the txid (wire
/// order) it was asked for. DAPI's get-transaction reply is not
/// authenticated, so this is what binds a reply to its request; nothing may
/// be read from the transaction before it. `what` names the transaction in
/// the refusal.
pub(crate) fn require_requested_transaction(
    transaction: &Transaction,
    txid_wire: &[u8; 32],
    what: &str,
) -> Result<(), PlatformWalletError> {
    let expected = Txid::from_byte_array(*txid_wire);
    let actual = transaction.txid();
    if actual != expected {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "DAPI returned transaction {actual} for requested {what} {expected}"
        )));
    }
    Ok(())
}

/// The masternode's full ProRegTx via DAPI Core, txid-bound. The registrar
/// update needs the whole transaction: an internal collateral is one of its
/// own outputs.
pub(crate) async fn fetch_registration_transaction(
    wallet: &PlatformWallet,
    pro_tx_hash: &[u8; 32],
) -> Result<Transaction, PlatformWalletError> {
    fetch_transaction_checked(wallet, pro_tx_hash, "registration transaction").await
}

/// The payload of a registration transaction that
/// [`fetch_registration_transaction`] returned, which has already bound it
/// to the requested proTxHash. Shared by the payout rule here and the
/// registrar update's owner-key verification — the ProRegTx is the one
/// place the immutable `keyIDOwner` lives.
pub(crate) fn registration_payload(
    transaction: &Transaction,
) -> Result<&ProviderRegistrationPayload, PlatformWalletError> {
    match &transaction.special_transaction_payload {
        Some(TransactionPayload::ProviderRegistrationPayloadType(registration)) => Ok(registration),
        _ => Err(PlatformWalletError::InvalidParameter(format!(
            "transaction {} is not a provider registration transaction",
            transaction.txid()
        ))),
    }
}

/// Consensus accepts only P2PKH and P2SH payout scripts in provider
/// transactions (`bad-protx-payee`) — anything else (a witness program,
/// say) would fund and sign a transaction the mempool refuses.
pub(crate) fn require_standard_payout_script(script: &Script) -> Result<(), PlatformWalletError> {
    if script.is_p2pkh() || script.is_p2sh() {
        Ok(())
    } else {
        Err(PlatformWalletError::InvalidParameter(
            "the payout address must be a standard P2PKH or P2SH address — consensus rejects \
             every other payout script type"
                .to_string(),
        ))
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
            payout_script_for_address(address, network, "operator payout address")
        }
    }
}

/// The payout script a provider transaction carries for `address`: the
/// address must parse, belong to `network`, and be P2PKH or P2SH (see
/// [`require_standard_payout_script`]). `what` names the address in the
/// refusal.
pub(crate) fn payout_script_for_address(
    address: &str,
    network: Network,
    what: &str,
) -> Result<ScriptBuf, PlatformWalletError> {
    let address = address
        .parse::<DashAddress<NetworkUnchecked>>()
        .map_err(|e| {
            PlatformWalletError::InvalidParameter(format!(
                "{what} is not a valid Dash address: {e}"
            ))
        })?
        .require_network(network)
        .map_err(|e| {
            PlatformWalletError::InvalidParameter(format!("{what} is for another network: {e}"))
        })?;
    let script = address.script_pubkey();
    require_standard_payout_script(&script)?;
    Ok(script)
}

/// Refuse an operator secret whose public key does not match the
/// masternode-list entry, before any network work. The entry may carry the
/// basic (v19+) or legacy serialization of the same key, so both are
/// accepted — mirroring `verify_masternode_key`.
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

/// The placeholder payload for the builder: every field final except the two
/// selection-dependent ones (`inputs_hash`, `payload_sig`), which are zeroed
/// and filled by the payload finalizer after input selection.
///
/// The version follows Dash Core v24's rules for re-asserting `entry`:
/// - a version-3 entry is re-asserted at version 3 with its address map
///   copied verbatim; a version-2 payload would replace the whole map with a
///   single address;
/// - a legacy evonode is converted to version 3 once V24 is active
///   (`v24_active`), because Core then refuses any evonode update below
///   version 3 (`bad-protx-version-disallowed`); see
///   [`legacy_evonode_net_info`]. On mainnet the conversion takes only
///   Platform P2P port 26656: Core holds a pre-v3 mainnet evonode to that
///   port, while the version-3 address map has no such rule, so another
///   port would be accepted and kept. On every network it refuses a port
///   Core refuses in the address map and a port two services would share
///   (see [`require_core_accepts_converted_net_info`]);
/// - any other legacy entry stays at version 2 (BasicBLS), which Core
///   accepts for a regular masternode on either side of V24 and for an
///   evonode before it.
pub(crate) fn prepare_update_service_placeholder(
    entry: &MasternodeListEntry,
    network: Network,
    v24_active: bool,
    platform_p2p_port: Option<u16>,
    script_payout: ScriptBuf,
) -> Result<ProviderUpdateServicePayload, PlatformWalletError> {
    // The platform fields are serialized only when mn_type is
    // HighPerformance, so the evonode/regular split must be explicit here —
    // a missing mn_type would silently drop them on the wire.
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

    // The version and the address form are chosen together: a payload
    // encodes only as version 3 with an address map, or below 3 with a
    // legacy address.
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

/// The refusal for a list entry with no address to re-assert: one
/// registered without addresses, or a version-3 entry whose address map
/// this wallet cannot read. Reviving it needs an update that names the
/// addresses.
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
        .filter_map(NetInfoEntry::port)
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
///
/// The helper's error does not name the entry it refuses. A converted map
/// holds one entry per purpose, all at the legacy IP, so the entry is found
/// by its port: the one on the refused port, or the two sharing a port.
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

/// The version-3 address map for a legacy evonode, as Dash Core's `protx
/// update_service_evo` builds it from bare platform ports: the legacy
/// address as CoreP2P, and its IP with each platform port as PlatformP2P
/// and PlatformHttps, one entry each. The purposes are in ascending order,
/// the order Core re-serializes its map in before checking the operator
/// signature; any other order would fail that check.
fn legacy_evonode_net_info(
    service: SocketAddr,
    platform_p2p_port: u16,
    platform_http_port: u16,
) -> ExtNetInfo {
    let ip = service.ip();
    ExtNetInfo {
        // The only ExtNetInfo version Core defines.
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

/// `ip:port` as an address-map entry. An IPv4-mapped IPv6 address is written
/// as the IPv4 address it maps, since Core reads the mapped form there as an
/// invalid address.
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

/// The funding builder for a ProUpServTx: the placeholder payload, the
/// finalizer that commits it to the selected inputs and signs it, and one
/// zero-value data output.
///
/// A ProUpServTx moves no value, so without that output a selection whose
/// surplus is below the dust limit (all of it booked as fee, no change
/// output) leaves the transaction with no outputs, which consensus refuses.
/// The data output is the placeholder Dash Core's own `protx
/// update_service` adds for the same reason, so the transaction always
/// carries an output; change is still returned whenever the surplus clears
/// the dust limit.
pub(crate) fn update_service_builder(
    placeholder: ProviderUpdateServicePayload,
    operator_secret: Zeroizing<[u8; 32]>,
) -> Result<TransactionBuilder, PlatformWalletError> {
    Ok(core_transaction_builder()
        .add_op_return(&[])
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?
        .set_special_payload(TransactionPayload::ProviderUpdateServicePayloadType(
            placeholder,
        ))
        .set_payload_finalizer(move |unsigned| {
            finalize_update_service_payload(unsigned, &operator_secret)
        }))
}

/// The payload finalizer: write `inputs_hash` over the selected inputs and
/// the operator-BLS `payload_sig` (basic scheme over the base payload hash,
/// modern serialization: the exact convention `verify_message_digest`
/// checks real mainnet signatures with).
///
/// Refuses a transaction without outputs, or a payload that cannot be
/// encoded, before signing anything. key-wallet releases the build's
/// reservation on any finalizer error, so the refusal leaves the selected
/// inputs spendable.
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
    // Encoding fails when the payload version and the address form
    // disagree. `base_payload_hash` panics on that, and across the FFI a
    // panic aborts the host app, so hash here and return the error.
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

/// Fund and finalize the ProUpServTx: input selection reserves the funding
/// inputs, the payload finalizer writes `inputs_hash` and the operator-BLS
/// `payload_sig`, and only then are the inputs ECDSA-signed, since their
/// sighashes cover the finished payload.
///
/// Stops at the signed transaction; the caller broadcasts or abandons it.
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

/// A wire-order transaction hash as explorers and Dash Core print it.
pub(crate) fn display_hex(pro_tx_hash: &[u8; 32]) -> String {
    Txid::from_byte_array(*pro_tx_hash).to_string()
}

#[cfg(test)]
mod tests;
