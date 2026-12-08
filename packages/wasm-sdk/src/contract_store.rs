//! Persist fetched data contracts per network, so the next SDK instance seeds
//! its trusted-context cache from the page's storage instead of fetching the
//! same contracts again on every load.
//!
//! An app's first paint needs its contracts before its first proved document
//! query can be built or verified. Fetching them is one round trip per load
//! (or one batched request), typically 0.7 to 1.3 s ahead of any page data.
//! Contracts are versioned and change rarely, so the fetched bytes are kept
//! under `dash-sdk.contracts.<network>` as one JSON map of contract id to
//! `{version, bytes}` and seeded back in `WasmSdkBuilder::build`.
//!
//! Staleness fails closed: a document stamped with a `$contractVersion` above
//! the retained contract's version drops that entry (see
//! `WasmSdk::drop_stale_contract`), and explicit cache removals remove the
//! stored entry too. An entry this build cannot deserialize is skipped.
//!
//! Persisted for mainnet and testnet only, like the protocol version: devnets
//! are re-cut and a contract id (a hash of owner and nonce) can outlive the
//! chain that minted it; regtest is local.
//!
//! An SDK with a verified quorum context keeps its contracts apart, under
//! `dash-sdk.contracts.<network>.verified`: a contract a trusted session saved
//! was proved with quorum keys the quorum service vouched for, and seeding a
//! verified context with it would bring that trust back in.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::data_contract::full_validation_is_built_in;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::{DataContract, Identifier};
use serde::{Deserialize, Serialize};

use crate::browser_storage;

const KEY_PREFIX: &str = "dash-sdk.contracts.";

/// Entries per network. Well above what an app configures; guards the
/// storage quota against a runaway caller.
const MAX_ENTRIES: usize = 100;

#[derive(Serialize, Deserialize)]
struct StoredContract {
    /// The contract's own version, mirrored for storage inspection. Freshness
    /// comparisons use the decoded body because this field can differ from it.
    version: u32,
    /// Platform-serialized contract bytes, base64.
    bytes: String,
    /// The protocol version the bytes were written at. They are whole at that version, and
    /// nothing in them names it: read at another, the same bytes build a contract by that
    /// version's rules. Absent from a row an earlier release wrote.
    #[serde(default, rename = "protocolVersion")]
    protocol_version: Option<u32>,
}

impl StoredContract {
    /// The contract, when this build reads it and the row was written at `platform_version`.
    /// A row written at another protocol version, or by a release that did not record one, is
    /// no contract of this SDK's: it is skipped like one that does not decode, and the
    /// contract is fetched again.
    fn decode(&self, platform_version: &PlatformVersion) -> Option<DataContract> {
        if self.protocol_version != Some(platform_version.protocol_version) {
            return None;
        }
        let bytes = BASE64.decode(&self.bytes).ok()?;
        // A contract this SDK stored itself: checked wherever this build of dpp makes the
        // check, and loaded as stored where it does not (protocol versions 1 to 14)
        DataContract::versioned_deserialize_trusted(
            &bytes,
            full_validation_is_built_in(platform_version),
            platform_version,
        )
        .ok()
    }
}

type StoredContracts = BTreeMap<String, StoredContract>;

/// Which store contracts go to: one per network for SDKs that take quorum
/// keys on trust, and a separate one per network for SDKs with a verified
/// quorum context. Every storage operation names its slot, so a caller cannot
/// reach the trusted store by passing a bare network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    network: Network,
    verified: bool,
}

impl Slot {
    /// The store of SDKs that take quorum keys on trust: those with a
    /// trusted context, or none.
    pub(crate) fn trusted(network: Network) -> Self {
        Self {
            network,
            verified: false,
        }
    }

    /// The store of SDKs with a verified quorum context, whose contracts were
    /// proved with quorum keys the SDK proved itself.
    pub(crate) fn verified(network: Network) -> Self {
        Self {
            network,
            verified: true,
        }
    }
}

