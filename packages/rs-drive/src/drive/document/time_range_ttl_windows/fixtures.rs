//! Fixtures and measures shared by the tests of the removal of expired windows of a
//! `timeRange` index with a `ttl` (`time_range_ttl_windows`): a document type of deep
//! indexes on overlapping windows, its documents, and what the fee schedule prices a drop
//! at.

use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::Drive;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{DocumentTypeRef, IndexLevel, TimeRangeTransform};
use dpp::data_contract::DataContractFactory;
use dpp::document::{Document, DocumentV0};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::prelude::DataContract;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, SizedQuery, TransactionArg};
use std::collections::BTreeMap;

/// The widest window overlap a grid may declare.
pub(super) const OVERLAP: u64 = 24;

/// A `post` type with `grids` indexes, each on its own grid of `OVERLAP`
/// overlapping windows with a `ttl` of one window length, each naming
/// `$createdAt` and `properties_per_index` string properties of its own.
pub(super) fn windowed_contract(
    seed: u8,
    grids: u64,
    properties_per_index: u64,
    platform_version: &PlatformVersion,
) -> DataContract {
    let mut properties = vec![];
    let mut required = vec![Value::Text("$createdAt".to_string())];
    let mut indices = vec![];
    let mut position = 0u64;
    for grid in 0..grids {
        let step = grid + 1;
        let mut index_properties = vec![platform_value!({"$createdAt": "asc"})];
        for property in 0..properties_per_index {
            let name = format!("g{grid}p{property}");
            properties.push((
                Value::Text(name.clone()),
                platform_value!({"type": "string", "maxLength": 20, "position": position}),
            ));
            position += 1;
            required.push(Value::Text(name.clone()));
            index_properties.push(Value::Map(vec![(
                Value::Text(name),
                Value::Text("asc".to_string()),
            )]));
        }
        indices.push(platform_value!({
            "name": format!("grid{grid}"),
            "properties": index_properties,
            "timeRange": {
                "on": "$createdAt",
                "range": OVERLAP * step,
                "step": step,
                "ttl": OVERLAP * step,
            },
        }));
    }
    let schema = platform_value!({"post": {
        "type": "object",
        "properties": Value::Map(properties),
        "required": required,
        "indices": indices,
        "additionalProperties": false,
    }});
    DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(Identifier::from([seed; 32]), 0, schema, None, None)
        .expect("the contract is valid")
        .data_contract_owned()
}

/// A document whose every indexed property holds `tag`.
pub(super) fn windowed_document(
    document_type: DocumentTypeRef,
    marker: u8,
    created_at: u64,
    tag: &str,
) -> Document {
    let mut id = [marker; 32];
    id[1..9].copy_from_slice(&created_at.to_be_bytes());
    for (i, byte) in tag.bytes().take(23).enumerate() {
        id[9 + i] = byte;
    }
    Document::V0(DocumentV0 {
        id: Identifier::from(id),
        owner_id: Identifier::from([marker; 32]),
        properties: document_type
            .properties()
            .keys()
            .map(|name| (name.clone(), Value::Text(tag.to_string())))
            .collect::<BTreeMap<_, _>>(),
        created_at: Some(created_at),
        revision: Some(1),
        ..Default::default()
    })
}

/// What the write of `operations` prepays.
pub(super) fn prepaid(operations: Vec<LowLevelDriveOperation>) -> Credits {
    operations
        .into_iter()
        .map(|operation| match operation {
            LowLevelDriveOperation::PreCalculatedFeeResult(fee) => fee.processing_fee,
            _ => 0,
        })
        .sum()
}

/// Creates `document` in a block at its creation time.
pub(super) fn create_document(
    drive: &Drive,
    contract: &DataContract,
    document: &Document,
    apply: bool,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> FeeResult {
    let document_type = contract.document_type_for_name("post").expect("post");
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((
                        document,
                        StorageFlags::optional_default_as_cow(),
                    )),
                    owner_id: None,
                },
                contract,
                document_type,
            },
            false,
            BlockInfo {
                time_ms: match document {
                    Document::V0(document) => document.created_at.expect("created at"),
                },
                ..Default::default()
            },
            apply,
            transaction,
            platform_version,
        )
        .expect("the document is created")
}

/// The grids under `index_structure`, the index structure of the `post` type of
/// `contract`: each one's transform, index level and path.
pub(super) fn grids_of<'a>(
    contract: &DataContract,
    index_structure: &'a IndexLevel,
) -> Vec<(&'a TimeRangeTransform, &'a IndexLevel, Vec<Vec<u8>>)> {
    index_structure
        .sub_levels()
        .iter()
        .filter_map(|(name, level)| {
            let transform = level.time_range()?;
            let mut path = contract_document_type_path_vec(contract.id_ref().as_bytes(), "post");
            path.push(name.as_bytes().to_vec());
            Some((transform, level, path))
        })
        .collect()
}

/// The trees standing under `path`, the tree at `path` not counted.
pub(super) fn count_trees_below(
    drive: &Drive,
    path: &[Vec<u8>],
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> u64 {
    let mut all = Query::new();
    all.insert_all();
    let path_query = PathQuery::new(path.to_vec(), SizedQuery::new(all, None, None));
    let (results, _) = drive
        .grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("the level is read");
    results
        .to_key_elements()
        .into_iter()
        .filter(|(_, element)| element.is_any_tree())
        .map(|(key, _)| {
            let mut child = path.to_vec();
            child.push(key);
            1 + count_trees_below(drive, &child, transaction, platform_version)
        })
        .sum()
}

pub(super) fn apply_contract(
    drive: &Drive,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) {
    drive
        .apply_contract(
            contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("the contract is applied");
}

/// What the fee schedule charges to drop every expired tree under the first grid of
/// `contract` at `block_time_ms`, within `budget` drops, and how many it dropped.
pub(super) fn schedule_cost_of_drops(
    drive: &Drive,
    contract: &DataContract,
    block_time_ms: u64,
    budget: u16,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> (FeeResult, u64) {
    let document_type = contract.document_type_for_name("post").expect("post");
    let grids = grids_of(contract, document_type.index_structure());
    let (transform, level, path) = grids.first().expect("one grid");
    let mut left = budget;
    let mut operations: Vec<LowLevelDriveOperation> = vec![];
    drive
        .drain_expired_time_range_buckets_within_budget(
            transform,
            level,
            path,
            block_time_ms,
            &mut left,
            transaction,
            &mut operations,
            platform_version,
        )
        .expect("the windows drain");
    let fee = drive
        .calculate_fee(
            None,
            Some(operations),
            &Epoch::new(0).expect("epoch 0"),
            platform_version,
        )
        .expect("the fee is calculated");
    (fee, u64::from(budget - left))
}
