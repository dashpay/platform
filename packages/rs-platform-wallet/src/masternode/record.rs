//! Masternode records: the wallet-side model of a masternode / evonode.
//!
//! [`aggregate_masternodes`] folds a wallet's retained provider special
//! transactions (ProRegTx / ProUpServTx / ProUpRegTx / ProUpRevTx) into one
//! [`MasternodeRecord`] per proTxHash, resolving the displayed
//! [`MasternodeStatus`] against the deterministic masternode list through an
//! injected [`ListMembership`] lookup. Everything here is pure and
//! host-agnostic; the FFI crates only marshal the results.

use std::net::IpAddr;

use dashcore::blockdata::transaction::special_transaction::provider_registration::MasternodePayoutShare;
use dashcore::sml::masternode_list_entry::net_info::{Bip155Network, NetInfoEntry, NetInfoPurpose};
use dashcore::sml::masternode_list_entry::MasternodeNetInfo;

/// Fixed-size hash copies. `Txid` / `PubkeyHash` are exactly 32 / 20
/// bytes, so `copy_from_slice` on `as_ref()` is length-exact and cannot
/// panic — the same pattern `tx_record_to_ffi`'s txid copy relies on.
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

/// Render a ProUpServTx service address as `"ip:port"`, collapsing an
/// IPv4-mapped IPv6 address to V4 so a normal masternode renders as
/// `"1.2.3.4:port"`. A native IPv6 address is bracketed,
/// `"[2001:db8::1]:port"`, as a ProRegTx's address renders.
pub fn provider_ip_port(address: std::net::SocketAddr) -> String {
    std::net::SocketAddr::new(address.ip().to_canonical(), address.port()).to_string()
}

/// The script a ProRegTx / ProUpRegTx pays the owner reward to. Before
/// version 3 it is `script_payout`. From version 3 `script_payout` is empty
/// and a payout list replaces it: a list with one entry names the script,
/// while a list that splits the reward names no single one, as for the
/// TRANSFER key of Platform's masternode owner identity. `None` when the
/// payload names no single, non-empty script.
pub(crate) fn owner_payout_script<'a>(
    script_payout: &'a dashcore::ScriptBuf,
    payouts: Option<&'a [MasternodePayoutShare]>,
) -> Option<&'a dashcore::ScriptBuf> {
    if !script_payout.is_empty() {
        return Some(script_payout);
    }
    match payouts {
        Some([share]) if !share.script_payout.is_empty() => Some(&share.script_payout),
        _ => None,
    }
}

/// The platform HTTP port of a ProRegTx / ProUpServTx: the payload's own
/// field before version 3, and from version 3 the port of a `PlatformHttps`
/// entry of its extended address map. Hosts reach the node's DAPI at the
/// service address's IP with this port, so only an entry at that IP counts:
/// one at another IP or a domain gives `None` rather than a wrong endpoint.
/// An IPv4-mapped IPv6 address is the same IP as the IPv4 address it maps.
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
    https.iter().find_map(|entry| match entry {
        NetInfoEntry::Service {
            network,
            addr,
            port,
        } => {
            let ip = match network {
                Bip155Network::Ipv4 => IpAddr::from(<[u8; 4]>::try_from(addr.as_slice()).ok()?),
                Bip155Network::Ipv6 => IpAddr::from(<[u8; 16]>::try_from(addr.as_slice()).ok()?),
                _ => return None,
            };
            (ip.to_canonical() == service_ip).then_some(*port)
        }
        _ => None,
    })
}

/// Provider (masternode) special-transaction payload fields lifted for
/// host UIs. All optional / gated — only a ProRegTx or ProUpServTx
/// populates them. The single seam where the DIP-3 payload is decoded;
/// the FFI layers only marshal the flat results.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct ProviderPayloadFields {
    /// Service endpoint as `"ip:port"`; `None` for a version-3 payload
    /// that advertises no IPv4/IPv6 address.
    pub service_address: Option<String>,
    /// ProUpServTx registration linkage. `None` for ProRegTx (its own
    /// txid is the proTxHash).
    pub pro_tx_hash: Option<[u8; 32]>,
    /// ProRegTx collateral outpoint (`txid` wire bytes, `vout`).
    pub collateral: Option<([u8; 32], u32)>,
    /// ProRegTx owner / voting key hashes (hash160, 20 bytes).
    pub owner_key_hash: Option<[u8; 20]>,
    pub voting_key_hash: Option<[u8; 20]>,
}

