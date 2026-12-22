use crate::drive::smart_contracts::paths::{
    due_key, parse_votes_key, votes_key, SmartContractTree, POLL_INFO_KEY, POLL_VOTES_KEY,
};
use crate::drive::smart_contracts::records::corrupted_key;
use crate::drive::votes::resolved::votes::resolved_contract_vote::ResolvedContractVote;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::BatchDeleteApplyType;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::smart_contract::poll::{ContractPoll, ContractPollKind, StoredContractVote};
use dpp::version::PlatformVersion;
use grovedb::{Element, MaybeTree, QueryItem, TransactionArg, TreeType};
use grovedb_path::SubtreePath;
use std::collections::BTreeMap;
use std::ops::RangeFull;

impl Drive {
    pub(super) fn fetch_contract_poll_v0(
        &self,
        poll_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractPoll>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::Poll { poll_id },
            &[POLL_INFO_KEY],
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn fetch_contract_poll_vote_v0(
        &self,
        poll_id: Identifier,
        pro_tx_hash: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<StoredContractVote>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::PollVotes { poll_id },
            pro_tx_hash.as_slice(),
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn fetch_contract_poll_votes_v0(
        &self,
        poll_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<Identifier, StoredContractVote>, Error> {
        let tree = SmartContractTree::PollVotes { poll_id };
        self.read_smart_contract_range(
            tree,
            QueryItem::RangeFull(RangeFull),
            u16::MAX,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .into_iter()
        .map(|(key, element)| {
            let pro_tx_hash =
                Identifier::from_bytes(&key).map_err(|_| corrupted_key(tree, &key))?;
            let vote =
                StoredContractVote::deserialize_from_bytes_trusted(&element.into_item_bytes()?)?;
            Ok((pro_tx_hash, vote))
        })
        .collect()
    }

    pub(super) fn fetch_contract_polls_with_votes_v0(
        &self,
        kind: ContractPollKind,
        in_favour: u32,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        let tree = SmartContractTree::PollsByVotes(kind);
        self.read_smart_contract_range(
            tree,
            QueryItem::RangeFrom(in_favour.to_be_bytes().to_vec()..),
            limit,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .into_iter()
        .map(|(key, _)| match parse_votes_key(&key) {
            Some((_, poll_id)) => Ok(poll_id),
            None => Err(corrupted_key(tree, &key)),
        })
        .collect()
    }

    pub(super) fn fetch_expired_contract_polls_v0(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        let due = self.read_due_in_smart_contract_queue::<1>(
            SmartContractTree::PollDeadlines,
            time_ms,
            limit,
            transaction,
            &platform_version.drive,
        )?;
        Ok(due.into_iter().map(|(_, [poll_id])| poll_id).collect())
    }

    pub(super) fn open_contract_poll_operations_v0(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut writes = vec![
            (
                SmartContractTree::Polls,
                poll_id.to_vec(),
                Element::empty_tree(),
            ),
            (
                SmartContractTree::Poll { poll_id },
                vec![POLL_INFO_KEY],
                Element::new_item(poll.serialize_to_bytes()?),
            ),
            (
                SmartContractTree::Poll { poll_id },
                vec![POLL_VOTES_KEY],
                Element::empty_tree(),
            ),
            (
                SmartContractTree::PollsByVotes(poll.v0().subject.kind()),
                votes_key(poll.v0().in_favour, poll_id),
                Element::new_item(vec![]),
            ),
        ];
        if let Some(closes_at_ms) = poll.v0().closes_at_ms {
            writes.push((
                SmartContractTree::PollDeadlines,
                due_key(closes_at_ms, &[poll_id]),
                Element::new_item(vec![]),
            ));
        }
        Self::write_smart_contract_elements_operations(
            writes,
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )
    }

    pub(super) fn set_contract_poll_deadline_operations_v0(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        closes_at_ms: TimestampMillis,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if poll.v0().closes_at_ms.is_some() {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "a contract poll has a deadline already",
            )));
        }
        let mut poll = poll.clone();
        poll.v0_mut().closes_at_ms = Some(closes_at_ms);
        let writes = [
            (
                SmartContractTree::Poll { poll_id },
                vec![POLL_INFO_KEY],
                Element::new_item(poll.serialize_to_bytes()?),
            ),
            (
                SmartContractTree::PollDeadlines,
                due_key(closes_at_ms, &[poll_id]),
                Element::new_item(vec![]),
            ),
        ];
        Self::write_smart_contract_elements_operations(
            writes,
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )
    }

    pub(super) fn register_contract_poll_vote_operations_v0(
        &self,
        pro_tx_hash: Identifier,
        vote: &ResolvedContractVote,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let ResolvedContractVote {
            poll_id,
            poll,
            in_favour,
            previous,
        } = vote;
        let was_in_favour = previous.is_some_and(|vote| vote.in_favour());
        let changes = previous
            .map_or(Some(1), |vote| vote.changes().checked_add(1))
            .ok_or_else(|| miscounted_poll(*poll_id))?;
        let votes_in_favour = match (was_in_favour, in_favour) {
            (false, true) => poll.v0().in_favour.checked_add(1),
            (true, false) => poll.v0().in_favour.checked_sub(1),
            _ => Some(poll.v0().in_favour),
        }
        .ok_or_else(|| miscounted_poll(*poll_id))?;
        let mut drive_operations = vec![Self::write_smart_contract_element_operation(
            SmartContractTree::PollVotes { poll_id: *poll_id },
            pro_tx_hash.to_vec(),
            Element::new_item(StoredContractVote::new(*in_favour, changes).serialize_to_bytes()?),
            &mut None,
            &platform_version.drive,
        )?];
        self.move_contract_poll(
            *poll_id,
            poll,
            votes_in_favour,
            transaction,
            &mut drive_operations,
            platform_version,
        )?;
        Ok(drive_operations)
    }

    pub(super) fn remove_contract_poll_votes_v0(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        removed: &BTreeMap<Identifier, StoredContractVote>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ContractPoll, Error> {
        if removed.is_empty() {
            return Ok(poll.clone());
        }
        let mut drive_operations = vec![];
        for pro_tx_hash in removed.keys() {
            self.delete_smart_contract_element_operations(
                SmartContractTree::PollVotes { poll_id },
                pro_tx_hash.as_slice(),
                0,
                &mut None,
                transaction,
                &mut drive_operations,
                &platform_version.drive,
            )?;
        }
        let removed_in_favour = removed.values().filter(|vote| vote.in_favour()).count();
        let in_favour = u32::try_from(removed_in_favour)
            .ok()
            .and_then(|removed| poll.v0().in_favour.checked_sub(removed))
            .ok_or_else(|| miscounted_poll(poll_id))?;
        let poll = self.move_contract_poll(
            poll_id,
            poll,
            in_favour,
            transaction,
            &mut drive_operations,
            platform_version,
        )?;
        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            drive_operations,
            &mut vec![],
            &platform_version.drive,
        )?;
        Ok(poll)
    }

    pub(super) fn close_contract_poll_operations_v0(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        closed: Option<&ContractPoll>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let drive_version = &platform_version.drive;
        let mut drive_operations = vec![];
        self.delete_smart_contract_element_operations(
            SmartContractTree::PollsByVotes(poll.v0().subject.kind()),
            &votes_key(poll.v0().in_favour, poll_id),
            0,
            &mut None,
            transaction,
            &mut drive_operations,
            drive_version,
        )?;
        if let Some(closes_at_ms) = poll.v0().closes_at_ms {
            self.delete_smart_contract_element_operations(
                SmartContractTree::PollDeadlines,
                &due_key(closes_at_ms, &[poll_id]),
                0,
                &mut None,
                transaction,
                &mut drive_operations,
                drive_version,
            )?;
        }
        // The tree holds votes and nothing else, and no other poll ever has this id.
        drive_operations.push(LowLevelDriveOperation::for_known_path_key_drop_flat_tree(
            SmartContractTree::Poll { poll_id }.path(),
            vec![POLL_VOTES_KEY],
            TreeType::NormalTree,
        ));
        match closed {
            Some(closed) => {
                drive_operations.push(Self::write_smart_contract_element_operation(
                    SmartContractTree::Poll { poll_id },
                    vec![POLL_INFO_KEY],
                    Element::new_item(closed.serialize_to_bytes()?),
                    &mut None,
                    drive_version,
                )?);
            }
            None => {
                self.delete_smart_contract_element_operations(
                    SmartContractTree::Poll { poll_id },
                    &[POLL_INFO_KEY],
                    0,
                    &mut None,
                    transaction,
                    &mut drive_operations,
                    drive_version,
                )?;
                self.batch_delete(
                    SubtreePath::from(SmartContractTree::Polls.path().as_slice()),
                    poll_id.as_slice(),
                    BatchDeleteApplyType::StatefulBatchDelete {
                        is_known_to_be_subtree_with_sum: Some(MaybeTree::Tree(
                            TreeType::NormalTree,
                        )),
                    },
                    transaction,
                    &mut drive_operations,
                    drive_version,
                )?;
            }
        }
        Ok(drive_operations)
    }

    /// Writes a new count of votes in favour of a poll, and moves the poll to its place among
    /// those of its kind.
    fn move_contract_poll(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        in_favour: u32,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<ContractPoll, Error> {
        let mut moved = poll.clone();
        if in_favour == poll.v0().in_favour {
            return Ok(moved);
        }
        moved.v0_mut().in_favour = in_favour;
        let by_votes = SmartContractTree::PollsByVotes(poll.v0().subject.kind());
        self.delete_smart_contract_element_operations(
            by_votes,
            &votes_key(poll.v0().in_favour, poll_id),
            0,
            &mut None,
            transaction,
            drive_operations,
            &platform_version.drive,
        )?;
        let writes = [
            (
                by_votes,
                votes_key(in_favour, poll_id),
                Element::new_item(vec![]),
            ),
            (
                SmartContractTree::Poll { poll_id },
                vec![POLL_INFO_KEY],
                Element::new_item(moved.serialize_to_bytes()?),
            ),
        ];
        drive_operations.extend(Self::write_smart_contract_elements_operations(
            writes,
            &mut None,
            &platform_version.drive,
        )?);
        Ok(moved)
    }
}

fn miscounted_poll(poll_id: Identifier) -> Error {
    Error::Drive(DriveError::CorruptedDriveState(format!(
        "the votes in favour of poll {poll_id} are miscounted"
    )))
}
