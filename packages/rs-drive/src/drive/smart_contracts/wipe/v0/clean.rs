use super::miscounted_credits;
use crate::drive::document::paths::{contract_document_type_path_vec, DOCUMENT_HISTORY_TREE_KEY};
use crate::drive::smart_contracts::paths::{ContractPart, SmartContractTree};
use crate::drive::smart_contracts::records::corrupted_key;
use crate::drive::tokens::paths::{token_balances_path_vec, token_identity_infos_path_vec};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::Query;
use crate::util::grove_operations::BatchDeleteApplyType;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::smart_contract::job::ContractJob;
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, MaybeTree, PathQuery, QueryItem, SizedQuery, TransactionArg};
use grovedb_path::SubtreePath;
use std::ops::RangeFull;

/// One step of removing what a wiped contract stored.
struct Cleaning<'a, 'db: 'a> {
    drive: &'a Drive,
    contract_id: Identifier,
    /// How many elements this step may still delete. A step that has some left at the end found
    /// nothing more.
    left: u16,
    transaction: TransactionArg<'db, 'a>,
    drive_operations: Vec<LowLevelDriveOperation>,
    platform_version: &'a PlatformVersion,
}

impl Drive {
    pub(in crate::drive::smart_contracts::wipe) fn clean_wiped_contract_operations_v0(
        &self,
        contract_id: Identifier,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut cleaning = Cleaning {
            drive: self,
            contract_id,
            left: limit,
            transaction,
            drive_operations: vec![],
            platform_version,
        };
        let credits = cleaning.remove_buckets()?;
        cleaning.remove_jobs()?;
        cleaning.remove_receipts()?;
        if cleaning.left > 0 {
            let fetch_info = self
                .get_contract_with_fetch_info(
                    contract_id.to_buffer(),
                    false,
                    transaction,
                    platform_version,
                )?
                .ok_or_else(|| {
                    Error::Drive(DriveError::CorruptedDriveState(format!(
                        "the wiped contract {contract_id} does not exist"
                    )))
                })?;
            cleaning.remove_documents(&fetch_info.contract)?;
            cleaning.remove_token_holdings(&fetch_info.contract)?;
        }
        cleaning.finish(credits)
    }
}

impl Cleaning<'_, '_> {
    /// Returns the credits the removed buckets showed.
    fn remove_buckets(&mut self) -> Result<i64, Error> {
        let tree = SmartContractTree::Credits {
            contract_id: self.contract_id,
        };
        let mut removed = 0i64;
        for (bucket, element) in self.records(tree)? {
            removed = element
                .as_sum_item_value()
                .ok()
                .and_then(|credits| removed.checked_add(credits))
                .ok_or_else(|| miscounted_credits(self.contract_id))?;
            self.delete_record(tree, &bucket)?;
        }
        Ok(removed)
    }

    fn remove_jobs(&mut self) -> Result<(), Error> {
        let tree = SmartContractTree::contract_part(self.contract_id, ContractPart::Jobs);
        for (key, element) in self.records(tree)? {
            let job_id = Identifier::from_bytes(&key).map_err(|_| corrupted_key(tree, &key))?;
            let job = ContractJob::deserialize_from_bytes_trusted(&element.into_item_bytes()?)?;
            let operations = self.drive.remove_contract_job_operations(
                self.contract_id,
                job_id,
                &job,
                &mut None,
                self.transaction,
                self.platform_version,
            )?;
            self.drive_operations.extend(operations);
        }
        Ok(())
    }

    fn remove_receipts(&mut self) -> Result<(), Error> {
        let tree = SmartContractTree::contract_part(self.contract_id, ContractPart::Receipts);
        for (key, element) in self.records(tree)? {
            let receipt_id = Identifier::from_bytes(&key).map_err(|_| corrupted_key(tree, &key))?;
            let receipt =
                ContractReceipt::deserialize_from_bytes_trusted(&element.into_item_bytes()?)?;
            let operations = self.drive.remove_contract_receipt_operations(
                self.contract_id,
                receipt_id,
                &receipt,
                &mut None,
                self.transaction,
                self.platform_version,
            )?;
            self.drive_operations.extend(operations);
        }
        Ok(())
    }