/// Extract provider-registration (ProRegTx) / provider-update-service
/// (ProUpServTx) payload fields from a transaction for display. Returns
/// all-`None` for any other transaction. Pure; the only allocation is
/// the returned service-address `String`. A version-3 payload's service
/// address is the primary routable IPv4/IPv6 entry of its extended address
/// map, `None` when it advertises none.
pub fn provider_payload_fields(tx: &dashcore::Transaction) -> ProviderPayloadFields {
    use dashcore::transaction::TransactionPayload;

    match &tx.special_transaction_payload {
        Some(TransactionPayload::ProviderRegistrationPayloadType(p)) => ProviderPayloadFields {
            service_address: p
                .service_address
                .primary_service_address()
                .map(|address| address.to_string()),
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

/// Membership of a proTxHash in the current deterministic masternode
/// list (DML), the authoritative status source. Injected into
/// [`aggregate_masternodes`] as a closure so the aggregation stays
/// source-agnostic and unit-testable without a live SPV engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMembership {
    /// In the DML and valid / enabled.
    ValidEntry,
    /// In the DML but flagged invalid (PoSe-banned / `is_valid == false`).
    InvalidEntry,
    /// Not in the DML (collateral spent / revoked / expired).
    Absent,
    /// The DML isn't available yet (SPV not running / masternode sync
    /// incomplete) — status is indeterminate.
    ListUnavailable,
}

/// Displayed masternode status, derived from [`ListMembership`]. The
/// `u8` discriminant is the FFI wire value; `Unknown` (DML unavailable)
/// tells the persist layer to KEEP the previously stored status rather
/// than overwrite it.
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
        match self {
            Self::Active => 0,
            Self::Inactive => 1,
            Self::Retired => 2,
            Self::Unknown => 3,
        }
    }
}

/// One masternode as the wallet layer knows it: the aggregate of a
/// wallet's provider special transactions grouped by proTxHash
/// (`source == Wallet`). Pure/testable output of
/// [`aggregate_masternodes`]; the FFI layers flatten it into their wire
/// entry (`MasternodeEntryFFI`) and own nothing but the encoding.
#[derive(Default, Debug, Clone)]
pub struct MasternodeRecord {
    /// proTxHash (32 wire bytes). For a ProRegTx this is its own txid;
    /// updates / revocations link to it via their `pro_tx_hash`.
    pub pro_tx_hash: [u8; 32],
    /// Whether a ProRegTx for this proTxHash was in the input set.
    pub has_registration: bool,
    /// Core height of the ProRegTx (0 when unseen) — the stable
    /// registration-order sort key.
    pub registration_height: u32,
    /// Latest known service endpoint `"ip:port"` (latest-height update
    /// wins; seeded by the ProRegTx address).
    pub service_address: Option<String>,
    /// Platform HTTP (DAPI gRPC) port from the same ProRegTx / ProUpServTx
    /// that set `service_address` — evonodes only, `None` for a regular
    /// masternode or a pre-v19 payload without platform fields. With the
    /// service IP this addresses the node's DAPI (`https://<ip>:<port>`).
    pub platform_http_port: Option<u16>,
    /// Height that set `service_address` / `platform_http_port` (drives
    /// latest-wins).
    pub(crate) service_height: u32,
    /// evonode / HPMN flag from the ProRegTx `masternode_type`.
    pub is_evonode: bool,
    /// Owner key hash (hash160) from the ProRegTx.
    pub owner_key_hash: Option<[u8; 20]>,
    /// Voting key hash (hash160) — follows the latest ProRegTx / ProUpReg.
    pub voting_key_hash: Option<[u8; 20]>,
    /// Height that set `voting_key_hash` (drives latest-wins).
    pub(crate) voting_height: u32,
    /// Operator BLS public key (48 bytes) — follows the latest ProRegTx /
    /// ProUpReg.
    pub operator_public_key: Option<[u8; 48]>,
    pub(crate) operator_height: u32,
    /// Platform node id (SHA256[..20] Tenderdash, #884, 20 bytes) for evonodes — follows the
    /// latest ProRegTx / ProUpServ.
    pub platform_node_id: Option<[u8; 20]>,
    pub(crate) platform_node_height: u32,
    /// Payout script (raw bytes) — follows the latest ProRegTx / ProUpReg
    /// (owner payout); `None` while the latest one names no single payout
    /// script (see `owner_payout_script`). Encoded to a base58 address by
    /// `masternode_entry_ffi` where the network is available.
    pub payout_script: Option<Vec<u8>>,
    pub(crate) payout_height: u32,
    /// Collateral outpoint (`txid` wire bytes, `vout`) from the ProRegTx.
    pub collateral: Option<([u8; 32], u32)>,
    /// A ProUpRevTx was seen ⇒ the masternode was revoked ("previously
    /// had"). `revocation_reason` keeps the latest reason for reference.
    pub revoked: bool,
    pub revocation_reason: u16,
    /// Count of provider txs seen for this proTxHash.
    pub tx_count: u32,
    /// 1-based index WITHIN this masternode's type, in registration order —
    /// evonodes and regular masternodes each get their own sequence
    /// ("Evonode 1, 2, …" / "Masternode 1, 2, …"). `orderIndex` remains the
    /// cross-type stable sort key.
    pub type_index: u32,
    /// Status against the current DML (authoritative). `Unknown` when the
    /// DML isn't available. Note: this is NOT `revoked`-derived — a
    /// ProUpRevTx merely tends to make the node `Absent` (⇒ `Retired`);
    /// the DML is the source of truth. `revoked` / `revocation_reason`
    /// are retained as separate data.
    pub status: MasternodeStatus,
    /// Where this record came from — see [`MasternodeSource`].
    pub source: MasternodeSource,
    /// Stable cross-type position in the caller's sorted record list
    /// (the "Masternode N" ordering key); assigned by the lister, 0 from
    /// [`aggregate_masternodes`] alone.
    pub order_index: u32,
    /// Derive-and-compare ownership of the operator BLS key: the wallet's
    /// `ProviderOperatorKeys` index whose public key (modern or legacy
    /// serialization) equals `operator_public_key`. `None` when not in the
    /// wallet or unresolved.
    pub operator_key_index: Option<u32>,
    /// Derive-and-compare ownership of the platform node key: the wallet's
    /// `ProviderPlatformKeys` index whose Tenderdash node id equals
    /// `platform_node_id`. `None` when not in the wallet or unresolved.
    pub platform_key_index: Option<u32>,
    /// Host-facing display label. Only tracked records carry one; wallet
    /// aggregation always leaves it `None`.
    pub label: Option<String>,
    /// Whether the platform-node ownership check was actually *possible*:
    /// `true` when the wallet's derived platform-node index had entries to
    /// compare against, `false` when it was empty / unavailable (no platform
    /// pool, or a seedless restore before the persisted key batch rehydrated
    /// it). Lets a persister distinguish a definitive
    /// `platform_key_index == None` (checked, not ours) from "couldn't check
    /// yet", so it never clobbers stale ownership.
    pub platform_ownership_checked: bool,
}

