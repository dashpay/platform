//! Replays every check a network's history ran through the `jsonschema` crate, and runs it
//! again with native code in its place, reporting every input whose outcome differs.
//!
//! Protocol versions 14 and earlier check a contract's document schemas at registration, and
//! each document against its type's schema, through the `jsonschema` crate. Replacing the
//! crate keeps every block's result only if the native code gives each input the outcome the
//! crate gave it: the same verdict and the same first error code, which is what a block's
//! results hash holds (the fee does not depend on how a schema is checked). This replays each
//! contract create and update, and each document a batch creates or replaces, at the protocol
//! version of its block:
//! - once at that protocol version, which selects the crate;
//! - once with a candidate in place of the version's choices, which selects native code
//!   ([`registration_candidate`] for a contract, [`document_candidate`] for a document).
//!
//! The inputs are a network's history as the public explorer serves it, fetched by the
//! repository's `scripts/fetch_platform_history.py` into a directory with a subdirectory per
//! network
//! (`transactions.jsonl`, `protocol_versions.json`). The test is ignored, and reads the
//! directory `PLATFORM_HISTORY_CORPUS` names:
//!
//! ```text
//! PLATFORM_HISTORY_CORPUS=/path/to/corpus cargo test -p dpp --features all_features \
//!     --test legacy_schema_history -- --ignored --nocapture
//! ```
//!
//! Each contract a document names is rebuilt from the latest transition that registered or
//! updated it, without validation and at the protocol version of the document's block, as a
//! node reads it back from state, so the crate compiles the type's schema on its first
//! document, as a node's does. A system contract is loaded at that protocol version too.
//!
//! Each document is checked as a node checks it: with the properties a `generatedFrom`
//! property generates filled in, as the action transformer fills them, and judged as
//! consensus judges it. The rules of a type with `propertyConstraints` read totals and the
//! stored document from state, which the history does not hold, so such a type's documents
//! are judged as a client judges them, which skips a rule reading what it does not know, and
//! are tallied apart (`create, rules`, `replace, rules`).
#![cfg(all(
    feature = "validation",
    feature = "state-transitions",
    feature = "system_contracts",
    feature = "json-conversion"
))]

use base64::Engine;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::prelude::Revision;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use serde::Deserialize;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

/// The system contracts a document can name.
const SYSTEM_CONTRACTS: [SystemDataContract; 10] = [
    SystemDataContract::Withdrawals,
    SystemDataContract::MasternodeRewards,
    SystemDataContract::DPNS,
    SystemDataContract::Dashpay,
    SystemDataContract::WalletUtils,
    SystemDataContract::TokenHistory,
    SystemDataContract::KeywordSearch,
    SystemDataContract::DocumentHistory,
    SystemDataContract::AppConnect,
    SystemDataContract::ModerationCharters,
];

/// The platform version that checks a document `platform_version` checks through the
/// `jsonschema` crate with native code instead. Today the native code of protocol version 15:
/// its document check, and its schema check at registration, which builds what that document
/// check reads.
fn document_candidate(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut candidate = platform_version.clone();
    let schema = &mut candidate
        .dpp
        .contract_versions
        .document_type_versions
        .schema;
    schema.check_document_type_schema = 1;
    schema.validation_schema = Some(0);
    candidate.dpp.contract_versions.methods.validate_document = 2;
    candidate
}

/// The platform version that checks a schema at registration as `platform_version` does
/// through the `jsonschema` crate, with native code: `check_document_type_schema` 2.
fn registration_candidate(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut candidate = platform_version.clone();
    candidate
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .check_document_type_schema = 2;
    candidate
}

/// Whether `platform_version` checks anything through the `jsonschema` crate.
fn uses_the_crate(platform_version: &PlatformVersion) -> bool {
    platform_version
        .dpp
        .contract_versions
        .methods
        .validate_document
        < 2
}

