//! Masternode / evonode wallet-side aggregation model ([`MasternodeRecord`]).

use super::list::socket_address;
use dashcore::blockdata::transaction::special_transaction::provider_registration::{
    MasternodePayoutShare, ProviderMasternodeType,
};
use dashcore::sml::masternode_list_entry::net_info::NetInfoPurpose;
use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
use dashcore::transaction::TransactionPayload;
use dashcore::{PlatformNodeId, ScriptBuf, Transaction};
use std::collections::HashMap;
use std::net::SocketAddr;

pub(crate) fn provider_hash_to_32(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(bytes);
    out
}

pub(crate) fn provider_hash_to_20(bytes: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(bytes);
    out
}

/// Format a service `SocketAddr` as `"ip:port"`, canonicalizing IPv4-mapped IPv6 to IPv4.
pub fn provider_ip_port(address: SocketAddr) -> String {
    SocketAddr::new(address.ip().to_canonical(), address.port()).to_string()
}

/// Owner payout script from a ProRegTx / ProUpRegTx: `script_payout` pre-v3, or the lone
/// non-empty share in `payouts` for v3 (`None` when split or empty).
pub(crate) fn owner_payout_script<'a>(
    script_payout: &'a ScriptBuf,
    payouts: Option<&'a [MasternodePayoutShare]>,
) -> Option<&'a ScriptBuf> {
    if !script_payout.is_empty() {
        return Some(script_payout);
    }
    match payouts {
        Some([share]) if !share.script_payout.is_empty() => Some(&share.script_payout),
        _ => None,
    }
}

/// Platform HTTP port of a ProRegTx / ProUpServTx: the scalar field pre-v3, or the v3
/// `PlatformHttps` entry at the service address's canonical IP.
pub(crate) fn platform_http_port(
    service_address: &MasternodeNetInfo,
    platform_http_port: Option<u16>,
) -> Option<u16> {
    let MasternodeNetInfo::Extended(net_info) = service_address else {
        return platform_http_port;
    };
    let service_ip = service_address
        .primary_service_address()?
        .ip()
        .to_canonical();
    let (_, https) = net_info
        .purposes
        .iter()
        .find(|(purpose, _)| *purpose == NetInfoPurpose::PlatformHttps)?;
    https.iter().find_map(|entry| {
        let address = socket_address(entry)?;
        (address.ip().to_canonical() == service_ip).then_some(address.port())
    })
}

/// Provider special-transaction payload fields lifted for host UIs.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct ProviderPayloadFields {
    pub service_address: Option<String>,
    pub pro_tx_hash: Option<[u8; 32]>,
    pub collateral: Option<([u8; 32], u32)>,
    pub owner_key_hash: Option<[u8; 20]>,
    pub voting_key_hash: Option<[u8; 20]>,
}

/// Extract ProRegTx / ProUpServTx payload fields for display; all-`None` for other txs.
pub fn provider_payload_fields(tx: &Transaction) -> ProviderPayloadFields {
    match &tx.special_transaction_payload {
        Some(TransactionPayload::ProviderRegistrationPayloadType(p)) => ProviderPayloadFields {
            service_address: p
                .service_address
                .primary_service_address()
                .map(|a| a.to_string()),
            pro_tx_hash: None,
            collateral: Some((
                provider_hash_to_32(p.collateral_outpoint.txid.as_ref()),
                p.collateral_outpoint.vout,
            )),
            owner_key_hash: Some(provider_hash_to_20(p.owner_key_hash.as_ref())),
            voting_key_hash: Some(provider_hash_to_20(p.voting_key_hash.as_ref())),
        },
        Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) => ProviderPayloadFields {
            service_address: p
                .service_address
                .primary_service_address()
                .map(provider_ip_port),
            pro_tx_hash: Some(provider_hash_to_32(p.pro_tx_hash.as_ref())),
            ..Default::default()
        },
        _ => ProviderPayloadFields::default(),
    }
}

/// Membership of a proTxHash in the current deterministic masternode list (DML).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMembership {
    ValidEntry,
    InvalidEntry,
    Absent,
    ListUnavailable,
}