/// Provenance of a [`MasternodeRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MasternodeSource {
    /// Aggregated from a wallet's own retained provider transactions —
    /// the masternode is registered with (some of) that wallet's keys.
    #[default]
    Wallet,
    /// Deliberately tracked by the user, independent of every wallet
    /// (see [`super::tracked`]).
    Tracked,
}

impl MasternodeSource {
    /// FFI wire value: 0 wallet, 1 tracked.
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Wallet => 0,
            Self::Tracked => 1,
        }
    }
}

/// Aggregate a wallet's provider special transactions into masternode
/// entities, grouped by proTxHash. Each input is `(core_height, tx)`;
/// height drives latest-wins for the mutable fields (service address,
/// voting key), so callers may feed records in any order. Non-provider
/// txs are ignored.
///
/// Output is sorted by registration height then proTxHash for stable
/// "Masternode N" numbering; entities seen only via an update
/// (registration not in the input set — e.g. the ProRegTx was evicted or
/// isn't ours) sort last.
///
/// Status is resolved against the DML via the injected `list_lookup`
/// closure (`proTxHash -> ListMembership`), keeping this function free of
/// any live SPV dependency so tests can stub the lookup.
///
/// Pure — no I/O; allocation is limited to the aggregate strings. The
/// record source (which txs to feed) is the caller's concern (see the
/// query fn), which is why this is decoupled and unit-testable.
pub fn aggregate_masternodes<'a, F>(
    txs: impl Iterator<Item = (u32, u32, &'a dashcore::Transaction)>,
    list_lookup: F,
) -> Vec<MasternodeRecord>
where
    F: Fn(&[u8; 32]) -> ListMembership,
{
    use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderMasternodeType;
    use dashcore::transaction::TransactionPayload;

    // Each input item is `(height, in_block_position, tx)`. Core's
    // `RebuildListFromBlock` applies same-block provider updates in
    // `block.vtx` order, so the per-field latest-wins below must resolve
    // ties by `(height, position)`, not by the arbitrary txid order the
    // caller's `BTreeMap<Txid, _>` dedup produces. Process ascending
    // `(height, position)` so the block-latest write for each field lands
    // last and wins under the `>= *_height` guards. Stable so equal keys
    // keep their incoming order.
    //
    // The position is stamped onto `BlockInfo` during block processing
    // (rust-dashcore#891) and round-tripped through persistence; legacy
    // rows confirmed before the field existed come back as 0 and fall
    // back to feed order among themselves.
    let mut ordered: Vec<(u32, u32, &'a dashcore::Transaction)> = txs.collect();
    ordered.sort_by_key(|(height, position, _)| (*height, *position));

    let mut order: Vec<[u8; 32]> = Vec::new();
    let mut by_hash: std::collections::HashMap<[u8; 32], MasternodeRecord> =
        std::collections::HashMap::new();

    for (height, _position, tx) in ordered {
        // proTxHash key: a ProRegTx's own txid, else the update's link.
        let key = match &tx.special_transaction_payload {
            Some(TransactionPayload::ProviderRegistrationPayloadType(_)) => {
                provider_hash_to_32(tx.txid().as_ref())
            }
            Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) => {
                provider_hash_to_32(p.pro_tx_hash.as_ref())
            }
            Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(p)) => {
                provider_hash_to_32(p.pro_tx_hash.as_ref())
            }
            Some(TransactionPayload::ProviderUpdateRevocationPayloadType(p)) => {
                provider_hash_to_32(p.pro_tx_hash.as_ref())
            }
            _ => continue,
        };

        let agg = by_hash.entry(key).or_insert_with(|| {
            order.push(key);
            MasternodeRecord {
                pro_tx_hash: key,
                ..Default::default()
            }
        });
        agg.tx_count = agg.tx_count.saturating_add(1);

        match &tx.special_transaction_payload {
            Some(TransactionPayload::ProviderRegistrationPayloadType(p)) => {
                agg.has_registration = true;
                agg.registration_height = height;
                agg.is_evonode = p.masternode_type == ProviderMasternodeType::HighPerformance;
                agg.owner_key_hash = Some(provider_hash_to_20(p.owner_key_hash.as_ref()));
                agg.collateral = Some((
                    provider_hash_to_32(p.collateral_outpoint.txid.as_ref()),
                    p.collateral_outpoint.vout,
                ));
                // Registration seeds the service address and voting key;
                // treat both as updates observed at this height.
                if agg.service_address.is_none() || height >= agg.service_height {
                    agg.service_address = p
                        .service_address
                        .primary_service_address()
                        .map(|address| address.to_string());
                    agg.platform_http_port =
                        platform_http_port(&p.service_address, p.platform_http_port);
                    agg.service_height = height;
                }
                if agg.voting_key_hash.is_none() || height >= agg.voting_height {
                    agg.voting_key_hash = Some(provider_hash_to_20(p.voting_key_hash.as_ref()));
                    agg.voting_height = height;
                }
                if agg.operator_public_key.is_none() || height >= agg.operator_height {
                    let bls: &[u8; 48] = p.operator_public_key.as_ref();
                    agg.operator_public_key = Some(*bls);
                    agg.operator_height = height;
                }
                if agg.platform_node_id.is_none() || height >= agg.platform_node_height {
                    // Evonode IDs use canonical Tenderdash bytes in the ownership index.
                    if let Some(node_id) = p.platform_node_id {
                        agg.platform_node_id = Some(node_id.to_byte_array());
                        agg.platform_node_height = height;
                    }
                }
                if agg.payout_script.is_none() || height >= agg.payout_height {
                    agg.payout_script = owner_payout_script(&p.script_payout, p.payouts.as_deref())
                        .map(|script| script.as_bytes().to_vec());
                    agg.payout_height = height;
                }
            }
            Some(TransactionPayload::ProviderUpdateServicePayloadType(p)) => {
                if agg.service_address.is_none() || height >= agg.service_height {
                    agg.service_address = p
                        .service_address
                        .primary_service_address()
                        .map(provider_ip_port);
                    agg.platform_http_port =
                        platform_http_port(&p.service_address, p.platform_http_port);
                    agg.service_height = height;
                }
                if let Some(node_id) = p.platform_node_id {
                    if agg.platform_node_id.is_none() || height >= agg.platform_node_height {
                        agg.platform_node_id = Some(node_id.to_byte_array());
                        agg.platform_node_height = height;
                    }
                }
            }
            Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(p)) => {
                if agg.voting_key_hash.is_none() || height >= agg.voting_height {
                    agg.voting_key_hash = Some(provider_hash_to_20(p.voting_key_hash.as_ref()));
                    agg.voting_height = height;
                }
                if agg.operator_public_key.is_none() || height >= agg.operator_height {
                    let bls: &[u8; 48] = p.operator_public_key.as_ref();
                    agg.operator_public_key = Some(*bls);
                    agg.operator_height = height;
                }
                if agg.payout_script.is_none() || height >= agg.payout_height {
                    agg.payout_script = owner_payout_script(&p.script_payout, p.payouts.as_deref())
                        .map(|script| script.as_bytes().to_vec());
                    agg.payout_height = height;
                }
            }
            Some(TransactionPayload::ProviderUpdateRevocationPayloadType(p)) => {
                agg.revoked = true;
                agg.revocation_reason = p.reason;
            }
            _ => {}
        }
    }

    let mut result: Vec<MasternodeRecord> = order
        .into_iter()
        .filter_map(|k| by_hash.remove(&k))
        .collect();
    // Stable registration-order numbering: registered masternodes by
    // ascending registration height then proTxHash; update-only entities
    // (no ProRegTx seen) sort last via a MAX height sentinel.
    result.sort_by(|a, b| {
        let ha = if a.has_registration {
            a.registration_height
        } else {
            u32::MAX
        };
        let hb = if b.has_registration {
            b.registration_height
        } else {
            u32::MAX
        };
        ha.cmp(&hb).then_with(|| a.pro_tx_hash.cmp(&b.pro_tx_hash))
    });

    // Resolve authoritative status against the DML and assign per-type
    // numbering (separate Evonode / Masternode sequences), both in the
    // stable registration order established above.
    let mut evonode_n: u32 = 0;
    let mut masternode_n: u32 = 0;
    for agg in result.iter_mut() {
        agg.status = MasternodeStatus::from_membership(list_lookup(&agg.pro_tx_hash));
        if agg.is_evonode {
            evonode_n += 1;
            agg.type_index = evonode_n;
        } else {
            masternode_n += 1;
            agg.type_index = masternode_n;
        }
    }
    result
}