/// The storage key for a slot, or `None` for networks that are not persisted.
pub(crate) fn storage_key(slot: Slot) -> Option<String> {
    let Slot { network, verified } = slot;
    let network = match network {
        Network::Mainnet => "mainnet",
        Network::Testnet => "testnet",
        Network::Devnet | Network::Regtest => return None,
    };
    let suffix = if verified { ".verified" } else { "" };
    Some(format!("{KEY_PREFIX}{network}{suffix}"))
}

fn read(key: &str) -> StoredContracts {
    browser_storage::get_item(key)
        .and_then(|raw| serde_json::from_str::<StoredContracts>(&raw).ok())
        .unwrap_or_default()
}

fn write(key: &str, contracts: &StoredContracts) {
    if let Ok(raw) = serde_json::to_string(contracts) {
        browser_storage::set_item(key, &raw);
    }
}

/// Every persisted contract for `network` this build can deserialize, in id
/// order. Entries that fail to decode are skipped, not returned.
pub(crate) fn load_all(slot: Slot, platform_version: &PlatformVersion) -> Vec<DataContract> {
    let Some(key) = storage_key(slot) else {
        return Vec::new();
    };
    read(&key)
        .into_values()
        .filter_map(|stored| stored.decode(platform_version))
        .collect()
}

/// Persist `contract` for `network`, replacing any entry under its id.
/// Silent when the network is not persisted, the contract does not
/// serialize whole, or the map is full.
///
/// The bytes are the contract's whole bytes at `platform_version`
/// (`DataContract::serialize_whole_to_bytes`): a contract this SDK's version
/// cannot carry whole, as one a network at a later version served can be, is
/// not persisted, so the next load fetches it again instead of seeding the
/// cache with a reduced contract. The row it would have replaced is removed
/// with it: left in place, the next load would seed the cache with the
/// revision this one supersedes.
pub(crate) fn store(slot: Slot, contract: &DataContract, platform_version: &PlatformVersion) {
    store_internal(slot, contract, false, platform_version);
}

/// Persist only a strictly newer version; equal versions keep the stored body.
pub(crate) fn store_if_newer(
    slot: Slot,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) {
    store_internal(slot, contract, true, platform_version);
}

fn store_internal(
    slot: Slot,
    contract: &DataContract,
    only_if_newer: bool,
    platform_version: &PlatformVersion,
) {
    let Some(key) = storage_key(slot) else {
        return;
    };
    let Ok(bytes) = contract.serialize_whole_to_bytes(platform_version) else {
        // Not persisted, and neither is the row it supersedes
        if only_if_newer {
            remove_if_older(slot, &contract.id(), contract.version(), platform_version);
        } else {
            remove(slot, &contract.id());
        }
        return;
    };
    let id = contract.id().to_string(Encoding::Base58);
    let mut contracts = read(&key);
    if only_if_newer
        && contracts
            .get(&id)
            .and_then(|stored| stored.decode(platform_version))
            .is_some_and(|stored| {
                stored.id() == contract.id() && stored.version() >= contract.version()
            })
    {
        return;
    }
    if !contracts.contains_key(&id) {
        // A row no load at this protocol version reads makes room before a contract is
        // turned away, one row for one contract: first a row that records no version,
        // which no SDK reads, then a row of another version, which an SDK at that version
        // still reads
        let current = Some(platform_version.protocol_version);
        while contracts.len() >= MAX_ENTRIES {
            let unread = |recorded: bool| {
                contracts
                    .iter()
                    .find(|(_, row)| {
                        row.protocol_version != current
                            && row.protocol_version.is_some() == recorded
                    })
                    .map(|(id, _)| id.clone())
            };
            let Some(making_room) = unread(false).or_else(|| unread(true)) else {
                return;
            };
            contracts.remove(&making_room);
        }
    }
    contracts.insert(
        id,
        StoredContract {
            version: contract.version(),
            bytes: BASE64.encode(bytes),
            protocol_version: Some(platform_version.protocol_version),
        },
    );
    write(&key, &contracts);
}

/// Remove the entry for `id`, if any.
pub(crate) fn remove(slot: Slot, id: &Identifier) {
    let Some(key) = storage_key(slot) else {
        return;
    };
    let mut contracts = read(&key);
    if contracts.remove(&id.to_string(Encoding::Base58)).is_some() {
        write(&key, &contracts);
    }
}