/// Displayed masternode status derived from [`ListMembership`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MasternodeStatus {
    Active,
    Inactive,
    Retired,
    #[default]
    Unknown,
}

impl MasternodeStatus {
    pub fn from_membership(membership: ListMembership) -> Self {
        match membership {
            ListMembership::ValidEntry => Self::Active,
            ListMembership::InvalidEntry => Self::Inactive,
            ListMembership::Absent => Self::Retired,
            ListMembership::ListUnavailable => Self::Unknown,
        }
    }
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Aggregated wallet-side record for one masternode / evonode.
#[derive(Default, Debug, Clone)]
pub struct MasternodeRecord {
    pub pro_tx_hash: [u8; 32],
    pub has_registration: bool,
    pub registration_height: u32,
    pub service_address: Option<String>,
    pub platform_http_port: Option<u16>,
    pub(crate) service_height: u32,
    pub is_evonode: bool,
    pub owner_key_hash: Option<[u8; 20]>,
    pub voting_key_hash: Option<[u8; 20]>,
    pub(crate) voting_height: u32,
    pub operator_public_key: Option<[u8; 48]>,
    pub(crate) operator_height: u32,
    pub platform_node_id: Option<[u8; 20]>,
    pub(crate) platform_node_height: u32,
    pub payout_script: Option<Vec<u8>>,
    pub(crate) payout_height: u32,
    pub collateral: Option<([u8; 32], u32)>,
    pub revoked: bool,
    pub revocation_reason: u16,
    pub tx_count: u32,
    pub type_index: u32,
    pub status: MasternodeStatus,
    pub source: MasternodeSource,
    pub order_index: u32,
    pub operator_key_index: Option<u32>,
    pub platform_key_index: Option<u32>,
    pub label: Option<String>,
    pub platform_ownership_checked: bool,
}

/// Provenance of a [`MasternodeRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MasternodeSource {
    #[default]
    Wallet,
    Tracked,
}

impl MasternodeSource {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}
fn update_latest<T>(slot: &mut Option<T>, slot_height: &mut u32, height: u32, value: Option<T>) {
    if slot.is_none() || height >= *slot_height {
        *slot = value;
        *slot_height = height;
    }
}
fn apply_service_fields(
    agg: &mut MasternodeRecord,
    height: u32,
    sa: &MasternodeNetInfo,
    http_port: Option<u16>,
    node_id: Option<PlatformNodeId>,
    canonicalize: bool,
) {
    if agg.service_address.is_none() || height >= agg.service_height {
        agg.service_address = sa.primary_service_address().map(|a| {
            if canonicalize {
                provider_ip_port(a)
            } else {
                a.to_string()
            }
        });
        agg.platform_http_port = platform_http_port(sa, http_port);
        agg.service_height = height;
    }
    if let Some(id) = node_id {
        update_latest(
            &mut agg.platform_node_id,
            &mut agg.platform_node_height,
            height,
            Some(id.to_byte_array()),
        );
    }
}
fn apply_registrar_fields(
    agg: &mut MasternodeRecord,
    height: u32,
    voting: &[u8],
    op_pk: &[u8; 48],
    payout: &ScriptBuf,
    payouts: Option<&[MasternodePayoutShare]>,
) {
    update_latest(
        &mut agg.voting_key_hash,
        &mut agg.voting_height,
        height,
        Some(provider_hash_to_20(voting)),
    );
    update_latest(
        &mut agg.operator_public_key,
        &mut agg.operator_height,
        height,
        Some(*op_pk),
    );
    let ps = owner_payout_script(payout, payouts).map(|s| s.as_bytes().to_vec());
    update_latest(&mut agg.payout_script, &mut agg.payout_height, height, ps);
}

/// Fold provider special transactions `(height, in_block_position, tx)` into one
/// [`MasternodeRecord`] per proTxHash, sorted by registration height then proTxHash.
fn entry_for<'m>(
    order: &mut Vec<[u8; 32]>,
    map: &'m mut HashMap<[u8; 32], MasternodeRecord>,
    key: [u8; 32],
) -> &'m mut MasternodeRecord {
    let agg = map.entry(key).or_insert_with(|| {
        order.push(key);
        MasternodeRecord {
            pro_tx_hash: key,
            ..Default::default()
        }
    });
    agg.tx_count = agg.tx_count.saturating_add(1);
    agg
}