/// Why [`registration_candidate`] does not yet change how `platform_version` checks a schema
/// at registration, when it does not. Generation 0 of `try_from_schema` (protocol versions 1
/// to 8) calls the crate itself rather than through `check_document_type_schema`, and
/// `check_document_type_schema` 2 still checks against meta-schemas v0 to v2 through the
/// crate.
fn registration_not_compared(platform_version: &PlatformVersion) -> Option<&'static str> {
    let document_type_versions = &platform_version
        .dpp
        .contract_versions
        .document_type_versions;
    if document_type_versions.class_method_versions.try_from_schema == 0 {
        Some("no candidate yet")
    } else if document_type_versions.schema.document_type_schema < 3 {
        Some("no native meta-schema yet")
    } else {
        None
    }
}

/// What a check gave an input: what a block's results hash holds of it.
#[derive(Clone, PartialEq, Eq)]
enum Outcome {
    Valid,
    /// The code of the first consensus error.
    Refused(u32),
    /// An error that is not a consensus error.
    Failed(String),
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Valid => write!(f, "valid"),
            Outcome::Refused(code) => write!(f, "refused {code}"),
            Outcome::Failed(error) => write!(f, "failed: {error}"),
        }
    }
}

fn registration_outcome(result: &Result<DataContract, ProtocolError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Valid,
        Err(ProtocolError::ConsensusError(error)) => Outcome::Refused(error.code()),
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

fn document_outcome(result: &Result<SimpleConsensusValidationResult, ProtocolError>) -> Outcome {
    match result {
        Ok(result) => match result.errors.first() {
            None => Outcome::Valid,
            Some(error) => Outcome::Refused(error.code()),
        },
        Err(ProtocolError::ConsensusError(error)) => Outcome::Refused(error.code()),
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transaction {
    hash: String,
    /// A number or its decimal string: the explorer serves both
    block_height: serde_json::Value,
    #[serde(rename = "type")]
    kind: String,
    data: Option<String>,
    status: String,
    timestamp: Option<String>,
}

#[derive(Deserialize)]
struct ProtocolVersions {
    first_height: BTreeMap<String, u64>,
}

struct Network {
    name: String,
    transactions: Vec<Transaction>,
    /// The first block height of each protocol version, ascending.
    first_heights: Vec<(u64, u32)>,
}

impl Network {
    fn load(directory: &Path) -> Network {
        let name = directory
            .file_name()
            .expect("expected a network directory")
            .to_string_lossy()
            .into_owned();
        let versions: ProtocolVersions = serde_json::from_str(
            &std::fs::read_to_string(directory.join("protocol_versions.json"))
                .expect("expected protocol_versions.json"),
        )
        .expect("expected protocol versions");
        let mut first_heights: Vec<(u64, u32)> = versions
            .first_height
            .iter()
            .map(|(version, height)| (*height, version.parse().expect("expected a version")))
            .collect();
        first_heights.sort();
        let transactions = std::fs::read_to_string(directory.join("transactions.jsonl"))
            .expect("expected transactions.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).expect("expected a transaction"))
            .collect();
        Network {
            name,
            transactions,
            first_heights,
        }
    }

    fn protocol_version_at(&self, height: u64) -> u32 {
        self.first_heights
            .iter()
            .take_while(|(first, _)| *first <= height)
            .last()
            .map(|(_, version)| *version)
            .unwrap_or(1)
    }
}

/// An input whose outcome the candidate changes.
/// One input checked both ways.
struct Check {
    network: String,
    transaction: String,
    protocol_version: u32,
    kind: &'static str,
    what: String,
    crate_outcome: Outcome,
    candidate_outcome: Outcome,
}

#[derive(Default)]
struct Tally {
    checked: u64,
    diverged: u64,
}

#[derive(Default)]
struct Report {
    /// Per network, protocol version and kind of check.
    tallies: BTreeMap<(String, u32, &'static str), Tally>,
    /// The checks whose outcomes differ.
    divergences: Vec<Check>,
    /// Transitions this replay could not read, per network and reason.
    skipped: BTreeMap<(String, String), u64>,
}

impl Report {
    fn record(&mut self, check: Check) {
        let tally = self
            .tallies
            .entry((check.network.clone(), check.protocol_version, check.kind))
            .or_default();
        tally.checked += 1;
        if check.crate_outcome != check.candidate_outcome {
            tally.diverged += 1;
            self.divergences.push(check);
        }
    }

    fn skip(&mut self, network: &str, reason: impl Into<String>) {
        *self
            .skipped
            .entry((network.to_owned(), reason.into()))
            .or_default() += 1;
    }
}

/// The contracts a document can name: those history registered, as last updated, and the
/// system contracts, each built at the protocol version of the document's block, as a node
/// reads a contract from state at the protocol version it runs.
#[derive(Default)]
struct Contracts {
    /// The latest create or update of each registered contract that succeeded.
    registered: HashMap<Identifier, DataContractInSerializationFormat>,
    /// Contracts built, per protocol version.
    built: HashMap<(Identifier, u32), DataContract>,
}

impl Contracts {
    fn register(&mut self, format: &DataContractInSerializationFormat) {
        let id = format.id();
        self.built.retain(|(built, _), _| *built != id);
        self.registered.insert(id, format.clone());
    }

    /// The contract `id` at `platform_version`, or the reason it has none.
    fn get(
        &mut self,
        id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<&DataContract, &'static str> {
        let key = (id, platform_version.protocol_version);
        if let Entry::Vacant(vacant) = self.built.entry(key) {
            let contract = match self.registered.get(&id) {
                Some(format) => DataContract::try_from_platform_versioned(
                    format.clone(),
                    false,
                    &mut vec![],
                    platform_version,
                )
                .map_err(|_| "registered contract does not build")?,
                None => {
                    let system = SYSTEM_CONTRACTS
                        .into_iter()
                        .find(|system| system.id().to_buffer() == id.to_buffer())
                        .ok_or("document of a contract not in history")?;
                    load_system_data_contract(system, platform_version)
                        .map_err(|_| "system contract does not load")?
                }
            };
            vacant.insert(contract);
        }
        self.built.get(&key).ok_or("contract not built")
    }
}

fn replay(network: &Network, report: &mut Report) {
    let mut contracts = Contracts::default();
    for transaction in &network.transactions {
        let height = match &transaction.block_height {
            serde_json::Value::Number(number) => number.as_u64(),
            serde_json::Value::String(text) => text.parse().ok(),
            _ => None,
        }
        .expect("expected a block height");
        let protocol_version = network.protocol_version_at(height);
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let Some(data) = &transaction.data else {
            report.skip(&network.name, "no bytes served");
            continue;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            report.skip(&network.name, "bytes not base64");
            continue;
        };
        let state_transition = match StateTransition::deserialize_from_bytes_untrusted(&bytes) {
            Ok(state_transition) => state_transition,
            Err(error) => {
                report.skip(&network.name, format!("{}: {error}", transaction.kind));
                continue;
            }
        };
        let succeeded = transaction.status == "SUCCESS";
        match &state_transition {
            StateTransition::DataContractCreate(create) => registration(
                network,
                transaction,
                create.data_contract(),
                succeeded,
                platform_version,
                &mut contracts,
                report,
            ),
            StateTransition::DataContractUpdate(update) => registration(
                network,
                transaction,
                update.data_contract(),
                succeeded,
                platform_version,
                &mut contracts,
                report,
            ),
            StateTransition::Batch(batch) if uses_the_crate(platform_version) => {
                let owner_id = batch.owner_id();
                let block_info = BlockInfo {
                    height,
                    time_ms: block_time_ms(transaction),
                    ..Default::default()
                };
                for batched in batch.transitions_iter() {
                    let BatchedTransitionRef::Document(document_transition) = batched else {
                        continue;
                    };
                    // The revision a replace writes; `None` for a create
                    let (replaced_revision, mut data) = match document_transition {
                        DocumentTransition::Create(create) => (None, create.data().clone()),
                        DocumentTransition::Replace(replace) => {
                            (Some(replace.revision()), replace.data().clone())
                        }
                        _ => continue,
                    };
                    let base = document_transition.base();
                    let type_name = base.document_type_name().clone();
                    let contract = match contracts.get(base.data_contract_id(), platform_version) {
                        Ok(contract) => contract,
                        Err(reason) => {
                            report.skip(&network.name, reason);
                            continue;
                        }
                    };
                    let mut with_rules = false;
                    if let Some(document_type) =
                        contract.document_type_optional_for_name(&type_name)
                    {
                        with_rules = !document_type.property_constraints().is_empty();
                        // As the action transformer does before anything reads the data
                        if document_type
                            .fill_generated_properties(&mut data, platform_version)
                            .is_err()
                        {
                            report.skip(&network.name, "generated properties not filled");
                            continue;
                        }
                    }
                    let kind = match (replaced_revision.is_none(), with_rules) {
                        (true, false) => "document create",
                        (false, false) => "document replace",
                        (true, true) => "create, rules",
                        (false, true) => "replace, rules",
                    };
                    // Property constraints read totals and the stored document from state,
                    // which the history does not hold: a type with them is judged as a client
                    // judges it, which skips a rule reading what it does not know.
                    let system = document_system_values(
                        owner_id,
                        &block_info,
                        replaced_revision,
                        !with_rules,
                    );
                    let properties = Value::from(data);
                    let crate_outcome = document_outcome(&contract.validate_document_properties(
                        &type_name,
                        properties.clone(),
                        &system,
                        platform_version,
                    ));
                    let candidate_version = document_candidate(platform_version);
                    // A fresh contract, so that the crate's compiled validator is not shared
                    let candidate_contract = contract.clone();
                    let candidate_outcome =
                        document_outcome(&candidate_contract.validate_document_properties(
                            &type_name,
                            properties,
                            &system,
                            &candidate_version,
                        ));
                    report.record(Check {
                        network: network.name.clone(),
                        transaction: transaction.hash.clone(),
                        protocol_version,
                        kind,
                        what: format!("{type_name} of {}", base.data_contract_id()),
                        crate_outcome,
                        candidate_outcome,
                    });
                }
            }
            _ => {}
        }
    }
}

/// The system values a document written by `owner_id` in the block `block_info` is judged
/// with, as far as the history tells them: a create's own, or, for a replace writing
/// `replaced_revision`, that revision and the update's time and height, with the stored
/// document and the times and heights it keeps unknown. The history holds no Core height.
/// `consensus` is set as consensus sets it (a replace, and a create from protocol version 14;
/// no document check before 14 reads it) unless the document is judged as a client judges it.
fn document_system_values(
    owner_id: Identifier,
    block_info: &BlockInfo,
    replaced_revision: Option<Revision>,
    consensus: bool,
) -> DocumentSystemValues {
    let known = match replaced_revision {
        None => DocumentSystemValues::created_in_block(owner_id, block_info),
        Some(revision) => DocumentSystemValues {
            owner_id: Some(owner_id),
            updated_at: Some(block_info.time_ms),
            updated_at_block_height: Some(block_info.height),
            revision: Some(revision),
            ..Default::default()
        },
    };
    DocumentSystemValues {
        created_at_core_block_height: None,
        updated_at_core_block_height: None,
        transferred_at_core_block_height: None,
        consensus,
        ..known
    }
}

fn block_time_ms(transaction: &Transaction) -> u64 {
    transaction
        .timestamp
        .as_deref()
        .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
        .map(|time| time.timestamp_millis() as u64)
        .unwrap_or_default()
}

fn registration(
    network: &Network,
    transaction: &Transaction,
    format: &DataContractInSerializationFormat,
    succeeded: bool,
    platform_version: &PlatformVersion,
    contracts: &mut Contracts,
    report: &mut Report,
) {
    let not_compared = registration_not_compared(platform_version);
    if let (true, Some(reason)) = (uses_the_crate(platform_version), not_compared) {
        report.skip(
            &network.name,
            format!(
                "registration at protocol version {}: {reason}",
                platform_version.protocol_version
            ),
        );
    } else if uses_the_crate(platform_version) {
        let crate_outcome = registration_outcome(&DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut vec![],
            platform_version,
        ));
        let candidate_outcome = registration_outcome(&DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut vec![],
            &registration_candidate(platform_version),
        ));
        report.record(Check {
            network: network.name.clone(),
            transaction: transaction.hash.clone(),
            protocol_version: platform_version.protocol_version,
            kind: "registration",
            what: format!("contract {}", format.id()),
            crate_outcome,
            candidate_outcome,
        });
    }
    // The contract the documents naming it read
    if succeeded {
        contracts.register(format);
    }
}

fn corpus() -> Option<PathBuf> {
    std::env::var_os("PLATFORM_HISTORY_CORPUS").map(PathBuf::from)
}

#[test]
#[ignore = "replays a network's history: set PLATFORM_HISTORY_CORPUS"]
fn should_give_every_historical_input_the_outcome_the_jsonschema_crate_gave_it() {
    let directory = corpus().expect("expected PLATFORM_HISTORY_CORPUS");
    let mut report = Report::default();
    let mut networks: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("expected the corpus directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("transactions.jsonl").exists())
        .collect();
    networks.sort();
    assert!(
        !networks.is_empty(),
        "expected a network directory holding transactions.jsonl in {}",
        directory.display()
    );
    for path in networks {
        let network = Network::load(&path);
        eprintln!(
            "{}: {} transactions, protocol versions from heights {:?}",
            network.name,
            network.transactions.len(),
            network.first_heights
        );
        replay(&network, &mut report);
    }

    eprintln!("\nnetwork          version  check               checked  diverged");
    for ((network, version, kind), tally) in &report.tallies {
        eprintln!(
            "{network:<16} {version:>7}  {kind:<18} {:>8} {:>9}",
            tally.checked, tally.diverged
        );
    }
    for ((network, reason), count) in &report.skipped {
        eprintln!("skipped on {network}: {count} x {reason}");
    }
    for divergence in report.divergences.iter().take(200) {
        eprintln!(
            "DIVERGED {} {} at {}: {} - crate {:?}, candidate {:?}",
            divergence.network,
            divergence.transaction,
            divergence.protocol_version,
            divergence.what,
            divergence.crate_outcome,
            divergence.candidate_outcome
        );
    }
    assert!(
        !report.tallies.is_empty(),
        "expected the history to hold an input both ways check"
    );
    assert!(
        report.divergences.is_empty(),
        "{} inputs diverged",
        report.divergences.len()
    );
}

/// A replace the replay judges as a client is judged with what its transition tells: its own
/// revision, which a rule reading `$revision` is held to, and no stored document, so a rule
/// reading `$old.` is skipped rather than judged against a document taken as absent.
#[test]
fn should_judge_a_replace_by_its_own_revision_and_skip_what_reads_the_stored_document() {
    let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
    let contract = DataContract::from_json(
        serde_json::json!({
            "$formatVersion": "1",
            "id": "2oguNdqiNnwzo9AjXspmJj4TWCnfyEYpntynPv1QtArR",
            "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
            "version": 1,
            "documentSchemas": {
                "item": {
                    "type": "object",
                    "documentsMutable": true,
                    "properties": {
                        "price": { "type": "integer", "minimum": 0, "position": 0 }
                    },
                    "required": ["price"],
                    "propertyConstraints": {
                        "atMostTwoRevisions": { "lessThanOrEqual": ["$revision", 2] },
                        "neverCheaper": {
                            "greaterThanOrEqual": ["price", { "ifAbsent": ["$old.price", 10] }]
                        }
                    },
                    "additionalProperties": false
                }
            }
        }),
        true,
        platform_version,
    )
    .expect("expected the contract to parse at protocol version 14");
    let owner_id = Identifier::from([1; 32]);
    let block_info = BlockInfo {
        height: 10,
        time_ms: 1_000,
        ..Default::default()
    };
    let properties = Value::from(BTreeMap::from([("price".to_string(), Value::U64(5))]));
    let judged = |replaced_revision| {
        document_outcome(&contract.validate_document_properties(
            "item",
            properties.clone(),
            &document_system_values(owner_id, &block_info, replaced_revision, false),
            platform_version,
        ))
    };

    // The stored price is unknown, so `neverCheaper` is skipped rather than read as absent
    assert_eq!(judged(Some(2)), Outcome::Valid);
    // Revision 3 is the replace's own, which `atMostTwoRevisions` refuses
    assert!(matches!(judged(Some(3)), Outcome::Refused(_)));
    // A create has no stored document, which is known: `neverCheaper` reads 10 in place of the
    // stored price and refuses 5
    assert!(matches!(judged(None), Outcome::Refused(_)));
}