/// Remove a row unless its decoded same-ID body covers the observed version.
pub(crate) fn remove_if_older(
    slot: Slot,
    id: &Identifier,
    observed_version: u32,
    platform_version: &PlatformVersion,
) {
    let Some(key) = storage_key(slot) else {
        return;
    };
    let mut contracts = read(&key);
    let encoded_id = id.to_string(Encoding::Base58);
    if contracts
        .get(&encoded_id)
        .and_then(|stored| stored.decode(platform_version))
        .is_some_and(|stored| stored.id() == *id && stored.version() >= observed_version)
    {
        return;
    }
    if contracts.remove(&encoded_id).is_some() {
        write(&key, &contracts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_provider::WasmTrustedContext;
    use crate::sdk::WasmSdk;
    use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dash_sdk::dpp::document::DocumentV0;
    use dash_sdk::dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dash_sdk::platform::Document;
    use dash_sdk::SdkBuilder;

    fn contract(id_byte: u8, version: u32) -> DataContract {
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("DPNS fixture");
        contract.set_id(Identifier::new([id_byte; 32]));
        contract.set_version(version);
        contract
    }

    #[test]
    fn only_public_networks_are_persisted() {
        assert!(storage_key(Slot::trusted(Network::Mainnet)).is_some());
        assert!(storage_key(Slot::trusted(Network::Testnet)).is_some());
        assert!(storage_key(Slot::trusted(Network::Devnet)).is_none());
        assert!(storage_key(Slot::trusted(Network::Regtest)).is_none());
        store(
            Slot::trusted(Network::Devnet),
            &contract(1, 1),
            PlatformVersion::latest(),
        );
        assert!(load_all(Slot::trusted(Network::Devnet), PlatformVersion::latest()).is_empty());
    }

    /// Contracts an SDK with a verified context caches never mix with the ones
    /// other SDKs saved, in either direction.
    #[test]
    fn should_keep_verified_contracts_apart() {
        let pv = PlatformVersion::latest();
        let verified = Slot::verified(Network::Testnet);
        assert_eq!(
            storage_key(verified).as_deref(),
            Some("dash-sdk.contracts.testnet.verified")
        );
        assert_eq!(storage_key(Slot::verified(Network::Devnet)), None);

        store(Slot::trusted(Network::Testnet), &contract(0x31, 1), pv);
        store(verified, &contract(0x32, 1), pv);

        let ids =
            |slot: Slot| -> Vec<Identifier> { load_all(slot, pv).iter().map(|c| c.id()).collect() };
        assert_eq!(ids(verified), vec![Identifier::new([0x32; 32])]);
        assert_eq!(
            ids(Slot::trusted(Network::Testnet)),
            vec![Identifier::new([0x31; 32])]
        );
    }

    #[test]
    fn store_load_replace_and_remove_round_trip() {
        let pv = PlatformVersion::latest();
        assert!(load_all(Slot::trusted(Network::Testnet), pv).is_empty());

        store(Slot::trusted(Network::Testnet), &contract(0x11, 1), pv);
        store(Slot::trusted(Network::Testnet), &contract(0x22, 3), pv);
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(loaded.len(), 2);
        assert!(loaded
            .iter()
            .any(|c| c.id() == Identifier::new([0x11; 32]) && c.version() == 1));
        assert!(loaded
            .iter()
            .any(|c| c.id() == Identifier::new([0x22; 32]) && c.version() == 3));

        // A newer fetch of the same id replaces the entry.
        store(Slot::trusted(Network::Testnet), &contract(0x11, 2), pv);
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(loaded.len(), 2);
        assert!(loaded
            .iter()
            .any(|c| c.id() == Identifier::new([0x11; 32]) && c.version() == 2));

        remove(
            Slot::trusted(Network::Testnet),
            &Identifier::new([0x11; 32]),
        );
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id(), Identifier::new([0x22; 32]));
    }

    /// A contract this SDK's protocol version cannot carry whole is not persisted, and the
    /// row of the revision it supersedes goes with it: left there, the next load would seed
    /// the cache with the older revision, which a query on a document type the newer one
    /// added is then refused against, before anything is fetched.
    #[test]
    fn should_remove_the_superseded_row_when_a_newer_contract_does_not_save_whole() {
        let version_8 = PlatformVersion::get(8).expect("protocol version 8");
        let id = Identifier::new([0x71; 32]);
        let revision = |built_at: &PlatformVersion, version: u32| {
            let mut contract = load_system_data_contract(SystemDataContract::DPNS, built_at)
                .expect("DPNS fixture");
            contract.set_id(id);
            contract.set_version(version);
            contract
        };
        let slot = Slot::trusted(Network::Testnet);
        // Built at the latest version, it sizes integer properties, which the config of
        // protocol version 8 has no field for
        let newer = revision(PlatformVersion::latest(), 2);
        assert!(newer.serialize_whole_to_bytes(version_8).is_err());

        for store_newer in [store, store_if_newer] {
            store(slot, &revision(version_8, 1), version_8);
            assert_eq!(load_all(slot, version_8).len(), 1);

            store_newer(slot, &newer, version_8);
            assert!(
                load_all(slot, version_8).is_empty(),
                "the superseded revision is not seeded back"
            );
        }

        // A row that already covers the revision observed is kept by the conditional store
        let mut older = revision(PlatformVersion::latest(), 1);
        older.set_version(1);
        store(slot, &revision(version_8, 3), version_8);
        store_if_newer(slot, &older, version_8);
        assert_eq!(load_all(slot, version_8)[0].version(), 3);
    }

    /// A row is read only at the protocol version it was written at: its bytes are whole
    /// there, and the same bytes read at another version are built by that version's rules.
    /// A row an earlier release wrote names no version, and is skipped too.
    #[test]
    fn should_skip_a_row_written_at_another_protocol_version() {
        let latest = PlatformVersion::latest();
        let earlier = PlatformVersion::get(latest.protocol_version - 1).expect("the version");
        let slot = Slot::trusted(Network::Testnet);

        store(slot, &contract(0x72, 1), latest);
        assert_eq!(load_all(slot, latest).len(), 1);
        assert!(load_all(slot, earlier).is_empty());

        // Stored again at the other version, it replaces the row it could not read
        store_if_newer(slot, &contract(0x72, 1), earlier);
        assert_eq!(load_all(slot, earlier).len(), 1);
        assert!(load_all(slot, latest).is_empty());

        let key = storage_key(slot).expect("persisted testnet");
        let mut contracts = read(&key);
        for row in contracts.values_mut() {
            row.protocol_version = None;
        }
        write(&key, &contracts);
        assert!(load_all(slot, earlier).is_empty());
    }

    /// A store full of rows this SDK does not read, written at another protocol version or
    /// by an earlier release, does not turn a new contract away: one such row makes room for
    /// one contract, a row that records no version before a row an SDK at another version
    /// still reads.
    #[test]
    fn should_make_room_among_rows_of_another_protocol_version_when_full() {
        let latest = PlatformVersion::latest();
        let slot = Slot::trusted(Network::Testnet);
        let key = storage_key(slot).expect("persisted testnet");
        let rows_of_another_version: StoredContracts = (0..MAX_ENTRIES)
            .map(|index| {
                (
                    format!("row{index}"),
                    StoredContract {
                        version: 1,
                        bytes: BASE64.encode(b"of another version"),
                        protocol_version: (index % 2 == 0).then_some(latest.protocol_version - 1),
                    },
                )
            })
            .collect();
        write(&key, &rows_of_another_version);
        assert!(load_all(slot, latest).is_empty());

        let rows_recording = |recorded: Option<u32>| {
            read(&key)
                .values()
                .filter(|row| row.protocol_version == recorded)
                .count()
        };
        let another_version = Some(latest.protocol_version - 1);
        assert_eq!(rows_recording(None), MAX_ENTRIES / 2);
        assert_eq!(rows_recording(another_version), MAX_ENTRIES / 2);

        store(slot, &contract(0x73, 1), latest);

        assert_eq!(load_all(slot, latest).len(), 1);
        assert_eq!(read(&key).len(), MAX_ENTRIES);
        // One row made room, and it is one no SDK reads
        assert_eq!(rows_recording(None), MAX_ENTRIES / 2 - 1);
        assert_eq!(rows_recording(another_version), MAX_ENTRIES / 2);

        // With no such row left, a row of the other version makes room
        let mut contracts = read(&key);
        contracts.retain(|_, row| row.protocol_version.is_some());
        let made_up = MAX_ENTRIES - contracts.len();
        contracts.extend((0..made_up).map(|index| {
            (
                format!("more{index}"),
                StoredContract {
                    version: 1,
                    bytes: BASE64.encode(b"of another version"),
                    protocol_version: another_version,
                },
            )
        }));
        write(&key, &contracts);
        assert_eq!(rows_recording(another_version), MAX_ENTRIES - 1);

        store(slot, &contract(0x74, 1), latest);

        assert_eq!(load_all(slot, latest).len(), 2);
        assert_eq!(read(&key).len(), MAX_ENTRIES);
        assert_eq!(rows_recording(another_version), MAX_ENTRIES - 2);
    }

    #[test]
    fn undecodable_entries_are_skipped_and_garbage_is_ignored() {
        let pv = PlatformVersion::latest();
        let key = storage_key(Slot::trusted(Network::Testnet)).expect("testnet is persisted");

        browser_storage::set_item(&key, "not json");
        assert!(load_all(Slot::trusted(Network::Testnet), pv).is_empty());
        // A garbage store does not block new entries.
        store(Slot::trusted(Network::Testnet), &contract(0x33, 1), pv);
        assert_eq!(load_all(Slot::trusted(Network::Testnet), pv).len(), 1);

        // One bad entry next to a good one: only the good one comes back.
        let mut contracts = read(&key);
        contracts.insert(
            Identifier::new([0x44; 32]).to_string(Encoding::Base58),
            StoredContract {
                version: 1,
                bytes: BASE64.encode(b"not a contract"),
                protocol_version: Some(PlatformVersion::latest().protocol_version),
            },
        );
        write(&key, &contracts);
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id(), Identifier::new([0x33; 32]));
    }

    #[test]
    fn a_full_map_refuses_new_ids_but_still_replaces_known_ones() {
        let pv = PlatformVersion::latest();
        for i in 0..MAX_ENTRIES {
            store(Slot::trusted(Network::Mainnet), &contract(i as u8, 1), pv);
        }
        assert_eq!(
            load_all(Slot::trusted(Network::Mainnet), pv).len(),
            MAX_ENTRIES
        );
        store(Slot::trusted(Network::Mainnet), &contract(0xFF, 1), pv);
        assert_eq!(
            load_all(Slot::trusted(Network::Mainnet), pv).len(),
            MAX_ENTRIES,
            "an unknown id must not grow a full map"
        );
        store(Slot::trusted(Network::Mainnet), &contract(0, 7), pv);
        assert!(
            load_all(Slot::trusted(Network::Mainnet), pv)
                .iter()
                .any(|c| c.id() == Identifier::new([0; 32]) && c.version() == 7),
            "a known id must still be replaced"
        );
    }

    fn stored_body_with_metadata(id_byte: u8, body: &DataContract, version: u32) {
        let key = storage_key(Slot::trusted(Network::Testnet)).expect("persisted testnet");
        let bytes = body
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("fixture body");
        write(
            &key,
            &BTreeMap::from([(
                Identifier::new([id_byte; 32]).to_string(Encoding::Base58),
                StoredContract {
                    version,
                    bytes: BASE64.encode(bytes),
                    protocol_version: Some(PlatformVersion::latest().protocol_version),
                },
            )]),
        );
    }

    #[test]
    fn should_replace_older_body_despite_inflated_auxiliary_version() {
        let pv = PlatformVersion::latest();
        stored_body_with_metadata(0x51, &contract(0x51, 1), 99);
        store_if_newer(Slot::trusted(Network::Testnet), &contract(0x51, 2), pv);
        assert_eq!(
            load_all(Slot::trusted(Network::Testnet), pv)[0].version(),
            2
        );
    }

    #[test]
    fn should_keep_newer_body_despite_deflated_auxiliary_version() {
        let pv = PlatformVersion::latest();
        stored_body_with_metadata(0x52, &contract(0x52, 3), 1);
        store_if_newer(Slot::trusted(Network::Testnet), &contract(0x52, 2), pv);
        assert_eq!(
            load_all(Slot::trusted(Network::Testnet), pv)[0].version(),
            3
        );
    }

    #[test]
    fn should_replace_undecodable_body_despite_inflated_auxiliary_version() {
        let pv = PlatformVersion::latest();
        let key = storage_key(Slot::trusted(Network::Testnet)).expect("persisted testnet");
        write(
            &key,
            &BTreeMap::from([(
                Identifier::new([0x53; 32]).to_string(Encoding::Base58),
                StoredContract {
                    version: 99,
                    bytes: BASE64.encode(b"not a contract"),
                    protocol_version: Some(PlatformVersion::latest().protocol_version),
                },
            )]),
        );
        store_if_newer(Slot::trusted(Network::Testnet), &contract(0x53, 2), pv);
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(
            loaded.len(),
            1,
            "invalid stored bytes cannot suppress a valid insertion"
        );
        assert_eq!(loaded[0].version(), 2);
    }

    #[test]
    fn should_replace_body_for_different_id_despite_newer_version() {
        let pv = PlatformVersion::latest();
        stored_body_with_metadata(0x54, &contract(0x55, 99), 99);
        store_if_newer(Slot::trusted(Network::Testnet), &contract(0x54, 2), pv);
        let loaded = load_all(Slot::trusted(Network::Testnet), pv);
        assert_eq!(loaded[0].id(), Identifier::new([0x54; 32]));
        assert_eq!(loaded[0].version(), 2);
    }

    fn observe_newer_document(id_byte: u8) {
        let sdk = WasmSdk::new_for_testing(
            SdkBuilder::new_mock()
                .with_version(PlatformVersion::latest())
                .with_network(Network::Testnet)
                .build()
                .expect("cache SDK"),
            Some(WasmTrustedContext::for_testing(vec![])),
        );
        let stamped = Document::V0(DocumentV0 {
            contract_version: Some(2),
            ..Default::default()
        });
        assert!(sdk.drop_stale_contract(&contract(id_byte, 1), [&stamped]));
    }

    #[test]
    fn should_remove_stale_body_despite_inflated_auxiliary_version() {
        stored_body_with_metadata(0x61, &contract(0x61, 1), 99);
        observe_newer_document(0x61);
        assert!(load_all(Slot::trusted(Network::Testnet), PlatformVersion::latest()).is_empty());
    }

    #[test]
    fn should_preserve_current_body_despite_deflated_auxiliary_version_on_stale_query() {
        stored_body_with_metadata(0x62, &contract(0x62, 3), 1);
        observe_newer_document(0x62);
        assert_eq!(
            load_all(Slot::trusted(Network::Testnet), PlatformVersion::latest())
                .first()
                .expect("a newer decoded body must survive despite deflated metadata")
                .version(),
            3
        );
    }

    #[test]
    fn should_remove_wrong_id_body_despite_newer_version_on_stale_query() {
        stored_body_with_metadata(0x63, &contract(0x64, 99), 99);
        observe_newer_document(0x63);
        let key = storage_key(Slot::trusted(Network::Testnet)).expect("persisted testnet");
        assert!(!read(&key).contains_key(&Identifier::new([0x63; 32]).to_string(Encoding::Base58)));
    }

    #[test]
    fn should_remove_undecodable_body_despite_newer_version_on_stale_query() {
        let key = storage_key(Slot::trusted(Network::Testnet)).expect("persisted testnet");
        let id = Identifier::new([0x65; 32]).to_string(Encoding::Base58);
        write(
            &key,
            &BTreeMap::from([(
                id.clone(),
                StoredContract {
                    version: 99,
                    bytes: BASE64.encode(b"not a contract"),
                    protocol_version: Some(PlatformVersion::latest().protocol_version),
                },
            )]),
        );
        observe_newer_document(0x65);
        assert!(!read(&key).contains_key(&id));
    }
}