pub fn aggregate_masternodes<'a, F>(
    txs: impl Iterator<Item = (u32, u32, &'a Transaction)>,
    list_lookup: F,
) -> Vec<MasternodeRecord>
where
    F: Fn(&[u8; 32]) -> ListMembership,
{
    let mut ordered: Vec<_> = txs.collect();
    ordered.sort_by_key(|(h, pos, _)| (*h, *pos));
    let (mut order, mut by_hash) = (Vec::new(), HashMap::<[u8; 32], MasternodeRecord>::new());
    for (h, _, tx) in ordered {
        match &tx.special_transaction_payload {
            Some(TransactionPayload::ProviderRegistrationPayloadType(p)) => {
                let agg = entry_for(
                    &mut order,
                    &mut by_hash,
                    provider_hash_to_32(tx.txid().as_ref()),
                );
                agg.has_registration = true;
                agg.registration_height = h;
                agg.is_evonode = p.masternode_type == ProviderMasternodeType::HighPerformance;
                agg.owner_key_hash = Some(provider_hash_to_20(p.owner_key_hash.as_ref()));
                let col_tx = provider_hash_to_32(p.collateral_outpoint.txid.as_ref());
                agg.collateral = Some((col_tx, p.collateral_outpoint.vout));
                apply_service_fields(
                    agg,
                    h,
                    &p.service_address,
                    p.platform_http_port,
                    p.platform_node_id,
                    false,
                );
                apply_registrar_fields(
                    agg,
                    h,
                    p.voting_key_hash.as_ref(),
                    p.operator_public_key.as_ref(),
                    &p.script_payout,
                    p.payouts.as_deref(),
                );
            }
            Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) => {
                let k = provider_hash_to_32(p.pro_tx_hash.as_ref());
                let agg = entry_for(&mut order, &mut by_hash, k);
                apply_service_fields(
                    agg,
                    h,
                    &p.service_address,
                    p.platform_http_port,
                    p.platform_node_id,
                    true,
                );
            }
            Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(p)) => {
                let k = provider_hash_to_32(p.pro_tx_hash.as_ref());
                let agg = entry_for(&mut order, &mut by_hash, k);
                apply_registrar_fields(
                    agg,
                    h,
                    p.voting_key_hash.as_ref(),
                    p.operator_public_key.as_ref(),
                    &p.script_payout,
                    p.payouts.as_deref(),
                );
            }
            Some(TransactionPayload::ProviderUpdateRevocationPayloadType(p)) => {
                let k = provider_hash_to_32(p.pro_tx_hash.as_ref());
                let agg = entry_for(&mut order, &mut by_hash, k);
                agg.revoked = true;
                agg.revocation_reason = p.reason;
            }
            _ => {}
        }
    }
    let mut result: Vec<_> = order
        .into_iter()
        .filter_map(|k| by_hash.remove(&k))
        .collect();
    result.sort_by_key(|r| {
        let h = if r.has_registration {
            r.registration_height
        } else {
            u32::MAX
        };
        (h, r.pro_tx_hash)
    });
    let (mut evo_n, mut mn_n) = (0u32, 0u32);
    for agg in &mut result {
        agg.status = MasternodeStatus::from_membership(list_lookup(&agg.pro_tx_hash));
        let counter = if agg.is_evonode {
            &mut evo_n
        } else {
            &mut mn_n
        };
        *counter += 1;
        agg.type_index = *counter;
    }
    result
}

/// Provider transactions mined by Dash Core v24, shared across masternode tests.
#[cfg(test)]
pub(crate) mod core_v24_vectors {
    use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderMasternodeType;
    use dashcore::transaction::TransactionPayload;
    use dashcore::{Address, Network, ScriptBuf, Transaction, Txid};
    use std::str::FromStr;

