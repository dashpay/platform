mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::votes::resolved::votes::resolved_contract_vote::ResolvedContractVote;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::poll::{ContractPoll, ContractPollKind, StoredContractVote};
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    /// One poll about a contract, open or closed.
    pub fn fetch_contract_poll(
        &self,
        poll_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractPoll>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "fetch_contract_poll",
            self.fetch_contract_poll_v0(poll_id, transaction, drive_operations, platform_version)
        )
    }

    /// The vote of one evonode in an open poll about a contract.
    pub fn fetch_contract_poll_vote(
        &self,
        poll_id: Identifier,
        pro_tx_hash: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<StoredContractVote>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "fetch_contract_poll_vote",
            self.fetch_contract_poll_vote_v0(
                poll_id,
                pro_tx_hash,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// Every vote in an open poll about a contract, by the evonode's pro tx hash.
    pub fn fetch_contract_poll_votes(
        &self,
        poll_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<Identifier, StoredContractVote>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "fetch_contract_poll_votes",
            self.fetch_contract_poll_votes_v0(poll_id, transaction, platform_version)
        )
    }

    /// The open polls of a kind with at least `in_favour` votes in favour, those with the fewest
    /// first.
    pub fn fetch_contract_polls_with_votes(
        &self,
        kind: ContractPollKind,
        in_favour: u32,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "fetch_contract_polls_with_votes",
            self.fetch_contract_polls_with_votes_v0(
                kind,
                in_favour,
                limit,
                transaction,
                platform_version,
            )
        )
    }

    /// The open polls whose time ran out at `time_ms` or before, the longest due first.
    pub fn fetch_expired_contract_polls(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "fetch_expired_contract_polls",
            self.fetch_expired_contract_polls_v0(time_ms, limit, transaction, platform_version)
        )
    }

    /// Opens a poll about a contract.
    pub(crate) fn open_contract_poll_operations(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "open_contract_poll_operations",
            self.open_contract_poll_operations_v0(
                poll_id,
                poll,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }

    /// Gives an open poll that has none a deadline: a block that comes after it closes the poll.
    pub(crate) fn set_contract_poll_deadline_operations(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        closes_at_ms: TimestampMillis,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "set_contract_poll_deadline_operations",
            self.set_contract_poll_deadline_operations_v0(
                poll_id,
                poll,
                closes_at_ms,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }

    /// Records the vote of an evonode in an open poll, and moves the poll to its new place
    /// among those of its kind.
    pub(crate) fn register_contract_poll_vote_operations(
        &self,
        pro_tx_hash: Identifier,
        vote: &ResolvedContractVote,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "register_contract_poll_vote_operations",
            self.register_contract_poll_vote_operations_v0(
                pro_tx_hash,
                vote,
                transaction,
                platform_version,
            )
        )
    }

    /// Deletes votes of an open poll whose voters may no longer vote. Returns the poll as it is
    /// stored then.
    pub fn remove_contract_poll_votes(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        removed: &BTreeMap<Identifier, StoredContractVote>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ContractPoll, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "remove_contract_poll_votes",
            self.remove_contract_poll_votes_v0(
                poll_id,
                poll,
                removed,
                transaction,
                platform_version,
            )
        )
    }

    /// Closes an open poll and deletes its votes.
    ///
    /// # Parameters
    /// - `poll`: the poll as it is stored.
    /// - `closed`: what is kept of it. `None` keeps nothing.
    pub(crate) fn close_contract_poll_operations(
        &self,
        poll_id: Identifier,
        poll: &ContractPoll,
        closed: Option<&ContractPoll>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            polls,
            "close_contract_poll_operations",
            self.close_contract_poll_operations_v0(
                poll_id,
                poll,
                closed,
                transaction,
                platform_version,
            )
        )
    }
}