    /// Deletes documents and their index entries. The trees a document type starts with stay, so
    /// that whatever still reads them finds none instead of failing. So do private documents,
    /// which are stored in a way nothing can be deleted from.
    ///
    /// The indexes go first and then the documents, whose history comes last, so that nothing
    /// ever refers to what is gone.
    fn remove_documents(&mut self, contract: &DataContract) -> Result<(), Error> {
        for document_type_name in contract.document_types().keys() {
            let mut path =
                contract_document_type_path_vec(self.contract_id.as_slice(), document_type_name);
            let (documents, indexes): (Vec<_>, Vec<_>) = self
                .children(&path, None)?
                .into_iter()
                .partition(|(key, _)| key.as_slice() <= [DOCUMENT_HISTORY_TREE_KEY].as_slice());
            for (key, element) in indexes.into_iter().chain(documents) {
                if !element.is_any_tree() || element.uses_non_merk_data_storage() {
                    continue;
                }
                path.push(key);
                let emptied = self.empty(&mut path)?;
                path.pop();
                if !emptied {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Takes the tokens the contract issued from their holders and out of the supply, a few
    /// holders at a time. What their shielded pools hold stays in the supply, where nobody can
    /// reach it.
    fn remove_token_holdings(&mut self, contract: &DataContract) -> Result<(), Error> {
        for position in contract.tokens().keys() {
            let token_id = contract.token_id(*position).ok_or_else(|| {
                Error::Drive(DriveError::CorruptedDriveState(format!(
                    "contract {} has no token {position}",
                    self.contract_id
                )))
            })?;
            let token_id = token_id.to_buffer();
            let balances = token_balances_path_vec(token_id);
            let mut held = 0u64;
            for (holder, element) in self.children(&balances, Some(self.left))? {
                held = element
                    .as_sum_item_value()
                    .ok()
                    .and_then(|balance| u64::try_from(balance).ok())
                    .and_then(|balance| held.checked_add(balance))
                    .ok_or_else(|| {
                        Error::Drive(DriveError::CorruptedDriveState(format!(
                            "the balances of token {} are miscounted",
                            Identifier::new(token_id)
                        )))
                    })?;
                self.delete(&balances, &holder, Some(MaybeTree::NotTree))?;
            }
            if held > 0 {
                let operations = self.drive.remove_from_token_total_supply_operations(
                    token_id,
                    held,
                    &mut None,
                    self.transaction,
                    self.platform_version,
                )?;
                self.drive_operations.extend(operations);
            }
            if !self.empty(&mut token_identity_infos_path_vec(token_id))? {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Books the removed credits, and takes the contract out of the queue when nothing is left.
    fn finish(mut self, removed_credits: i64) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let drive_version = &self.platform_version.drive;
        let offset = self
            .drive
            .read_smart_contract_sum(
                SmartContractTree::WipedCredits,
                self.contract_id.as_slice(),
                self.transaction,
                &mut vec![],
                drive_version,
            )?
            .and_then(|offset| offset.checked_add(removed_credits))
            .ok_or_else(|| miscounted_credits(self.contract_id))?;
        if self.left > 0 {
            if offset != 0 {
                return Err(miscounted_credits(self.contract_id));
            }
            let contract_id = self.contract_id;
            for tree in [SmartContractTree::WipedCredits, SmartContractTree::Wipes] {
                self.delete_record(tree, contract_id.as_slice())?;
            }
        } else if removed_credits != 0 {
            self.drive_operations
                .push(Drive::write_smart_contract_element_operation(
                    SmartContractTree::WipedCredits,
                    self.contract_id.to_vec(),
                    Element::new_sum_item(offset),
                    &mut None,
                    drive_version,
                )?);
        }
        Ok(self.drive_operations)
    }

    /// The records of a tree of smart contract storage this step deletes.
    fn records(&mut self, tree: SmartContractTree) -> Result<Vec<(Vec<u8>, Element)>, Error> {
        let records = self.drive.read_smart_contract_range(
            tree,
            QueryItem::RangeFull(RangeFull),
            self.left,
            self.transaction,
            &mut vec![],
            &self.platform_version.drive,
        )?;
        self.left = self.left.saturating_sub(records.len() as u16);
        Ok(records)
    }

    fn delete_record(&mut self, tree: SmartContractTree, key: &[u8]) -> Result<(), Error> {
        self.drive.delete_smart_contract_element_operations(
            tree,
            key,
            0,
            &mut None,
            self.transaction,
            &mut self.drive_operations,
            &self.platform_version.drive,
        )
    }

    /// Deletes everything below the tree at `path`, from the leaves up, as far as this step goes.
    /// Returns whether the tree is empty then.
    fn empty(&mut self, path: &mut Vec<Vec<u8>>) -> Result<bool, Error> {
        let limit = self.left;
        let children = self.children(path, Some(limit))?;
        let is_all = children.len() < usize::from(limit);
        for (key, element) in children {
            let kind = if element.is_any_tree() {
                path.push(key.clone());
                let emptied = self.empty(path)?;
                path.pop();
                if !emptied {
                    return Ok(false);
                }
                None
            } else {
                Some(MaybeTree::NotTree)
            };
            if self.left == 0 {
                return Ok(false);
            }
            self.delete(path, &key, kind)?;
        }
        Ok(is_all)
    }

    /// The elements of a tree in the order of their keys. Where one refers to another of the same
    /// tree, it comes first.
    fn children(
        &self,
        path: &[Vec<u8>],
        limit: Option<u16>,
    ) -> Result<Vec<(Vec<u8>, Element)>, Error> {
        if limit == Some(0) {
            return Ok(vec![]);
        }
        let mut query = Query::new();
        query.insert_all();
        let path_query = PathQuery::new(path.to_vec(), SizedQuery::new(query, limit, None));
        Ok(self
            .drive
            .grove_get_raw_path_query(
                &path_query,
                self.transaction,
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &self.platform_version.drive,
            )?
            .0
            .to_key_elements())
    }

    fn delete(
        &mut self,
        path: &[Vec<u8>],
        key: &[u8],
        kind: Option<MaybeTree>,
    ) -> Result<(), Error> {
        self.drive.batch_delete(
            SubtreePath::from(path),
            key,
            BatchDeleteApplyType::StatefulBatchDelete {
                is_known_to_be_subtree_with_sum: kind,
            },
            self.transaction,
            &mut self.drive_operations,
            &self.platform_version.drive,
        )?;
        self.left = self.left.saturating_sub(1);
        Ok(())
    }
}