    pub(crate) const PRO_REG_TX_ONE_PAYOUT: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/pro_reg_tx_v3_one_payout.hex"),
        "20814c480e94dce7f3fe3f3370ec6bacd1fdc4f446f17aa7de7886be0b5d07c2",
    );
    pub(crate) const PRO_REG_TX_TWO_PAYOUTS: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/pro_reg_tx_v3_two_payouts.hex"),
        "f7e6fad0084ae34e410a8b710e5d74c0af1b95a29c1f3ae5507bed8e08b38adb",
    );
    pub(crate) const PRO_REG_TX_P2SH_PAYOUT: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/pro_reg_tx_v3_p2sh_payout.hex"),
        "1bff9d395c2647e370202e87c80fa3942930567d217238392363cd2542fb496f",
    );
    pub(crate) const EVO_PRO_UP_SERV_TX: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/evo_pro_up_serv_tx_v3.hex"),
        "7c58d9776ef31869b8cae3f94366e9fedb914e41a5b4c26d048c12f30f5e51ac",
    );
    pub(crate) const PRO_UP_REG_TX: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/pro_up_reg_tx_v3.hex"),
        "16b69f49a4aba21954e199efe7209478763133f7c473fab6668d5d2b79e55775",
    );
    pub(crate) fn decode((hex, txid): (&str, &str)) -> Transaction {
        let bytes = hex::decode(hex.trim()).expect("vector is hex");
        let tx: Transaction =
            dashcore::consensus::encode::deserialize(&bytes).expect("Core v24 transaction decodes");
        assert_eq!(tx.txid(), Txid::from_str(txid).expect("txid"));
        tx
    }
    pub(crate) fn evonode_registration() -> Transaction {
        let Some(TransactionPayload::ProviderUpdateServicePayloadType(update)) =
            decode(EVO_PRO_UP_SERV_TX).special_transaction_payload
        else {
            panic!("ProUpServTx");
        };
        let mut reg = decode(PRO_REG_TX_ONE_PAYOUT);
        if let Some(TransactionPayload::ProviderRegistrationPayloadType(p)) =
            &mut reg.special_transaction_payload
        {
            p.masternode_type = ProviderMasternodeType::HighPerformance;
            p.service_address = update.service_address;
        }
        reg
    }
    pub(crate) fn devnet_address(script: &[u8]) -> String {
        Address::from_script(&ScriptBuf::from_bytes(script.to_vec()), Network::Devnet)
            .expect("standard script")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_fixtures::{decode_tx_hex, LEGACY_PROREG_HEX, LEGACY_PROUPSERV_HEX};
    use super::core_v24_vectors::*;
    use super::{ListMembership as LM, MasternodeStatus as St, *};
    use dashcore::blockdata::transaction::special_transaction::provider_update_revocation::ProviderUpdateRevocationPayload;
    use dashcore::blockdata::transaction::special_transaction::provider_update_service::ProviderUpdateServicePayload;
    use dashcore::sml::masternode_list_entry::net_info::{Bip155Network, NetInfoEntry};
    use dashcore::transaction::TransactionPayload as TP;
    use dashcore::{PubkeyHash, Txid};
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn tx_with(payload: Option<TP>) -> Transaction {
        Transaction {
            version: if payload.is_some() { 3 } else { 2 },
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: payload,
        }
    }
    fn make_upserv(
        pro_tx_hash: Txid,
        version: u16,
        mn_type: Option<u16>,
        port: u16,
        inputs: u8,
        ports: Option<(u16, u16)>,
    ) -> Transaction {
        let (p2p, http) = ports.unzip();
        tx_with(Some(TP::ProviderUpdateServicePayloadType(
            ProviderUpdateServicePayload {
                version,
                mn_type,
                pro_tx_hash,
                service_address: MasternodeNetInfo::Legacy(SocketAddr::new(
                    Ipv6Addr::from(42u128.to_le_bytes()).into(),
                    port,
                )),
                script_payout: ScriptBuf::new(),
                inputs_hash: [inputs; 32].into(),
                platform_node_id: None,
                platform_p2p_port: p2p,
                platform_http_port: http,
                payload_sig: [0u8; 96].into(),
            },
        )))
    }
    fn agg<'a>(
        txs: impl IntoIterator<Item = (u32, u32, &'a Transaction)>,
    ) -> Vec<MasternodeRecord> {
        aggregate_masternodes(txs.into_iter(), |_| LM::ListUnavailable)
    }
    fn agg_payout<'a>(
        txs: impl IntoIterator<Item = (u32, u32, &'a Transaction)>,
    ) -> Option<String> {
        agg(txs)[0].payout_script.as_deref().map(devnet_address)
    }

    #[test]
    fn should_extract_provider_payload_fields_and_format_ipv6_addresses() {
        let reg = decode_tx_hex(LEGACY_PROREG_HEX);
        let ups = decode_tx_hex(LEGACY_PROUPSERV_HEX);
        let f = provider_payload_fields(&reg);
        assert_eq!(f.service_address.as_deref(), Some("1.2.5.6:19999"));
        assert!(f.collateral.is_some() && f.pro_tx_hash.is_none());
        let ow = hex::encode(f.owner_key_hash.unwrap());
        let vt = hex::encode(f.voting_key_hash.unwrap());
        assert_eq!(ow, "3dd03f9ec192b5f275a433bfc90f468ee1a3eb4c");
        assert_eq!(vt, "d38a30fafe61575db40f05ab0a08d55119b0aad3");
        let f = provider_payload_fields(&ups);
        assert_eq!(f.service_address.as_deref(), Some("52.36.64.148:19999"));
        let pth = hex::encode(f.pro_tx_hash.unwrap());
        assert_eq!(
            pth,
            "3a72099db84b1c1158568eec863bea1b64f90eccee3304209cebe1df5e7539fd"
        );
        assert!(
            f.collateral.is_none() && f.owner_key_hash.is_none() && f.voting_key_hash.is_none()
        );
        assert_eq!(
            provider_payload_fields(&tx_with(None)),
            ProviderPayloadFields::default()
        );
        let native: SocketAddr = "[2001:db8::1]:20001".parse().unwrap();
        let (mut r6, mut u6) = (reg, ups);
        if let Some(TP::ProviderRegistrationPayloadType(p)) = &mut r6.special_transaction_payload {
            p.service_address = MasternodeNetInfo::Legacy(native);
        }
        if let Some(TP::ProviderUpdateServicePayloadType(p)) = &mut u6.special_transaction_payload {
            p.service_address = MasternodeNetInfo::Legacy(native);
        }
        for tx in [&r6, &u6] {
            let sa = provider_payload_fields(tx).service_address;
            assert_eq!(sa.as_deref(), Some("[2001:db8::1]:20001"));
        }
        let mapped_ip = Ipv4Addr::new(52, 36, 64, 148).to_ipv6_mapped().into();
        assert_eq!(
            provider_ip_port(SocketAddr::new(mapped_ip, 19999)),
            "52.36.64.148:19999"
        );
    }

    #[test]
    fn should_aggregate_registrations_updates_revocations_status_and_per_type_indices() {
        let reg = decode_tx_hex(LEGACY_PROREG_HEX);
        let ups = decode_tx_hex(LEGACY_PROUPSERV_HEX);
        let pro_tx = provider_hash_to_32(reg.txid().as_ref());
        for (m, exp) in [
            (LM::ValidEntry, St::Active),
            (LM::InvalidEntry, St::Inactive),
            (LM::Absent, St::Retired),
            (LM::ListUnavailable, St::Unknown),
        ] {
            let mns = aggregate_masternodes([(100, 0, &reg)].into_iter(), |pt| {
                assert_eq!(*pt, pro_tx);
                m
            });
            let r = &mns[0];
            assert_eq!((mns.len(), r.status), (1, exp));
            assert!(r.has_registration && !r.revoked && !r.is_evonode);
            assert!(r.operator_public_key.is_some() && r.payout_script.is_some());
            assert!(r.platform_node_id.is_none() && r.platform_http_port.is_none());
        }
        let only_up = agg([(50, 0, &ups)]);
        assert!(!only_up[0].has_registration && only_up[0].owner_key_hash.is_none());
        assert_eq!(agg([(100, 0, &reg), (200, 0, &ups)]).len(), 2);
        let rev = tx_with(Some(TP::ProviderUpdateRevocationPayloadType(
            ProviderUpdateRevocationPayload {
                version: 1,
                pro_tx_hash: reg.txid(),
                reason: 2,
                inputs_hash: [3u8; 32].into(),
                payload_sig: [0u8; 96].into(),
            },
        )));
        let mns = aggregate_masternodes([(300, 0, &rev), (100, 0, &reg)].into_iter(), |pt| {
            if *pt == pro_tx {
                LM::Absent
            } else {
                LM::ListUnavailable
            }
        });
        let r = &mns[0];
        assert_eq!(
            (mns.len(), r.revoked, r.revocation_reason, r.tx_count),
            (1, true, 2, 2)
        );
        assert_eq!(r.status, St::Retired);
        let mut evo = reg.clone();
        evo.lock_time = 4242;
        if let Some(TP::ProviderRegistrationPayloadType(p)) = &mut evo.special_transaction_payload {
            p.masternode_type = ProviderMasternodeType::HighPerformance;
            p.platform_http_port = Some(443);
        }
        let both = agg([(100, 0, &reg), (200, 0, &evo)]);
        assert_eq!(both.iter().find(|m| m.is_evonode).unwrap().type_index, 1);
        assert_eq!(both.iter().find(|m| !m.is_evonode).unwrap().type_index, 1);
        let low = make_upserv(reg.txid(), 1, None, 19000, 3, None);
        let high = make_upserv(reg.txid(), 1, None, 19999, 4, None);
        for feed in [
            [(500, 0, &low), (500, 1, &high)],
            [(500, 1, &high), (500, 0, &low)],
        ] {
            let r = &agg(feed)[0];
            assert!(r.service_address.as_deref().unwrap().ends_with(":19999"));
            assert_eq!(r.tx_count, 2);
        }
        let evo_up = make_upserv(evo.txid(), 2, Some(1), 19999, 7, Some((36656, 1443)));
        assert_eq!(agg([(100, 0, &evo)])[0].platform_http_port, Some(443));
        let updated = agg([(100, 0, &evo), (200, 0, &evo_up)]);
        assert_eq!(updated[0].platform_http_port, Some(1443));
    }

    #[test]
    fn should_handle_core_v24_v3_payouts_and_platform_https_ports() {
        for v in [
            PRO_REG_TX_ONE_PAYOUT,
            PRO_REG_TX_TWO_PAYOUTS,
            PRO_REG_TX_P2SH_PAYOUT,
        ] {
            let f = provider_payload_fields(&decode(v));
            assert!(f.service_address.is_none() && f.pro_tx_hash.is_none());
            assert!(f.collateral.is_some() && f.owner_key_hash.is_some());
            assert!(f.voting_key_hash.is_some());
        }
        let ups_v3 = decode(EVO_PRO_UP_SERV_TX);
        let sa = provider_payload_fields(&ups_v3).service_address;
        assert_eq!(sa.as_deref(), Some("68.67.122.237:20001"));
        let p_of = |v| agg_payout([(15_146, 1, &decode(v))]);
        assert_eq!(
            p_of(PRO_REG_TX_ONE_PAYOUT).as_deref(),
            Some("yQohnoFhM5avKnzVzAX79xT8uCKviaPxj4")
        );
        assert_eq!(
            p_of(PRO_REG_TX_P2SH_PAYOUT).as_deref(),
            Some("8yyRcXHGCXypDWTCNZMHUYZJJEC87GqLfK")
        );
        assert_eq!(p_of(PRO_REG_TX_TWO_PAYOUTS), None);
        let (reg_one, up_reg) = (decode(PRO_REG_TX_ONE_PAYOUT), decode(PRO_UP_REG_TX));
        let updated = Some("yT7ShTqEqPBskpTAiHzWaAggFmD4j1MCT3");
        assert_eq!(
            agg_payout([(15_146, 1, &reg_one), (15_190, 1, &up_reg)]).as_deref(),
            updated
        );
        let legacy = decode_tx_hex(LEGACY_PROREG_HEX);
        let mut leg_up = up_reg.clone();
        if let Some(TP::ProviderUpdateRegistrarPayloadType(p)) =
            &mut leg_up.special_transaction_payload
        {
            p.pro_tx_hash = legacy.txid();
        }
        assert_eq!(
            agg_payout([(100, 0, &legacy), (200, 0, &leg_up)]).as_deref(),
            updated
        );
        let Some(TP::ProviderRegistrationPayloadType(p2sh)) =
            decode(PRO_REG_TX_P2SH_PAYOUT).special_transaction_payload
        else {
            panic!()
        };
        let mut second = p2sh.payouts.unwrap()[0].clone();
        second.reward = 4_000;
        let mut split = up_reg;
        if let Some(TP::ProviderUpdateRegistrarPayloadType(p)) =
            &mut split.special_transaction_payload
        {
            let mut shares = p.payouts.clone().unwrap();
            shares[0].reward = 6_000;
            shares.push(second);
            p.payouts = Some(shares);
        }
        assert_eq!(
            agg_payout([(15_146, 1, &reg_one), (15_190, 1, &split)]),
            None
        );
        let evo_reg = evonode_registration();
        for tx in [&ups_v3, &evo_reg] {
            let r = &agg([(15_182, 1, tx)])[0];
            assert_eq!(r.service_address.as_deref(), Some("68.67.122.237:20001"));
            assert_eq!(r.platform_http_port, Some(1443));
        }
        let v3_port = |core: Vec<NetInfoEntry>, https: Vec<NetInfoEntry>| {
            let Some(TP::ProviderUpdateServicePayloadType(u)) =
                decode(EVO_PRO_UP_SERV_TX).special_transaction_payload
            else {
                panic!()
            };
            let mut sa = u.service_address;
            let MasternodeNetInfo::Extended(ni) = &mut sa else {
                panic!()
            };
            for (p, es) in &mut ni.purposes {
                match p {
                    NetInfoPurpose::CoreP2P => *es = core.clone(),
                    NetInfoPurpose::PlatformHttps => *es = https.clone(),
                    NetInfoPurpose::PlatformP2P => {}
                }
            }
            platform_http_port(&sa, None)
        };
        let svc = |network, addr, port| NetInfoEntry::Service {
            network,
            addr,
            port,
        };
        let ipv4 = |oct: [u8; 4], p| svc(Bip155Network::Ipv4, oct.to_vec(), p);
        let mapped = |oct: [u8; 4], p| {
            let a = Ipv4Addr::from(oct).to_ipv6_mapped().octets().to_vec();
            svc(Bip155Network::Ipv6, a, p)
        };
        let dom = |port| NetInfoEntry::Domain {
            host: "dapi.example.org".into(),
            port,
        };
        let ip = [68, 67, 122, 237];
        let mixed = vec![
            ipv4([10, 0, 0, 1], 441),
            dom(442),
            svc(Bip155Network::TorV3, vec![7; 32], 443),
            svc(Bip155Network::Ipv4, ip[..3].to_vec(), 444),
            svc(Bip155Network::Ipv6, ip.to_vec(), 445),
            NetInfoEntry::Invalid,
            ipv4(ip, 8443),
        ];
        for (core, https, exp) in [
            (vec![ipv4(ip, 20001)], vec![ipv4(ip, 443)], Some(443)),
            (vec![ipv4(ip, 20001)], vec![ipv4([10, 0, 0, 1], 443)], None),
            (vec![ipv4(ip, 20001)], vec![dom(443)], None),
            (vec![ipv4(ip, 20001)], vec![mapped(ip, 443)], Some(443)),
            (vec![mapped(ip, 20001)], vec![ipv4(ip, 443)], Some(443)),
            (vec![ipv4(ip, 20001)], mixed, Some(8443)),
        ] {
            assert_eq!(v3_port(core, https), exp);
        }
        let empty = ScriptBuf::new();
        let paying = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([1; 20]));
        let sh = |s: &ScriptBuf| MasternodePayoutShare {
            script_payout: s.clone(),
            reward: 10_000,
        };
        assert_eq!(owner_payout_script(&empty, None), None);
        assert_eq!(owner_payout_script(&empty, Some(&[])), None);
        assert_eq!(owner_payout_script(&empty, Some(&[sh(&empty)])), None);
        assert_eq!(
            owner_payout_script(&empty, Some(&[sh(&paying)])),
            Some(&paying)
        );
        assert_eq!(owner_payout_script(&paying, None), Some(&paying));
    }
}