/// Provider transactions mined by Dash Core v24 (see the README next to the
/// files), shared by the masternode tests.
#[cfg(test)]
pub(crate) mod core_v24_vectors {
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
    /// Moves the owner payout of the one-payout registration to another
    /// address.
    pub(crate) const PRO_UP_REG_TX: (&str, &str) = (
        include_str!("../../tests/vectors/core_v24_devnet/pro_up_reg_tx_v3.hex"),
        "16b69f49a4aba21954e199efe7209478763133f7c473fab6668d5d2b79e55775",
    );

    /// Decode a vector, checking it hashes to the txid Core reported.
    pub(crate) fn decode((hex, txid): (&str, &str)) -> dashcore::Transaction {
        let bytes = hex::decode(hex.trim()).expect("vector is hex");
        let tx: dashcore::Transaction =
            dashcore::consensus::encode::deserialize(&bytes).expect("Core v24 transaction decodes");
        assert_eq!(tx.txid(), dashcore::Txid::from_str(txid).expect("txid"));
        tx
    }

    /// The one-payout registration as an evonode whose extended addresses
    /// carry the platform ports, as the version-3 ProUpServTx's do.
    pub(crate) fn evonode_registration() -> dashcore::Transaction {
        use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderMasternodeType;
        use dashcore::transaction::TransactionPayload;

        let Some(TransactionPayload::ProviderUpdateServicePayloadType(update)) =
            decode(EVO_PRO_UP_SERV_TX).special_transaction_payload
        else {
            panic!("ProUpServTx");
        };
        let mut registration = decode(PRO_REG_TX_ONE_PAYOUT);
        if let Some(TransactionPayload::ProviderRegistrationPayloadType(p)) =
            &mut registration.special_transaction_payload
        {
            p.masternode_type = ProviderMasternodeType::HighPerformance;
            p.service_address = update.service_address;
        }
        registration
    }

    /// The Devnet address `script` pays.
    pub(crate) fn devnet_address(script: &[u8]) -> String {
        dashcore::Address::from_script(
            &dashcore::ScriptBuf::from_bytes(script.to_vec()),
            dashcore::Network::Devnet,
        )
        .expect("standard script")
        .to_string()
    }
}

#[cfg(test)]
mod tests;
