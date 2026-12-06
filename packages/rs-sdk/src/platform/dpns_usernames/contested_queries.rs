//! Contested DPNS username queries
//!
//! This module provides specialized queries for contested DPNS usernames.
//! These are wrappers around the general contested resource queries that automatically
//! set the DPNS contract ID and document type.

use super::normalize_dpns_label;
use crate::platform::documents::contest_vote_state::read_not_older_than;
use crate::platform::fetch_many::FetchMany;
use crate::{Error, Sdk};
use dash_context_provider::ContextProvider;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0};
use dpp::fee::Credits;
use dpp::platform_value::{Identifier, Value};
use dpp::prelude::TimestampMillis;
use dpp::voting::contender_structs::ContenderWithSerializedDocument;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use drive::config::DEFAULT_QUERY_LIMIT;
use drive::query::contested_resource_votes_given_by_identity_query::ContestedResourceVotesGivenByIdentityQuery;
use drive::query::vote_poll_contestant_votes_query::ContestedDocumentVotePollVotesDriveQuery;
use drive::query::vote_poll_vote_state_query::{
    ContestedDocumentVotePollDriveQuery, ContestedDocumentVotePollDriveQueryResultType,
};
use drive::query::vote_polls_by_document_type_query::VotePollsByDocumentTypeQuery;
use drive::query::VotePollsByEndDateDriveQuery;
use drive_proof_verifier::types::{
    Contenders, ContestedResource, VotePollsGroupedByTimestamp, Voter, Voters,
};
use futures::{stream, StreamExt};
use std::collections::BTreeMap;
use std::sync::Arc;

// DPNS parent domain constant
const DPNS_PARENT_DOMAIN: &str = "dash";
/// The DPNS document type a name is registered as
const DPNS_DOMAIN_DOCUMENT_TYPE: &str = "domain";
/// Keep the fan-out small enough not to overwhelm one DAPI node while avoiding
/// the previous one-network-round-trip-per-contest serial load.
const DPNS_VOTE_STATE_QUERY_CONCURRENCY: usize = 8;

/// Represents contest information including contenders and end time
#[derive(Debug, Clone)]
pub struct ContestInfo {
    /// The contenders for this contested name
    pub contenders: Contenders,
    /// The timestamp when the voting ends (milliseconds since epoch)
    pub end_time: TimestampMillis,
}

/// A contested DPNS username
#[derive(Debug, Clone)]
pub struct ContestedDpnsUsername {
    /// The domain label (e.g., "alice")
    pub label: String,
    /// The normalized label
    pub normalized_label: String,
    /// The contenders for this name
    pub contenders: Vec<Identifier>,
}

impl Sdk {
    /// Get all contested DPNS usernames
    ///
    /// Reads the names in ascending order, in pages of up to 100 (the most Drive answers to one
    /// query), until `limit` names are read or none are left.
    ///
    /// # Arguments
    ///
    /// * `limit` - Maximum number of results to return; `None` returns every name
    /// * `start_after` - Optional name to start after
    ///   (for pagination)
    ///
    /// # Returns
    ///
    /// Returns a list of contested DPNS usernames
    pub async fn get_contested_dpns_normalized_usernames(
        &self,
        limit: Option<u32>,
        start_after: Option<String>,
    ) -> Result<Vec<String>, Error> {
        let dpns_contract_id = self.get_dpns_contract_id()?;
        let mut usernames = Vec::new();
        let mut start_after = start_after;

        loop {
            let page_limit = match limit {
                Some(limit) => {
                    let left = (limit as usize).saturating_sub(usernames.len());
                    if left == 0 {
                        break;
                    }
                    left.min(DEFAULT_QUERY_LIMIT as usize) as u16
                }
                None => DEFAULT_QUERY_LIMIT,
            };

            // With the parent domain fixed, the query ranges over the next property of the
            // index, the label: Drive answers each contest with its label alone, and starts
            // after a label, not after a [parent domain, label] pair
            let query = VotePollsByDocumentTypeQuery {
                contract_id: dpns_contract_id,
                document_type_name: "domain".to_string(),
                index_name: "parentNameAndLabel".to_string(),
                start_index_values: vec![Value::Text(DPNS_PARENT_DOMAIN.to_string())],
                end_index_values: vec![],
                // false means exclusive (start after, not at)
                start_at_value: start_after.take().map(|name| (Value::Text(name), false)),
                limit: Some(page_limit),
                order_ascending: true,
            };

            let contested_resources = ContestedResource::fetch_many(self, query).await?;
            let read = contested_resources.0.len();
            for contested_resource in contested_resources.0 {
                usernames.push(Self::extract_label_from_contested_resource(
                    contested_resource,
                )?);
            }

            // A short page is the last one
            if read < page_limit as usize {
                break;
            }
            start_after = usernames.last().cloned();
        }

        Ok(usernames)
    }

    /// Get the vote state for a contested DPNS username
    ///
    /// Reads the contenders in identity order, in pages of up to 100 (the most Drive answers to
    /// one query) that each start after the last contender read, until `limit` contenders are
    /// read or none are left. The abstain and lock tallies and the winner come from the first
    /// page: Drive returns the tallies only to a query without a start.
    ///
    /// # Arguments
    ///
    /// * `name` - The username to check: a label or a full name, in any case (e.g. "alice",
    ///   "Alice.DASH", or the normalized "a11ce"). A `.dash` suffix, matched in any case, is
    ///   stripped and the rest normalized (homograph-safe, lowercase) to the contest's index
    ///   value, so all three address the same contest.
    /// * `limit` - Maximum number of contenders to return; `None` returns every contender, and
    ///   `Some(0)` returns an empty state without a request
    ///
    /// # Returns
    ///
    /// Returns the contenders and their vote counts for the username
    pub async fn get_contested_dpns_vote_state(
        &self,
        name: &str,
        limit: Option<u32>,
    ) -> Result<Contenders, Error> {
        let dpns_contract_id = self.get_dpns_contract_id()?;

        let vote_poll = ContestedDocumentResourceVotePoll {
            contract_id: dpns_contract_id,
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec![
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
                Value::Text(normalize_dpns_label(name)),
            ],
        };

        self.fetch_contested_resource_vote_state(&vote_poll, limit)
            .await
    }

    /// The fund a registration of the DPNS name `name` pays to join the name's contest now, or
    /// `None` when the name joins no contest: one the DPNS contract does not contest (today
    /// a name of 20 characters or more, or one with a digit other than `0` and `1`), or an
    /// empty one, for which nothing is read.
    ///
    /// It is the fund [`Sdk::contest_fund_to_join`] reads for the name's `domain` document,
    /// judged contested by the DPNS contract the network stores now, the one a registration
    /// builds its documents against. It is what a registration naming no maximum states
    /// (`RegisterDpnsNameInput::contest_fund`), and it grows with the contest, so a
    /// registration signed later may be charged more.
    ///
    /// # Arguments
    ///
    /// * `name` - The username: a label or a full name, in any case (e.g. "alice",
    ///   "Alice.DASH"). A `.dash` suffix, matched in any case, is stripped and the rest
    ///   normalized (homograph-safe, lowercase), so both address the same contest.
    ///
    /// # Returns
    ///
    /// The fund to join in credits, or `None` when the name joins no contest
    pub async fn dpns_contest_fund_to_join(&self, name: &str) -> Result<Option<Credits>, Error> {
        let normalized_label = normalize_dpns_label(name);
        if normalized_label.is_empty() {
            return Ok(None);
        }

        let dpns_contract = self.fetch_current_dpns_contract().await?;

        // The contenders are read with proofs the SDK verifies under the DPNS contract its
        // context provider resolves, and a provider that was never given DPNS resolves none:
        // give it the contract just proved, as a registration does
        if let Some(provider) = self.context_provider() {
            provider.register_data_contract(Arc::new(dpns_contract.clone()));
        }

        let domain_document_type = dpns_contract
            .document_type_for_name(DPNS_DOMAIN_DOCUMENT_TYPE)
            .map_err(|_| Error::Generic("DPNS domain document type not found".to_string()))?;

        // The contest is resolved on the normalized pair alone, whoever would own the
        // document. A DPNS contract that generates that pair (`generatedFrom`) rebuilds it
        // from `label` and `parentDomainName`, and an older one reads it as given, so all
        // four are set. `label` carries the normalized label, which normalizes to itself:
        // the pair comes out the same under either contract, and the display case of a
        // name does not change its contest
        let domain: Document = DocumentV0 {
            properties: BTreeMap::from([
                (
                    "parentDomainName".to_string(),
                    Value::Text(DPNS_PARENT_DOMAIN.to_string()),
                ),
                (
                    "normalizedParentDomainName".to_string(),
                    Value::Text(DPNS_PARENT_DOMAIN.to_string()),
                ),
                ("label".to_string(), Value::Text(normalized_label.clone())),
                ("normalizedLabel".to_string(), Value::Text(normalized_label)),
            ]),
            ..Default::default()
        }
        .into();

        self.contest_fund_to_join(domain_document_type, &domain)
            .await
    }

    /// Get voters who voted for a specific identity for a contested DPNS username
    ///
    /// Reads the voters in identity order, in pages of up to 100 (the most Drive answers to one
    /// query) that each start after the last voter read, until `limit` voters are read or none
    /// are left.
    ///
    /// Live contests only: the voters are read from the contest's live voting tree, which
    /// finalization deletes once it moves the votes into the contest's stored record. When no
    /// voter is read, the contest's vote state is read too, and a contest that has a winner is
    /// an [`Error::InvalidRequest`] rather than an empty list, so an ended contest never reads
    /// as one nobody voted in. That vote state is read no older than the empty page of
    /// voters; when the nodes keep answering it from an older block, the error is a stale
    /// node one, and the call can be made again.
    ///
    /// The pages are not one block's snapshot, but they never go back: a page after the first
    /// is read at a height not below the page that gave its start, so an older block cannot
    /// end the list early or leave out voters the earlier page already counted past. Nodes
    /// that keep answering it from an older block are the same stale node error.
    ///
    /// # Arguments
    ///
    /// * `name` - The username: a label or a full name, in any case (e.g. "alice",
    ///   "Alice.DASH", or the normalized "a11ce"). A `.dash` suffix, matched in any case, is
    ///   stripped and the rest normalized (homograph-safe, lowercase) to the contest's index
    ///   value, so all three address the same contest.
    /// * `contestant_id` - The identity ID of the contestant
    /// * `limit` - Maximum number of voters to return; `None` returns every voter, and
    ///   `Some(0)` returns no voter without a request
    ///
    /// # Returns
    ///
    /// Returns the masternode voters who voted for this contestant in a live contest, or
    /// [`Error::InvalidRequest`] when the contest has ended. An empty list means no live voter
    /// entries were found: the contest or the contestant may not exist, so it does not show a
    /// live contestant with no votes
    pub async fn get_contested_dpns_voters_for_identity(
        &self,
        name: &str,
        contestant_id: Identifier,
        limit: Option<u32>,
    ) -> Result<Voters, Error> {
        let dpns_contract_id = self.get_dpns_contract_id()?;

        let vote_poll = ContestedDocumentResourceVotePoll {
            contract_id: dpns_contract_id,
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec![
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
                Value::Text(normalize_dpns_label(name)),
            ],
        };

        let mut voters = Voters::default();
        let mut start_at = None;
        let mut last_page_empty = false;
        let mut last_page_height = 0;
        loop {
            let page_limit = match limit {
                Some(limit) => {
                    let left = (limit as usize).saturating_sub(voters.0.len());
                    if left == 0 {
                        break;
                    }
                    left.min(DEFAULT_QUERY_LIMIT as usize) as u16
                }
                None => DEFAULT_QUERY_LIMIT,
            };
            let query = ContestedDocumentVotePollVotesDriveQuery {
                vote_poll: vote_poll.clone(),
                contestant_id,
                start_at,
                limit: Some(page_limit),
                offset: None,
                order_ascending: true,
            };
            // A page continues the one that gave its start, whose height `last_page_height`
            // still is: from an older block it could be short of voters that page already
            // counted, or end the list early
            let (page, metadata): (Voters, _) = read_not_older_than(
                last_page_height,
                |_| false,
                || Voter::fetch_many_with_metadata(self, query.clone(), None),
            )
            .await?;
            let read = page.0.len();
            let last = page.0.last().map(|voter| voter.0);
            last_page_empty = read == 0;
            last_page_height = metadata.height;
            voters.0.extend(page.0);

            // A short page is the last one
            match last {
                Some(last) if read >= page_limit as usize => {
                    start_at = Some((last.to_buffer(), false));
                }
                _ => break,
            }
        }

        // Finalization deletes the live votes, so no voter, or an empty page after earlier
        // ones, can also mean the contest ended. The contest's state is read no older than
        // that empty page: an older read showing it open would not say it still was
        if (voters.0.is_empty() || last_page_empty) && limit != Some(0) {
            let state = self
                .fetch_contested_resource_vote_state_record_since(&vote_poll, last_page_height)
                .await?;
            if state.winner.is_some() {
                return Err(Error::InvalidRequest(format!(
                    "the contest for {name} has ended: its voters are only in the contest's \
                     finalized record, not in the live votes"
                )));
            }
        }

        Ok(voters)
    }

    /// Get all contested DPNS usernames that an identity has voted on
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity ID (typically a masternode ProTxHash)
    /// * `limit` - Maximum number of votes to return
    /// * `offset` - Offset for pagination
    ///
    /// # Returns
    ///
    /// Returns the list of contested DPNS usernames this identity has voted on
    pub async fn get_contested_dpns_identity_votes(
        &self,
        identity_id: Identifier,
        limit: Option<u32>,
        offset: Option<u16>,
    ) -> Result<Vec<ContestedDpnsUsername>, Error> {
        let query = ContestedResourceVotesGivenByIdentityQuery {
            identity_id,
            offset,
            limit: limit.map(|l| l as u16),
            order_ascending: true,
            start_at: None,
        };

        // ContestedResourceIdentityVotes isn't available, so we'll skip this for now
        let _ = query;
        let usernames = Vec::new();

        Ok(usernames)
    }

    /// Get all contested DPNS usernames where an identity is a contender
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity ID to search for
    /// * `limit` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Returns the list of contested DPNS usernames where this identity is competing
    pub async fn get_contested_dpns_usernames_by_identity(
        &self,
        identity_id: Identifier,
        limit: Option<u32>,
    ) -> Result<Vec<ContestedDpnsUsername>, Error> {
        // First, get all contested DPNS usernames
        let all_contested = self
            .get_contested_dpns_normalized_usernames(limit, None)
            .await?;

        let mut usernames_with_identity = Vec::new();

        // Check each contested name to see if our identity is a contender. `buffered` runs a
        // bounded number of contests at once and yields them in name order
        let mut contests = stream::iter(all_contested)
            .map(|contested_label| async move {
                let contenders = self
                    .get_all_contested_dpns_contenders(&contested_label)
                    .await;
                (contested_label, contenders)
            })
            .buffered(DPNS_VOTE_STATE_QUERY_CONCURRENCY);
        while let Some((contested_label, contenders)) = contests.next().await {
            let contenders = contenders?;

            if contenders.contains(&identity_id) {
                usernames_with_identity.push(ContestedDpnsUsername {
                    normalized_label: contested_label.to_lowercase(),
                    label: contested_label,
                    contenders,
                });
            }
        }

        Ok(usernames_with_identity)
    }

    /// Every contender of the contest for `label`, in identity order. A contest holds up to
    /// `max_contenders_per_contest` (1,000) contenders and Drive answers at most 100 per query,
    /// so they are read in pages of 100 that each start after the last contender read; every
    /// request names its count, so its proof is verified against the page Drive proved.
    async fn get_all_contested_dpns_contenders(
        &self,
        label: &str,
    ) -> Result<Vec<Identifier>, Error> {
        let vote_poll = ContestedDocumentResourceVotePoll {
            contract_id: self.get_dpns_contract_id()?,
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec![
                Value::Text(DPNS_PARENT_DOMAIN.to_string()),
                Value::Text(label.to_string()),
            ],
        };

        let mut contenders: Vec<Identifier> = Vec::new();
        let mut start_at = None;
        loop {
            let page = ContenderWithSerializedDocument::fetch_many(
                self,
                ContestedDocumentVotePollDriveQuery {
                    vote_poll: vote_poll.clone(),
                    result_type: ContestedDocumentVotePollDriveQueryResultType::VoteTally,
                    offset: None,
                    limit: Some(DEFAULT_QUERY_LIMIT),
                    start_at,
                    allow_include_locked_and_abstaining_vote_tally: false,
                },
            )
            .await?;
            let read = page.contenders.len();
            contenders.extend(page.contenders.into_keys());

            // A short page is the last one
            match contenders.last() {
                Some(last) if read >= DEFAULT_QUERY_LIMIT as usize => {
                    start_at = Some((last.to_buffer(), false));
                }
                _ => break,
            }
        }

        Ok(contenders)
    }

    /// The label of a contested resource of the `parentNameAndLabel` index queried with the
    /// parent domain fixed: Drive answers with the value of the label property alone, as text.
    /// Anything else means the query and Drive disagree on the index, so it is an error rather
    /// than a name left out.
    fn extract_label_from_contested_resource(resource: ContestedResource) -> Result<String, Error> {
        match resource.0 {
            Value::Text(label) => Ok(label),
            other => Err(Error::InvalidProvedResponse(format!(
                "expected a contested DPNS name to be text, got {other:?}"
            ))),
        }
    }

    // Helper function to extract label from index values
    #[allow(dead_code)]
    fn extract_label_from_index_values(index_values: &[Vec<u8>]) -> Option<String> {
        if index_values.len() >= 2 {
            String::from_utf8(index_values[1].clone()).ok()
        } else {
            None
        }
    }

    /// Get contested usernames that are not yet resolved
    ///
    /// This method fetches all currently contested DPNS usernames that haven't been resolved yet.
    /// It gets current contests and returns the contenders and end time for each unresolved name.
    ///
    /// # Arguments
    ///
    /// * `limit` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Returns a map of contested but unresolved DPNS usernames to their contest info (contenders and end time)
    pub async fn get_contested_non_resolved_usernames(
        &self,
        limit: Option<u32>,
    ) -> Result<BTreeMap<String, ContestInfo>, Error> {
        self.non_resolved_dpns_contests(limit, true).await
    }

    /// `skip_failed`: leave out a name whose vote state cannot be read,
    /// rather than fail.
    async fn non_resolved_dpns_contests(
        &self,
        limit: Option<u32>,
        skip_failed: bool,
    ) -> Result<BTreeMap<String, ContestInfo>, Error> {
        // First, get all current DPNS contests (returns BTreeMap<String, TimestampMillis>)
        let current_contests = self
            .get_current_dpns_contests(None, None, Some(100))
            .await?;

        // Check each name to see if it's resolved and collect contenders with
        // end times. `buffered` runs a bounded number of requests concurrently
        // while yielding them in the BTreeMap's deterministic name order. That
        // preserves the old limit semantics (the first N unresolved names) and
        // avoids an unbounded burst against DAPI.
        let mut non_resolved_names: BTreeMap<String, ContestInfo> = BTreeMap::new();
        let vote_states = stream::iter(current_contests).map(|(name, end_time)| async move {
            let state = self.get_contested_dpns_vote_state(&name, None).await;
            (name, end_time, state)
        });
        let mut vote_states = vote_states.buffered(DPNS_VOTE_STATE_QUERY_CONCURRENCY);

        while let Some((name, end_time, state)) = vote_states.next().await {
            match state {
                Ok(contenders) => {
                    // Check if there's a winner - if not, it's unresolved
                    if contenders.winner.is_none() {
                        non_resolved_names.insert(
                            name,
                            ContestInfo {
                                contenders,
                                end_time,
                            },
                        );
                    }
                }
                Err(_) if skip_failed => {}
                Err(error) => return Err(error),
            }

            // Check if we've reached the limit
            if let Some(limit) = limit {
                if non_resolved_names.len() >= limit as usize {
                    break;
                }
            }
        }

        Ok(non_resolved_names)
    }

    /// Get non-resolved DPNS contests for a specific identity
    ///
    /// This method fetches all currently contested DPNS usernames that haven't been resolved yet
    /// and filters them to only include contests where the specified identity is a contender.
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity ID to filter contests for
    /// * `limit` - Maximum number of results to return
    ///
    /// # Returns
    ///
    /// Returns a map of contested but unresolved DPNS usernames (where the identity is a contender) to their contenders
    pub async fn get_non_resolved_dpns_contests_for_identity(
        &self,
        identity_id: Identifier,
        limit: Option<u32>,
    ) -> Result<BTreeMap<String, ContestInfo>, Error> {
        self.non_resolved_dpns_contests_for_identity(identity_id, limit, true)
            .await
    }

    /// [`Self::get_non_resolved_dpns_contests_for_identity`], failing when a
    /// contest's vote state cannot be read instead of leaving the contest out.
    pub async fn get_non_resolved_dpns_contests_for_identity_strict(
        &self,
        identity_id: Identifier,
        limit: Option<u32>,
    ) -> Result<BTreeMap<String, ContestInfo>, Error> {
        self.non_resolved_dpns_contests_for_identity(identity_id, limit, false)
            .await
    }

    async fn non_resolved_dpns_contests_for_identity(
        &self,
        identity_id: Identifier,
        limit: Option<u32>,
        skip_failed: bool,
    ) -> Result<BTreeMap<String, ContestInfo>, Error> {
        // First, get all non-resolved contests
        let all_non_resolved = self.non_resolved_dpns_contests(limit, skip_failed).await?;

        // Filter to only include contests where the identity is a contender
        let mut identity_contests: BTreeMap<String, ContestInfo> = BTreeMap::new();

        for (name, contest_info) in all_non_resolved {
            // Check if the identity is among the contenders
            let is_contender = contest_info
                .contenders
                .contenders
                .iter()
                .any(|(contender_id, _)| contender_id == &identity_id);

            if is_contender {
                identity_contests.insert(name, contest_info);
            }
        }

        Ok(identity_contests)
    }

    /// Get current DPNS contests (active vote polls)
    ///
    /// This method fetches all currently active DPNS username contests by querying
    /// vote polls by their end date. It automatically paginates through all results
    /// if there are more than the limit.
    ///
    /// # Arguments
    ///
    /// * `start_time` - Optional start time to filter contests (in milliseconds)
    /// * `end_time` - Optional end time to filter contests (in milliseconds)
    /// * `limit` - Maximum number of results per query (defaults to 100)
    ///
    /// # Returns
    ///
    /// Returns a map of contested DPNS names to their end timestamps
    pub async fn get_current_dpns_contests(
        &self,
        start_time: Option<TimestampMillis>,
        end_time: Option<TimestampMillis>,
        limit: Option<u16>,
    ) -> Result<BTreeMap<String, TimestampMillis>, Error> {
        let dpns_contract_id = self.get_dpns_contract_id()?;
        // Zero asks for nothing. Checked here because an empty page read at a small limit is
        // read again at the default one below.
        if limit == Some(0) {
            return Ok(BTreeMap::new());
        }
        let mut query_limit = limit.unwrap_or(DEFAULT_QUERY_LIMIT);
        let mut name_to_end_time: BTreeMap<String, TimestampMillis> = BTreeMap::new();
        let mut current_start_time = start_time.map(|t| (t, true));

        // A proved query takes no offset, so the pages follow the end dates. The limit counts
        // the polls of every kind, and also each empty end date tree in range, which returns no
        // row: a page can be cut short with fewer polls than the limit, so only an empty page
        // ends the listing.
        loop {
            let result = self
                .fetch_vote_polls_by_end_date(current_start_time, end_time, query_limit)
                .await?;
            let Some(&(last_ts, _)) = result.0.last() else {
                // Empty end date trees alone can fill a page and leave it empty. Before ending,
                // read on at the largest page, which only that many empty end dates in a row
                // would leave empty too (each block sweeps the first due ones away).
                if query_limit < DEFAULT_QUERY_LIMIT {
                    query_limit = DEFAULT_QUERY_LIMIT;
                    continue;
                }
                break;
            };
            let polls_in_page: usize = result.0.iter().map(|(_, polls)| polls.len()).sum();
            let single_end_date = result.0.len() == 1;
            record_dpns_contests(&mut name_to_end_time, dpns_contract_id, result);

            if single_end_date && polls_in_page >= query_limit as usize {
                // This end date alone filled the page, so the limit may have cut it, and a
                // proved query cannot continue within one end date: read it again from that end
                // date at the largest limit (nothing before it in range held a poll), or refuse
                // rather than leave contests out.
                if query_limit >= DEFAULT_QUERY_LIMIT {
                    return Err(too_many_vote_polls_at_end_date(last_ts));
                }
                query_limit = DEFAULT_QUERY_LIMIT;
                current_start_time = Some((last_ts, true));
                continue;
            }

            match next_vote_polls_page_start(current_start_time, last_ts, end_time) {
                Some(next_start_time) => current_start_time = Some(next_start_time),
                None => break,
            }
        }

        Ok(name_to_end_time)
    }
}

impl Sdk {
    /// One proved page of vote polls by end date, from `start_time` up to `end_time` included.
    async fn fetch_vote_polls_by_end_date(
        &self,
        start_time: Option<(TimestampMillis, bool)>,
        end_time: Option<TimestampMillis>,
        limit: u16,
    ) -> Result<VotePollsGroupedByTimestamp, Error> {
        let query = VotePollsByEndDateDriveQuery {
            start_time,
            end_time: end_time.map(|t| (t, true)),
            limit: Some(limit),
            offset: None,
            order_ascending: true,
        };
        VotePoll::fetch_many(self, query).await
    }
}

/// Adds the DPNS name contests of a page to `name_to_end_time`; other contests and yes/no polls,
/// which share the end date index, are skipped. A name seen twice is just written again.
fn record_dpns_contests(
    name_to_end_time: &mut BTreeMap<String, TimestampMillis>,
    dpns_contract_id: Identifier,
    page: VotePollsGroupedByTimestamp,
) {
    for (timestamp, polls) in page.0 {
        for poll in polls {
            let VotePoll::ContestedDocumentResourceVotePoll(contested_poll) = poll else {
                continue;
            };
            if contested_poll.contract_id == dpns_contract_id
                && contested_poll.document_type_name == "domain"
            {
                // Extract the contested name from index_values
                if let Some(Value::Text(label)) = contested_poll.index_values.get(1) {
                    name_to_end_time.insert(label.clone(), timestamp);
                }
            }
        }
    }
}

/// The error for an end date that holds at least as many vote polls as one page can carry, so
/// that its contests cannot all be listed.
fn too_many_vote_polls_at_end_date(end_date: TimestampMillis) -> Error {
    Error::Generic(format!(
        "at least {DEFAULT_QUERY_LIMIT} vote polls end at {end_date}, more than \
         one page of vote polls by end date can list"
    ))
}

/// Where the page after one that ended at `last_end_date` starts, or `None` when nothing is left.
///
/// The limit may have cut the last end date short, so the next page starts at it again. A page
/// that started at that end date held only it, all of it, so the next one starts past it, unless
/// it is the caller's end time: a range starting past its own end is refused.
fn next_vote_polls_page_start(
    page_start_time: Option<(TimestampMillis, bool)>,
    last_end_date: TimestampMillis,
    end_time: Option<TimestampMillis>,
) -> Option<(TimestampMillis, bool)> {
    if page_start_time != Some((last_end_date, true)) {
        Some((last_end_date, true))
    } else if end_time == Some(last_end_date) {
        None
    } else {
        Some((last_end_date, false))
    }
}

#[cfg(test)]
mod vote_polls_by_end_date_paging_tests {
    use super::next_vote_polls_page_start;

    #[test]
    fn should_start_the_next_page_at_the_last_end_date_again() {
        assert_eq!(next_vote_polls_page_start(None, 10, None), Some((10, true)));
        assert_eq!(
            next_vote_polls_page_start(Some((5, true)), 10, Some(20)),
            Some((10, true))
        );
    }

    #[test]
    fn should_move_past_an_end_date_a_page_held_alone() {
        assert_eq!(
            next_vote_polls_page_start(Some((10, true)), 10, None),
            Some((10, false))
        );
        assert_eq!(
            next_vote_polls_page_start(Some((10, true)), 10, Some(20)),
            Some((10, false))
        );
    }

    #[test]
    fn should_stop_past_the_end_time_instead_of_asking_for_an_empty_range() {
        // A start past the end time at the same instant is refused by the query.
        assert_eq!(
            next_vote_polls_page_start(Some((20, true)), 20, Some(20)),
            None
        );
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::error::StaleNodeError;
    use crate::sdk::test::expect_epoch_refresh;
    use crate::SdkBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use dpp::voting::contender_structs::ContenderWithSerializedDocumentV0;
    use dpp::voting::vote_info_storage::contested_document_vote_poll_winner_info::ContestedDocumentVotePollWinnerInfo;
    use drive_proof_verifier::types::ContestedResources;

    fn mock_sdk() -> Sdk {
        SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk")
    }

    /// Contested names sort as their numbers do
    fn name(n: usize) -> String {
        format!("name{n:03}")
    }

    fn names(from: usize, to: usize) -> Vec<String> {
        (from..to).map(name).collect()
    }

    /// The query reading the contested names after `start_after`, built here rather than with
    /// the code under test, so a request shaped differently matches no expectation
    fn names_page_query(
        sdk: &Sdk,
        start_after: Option<&str>,
        limit: u16,
    ) -> VotePollsByDocumentTypeQuery {
        VotePollsByDocumentTypeQuery {
            contract_id: sdk
                .get_dpns_contract_id()
                .expect("expected the dpns contract id"),
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            start_index_values: vec![Value::Text("dash".to_string())],
            end_index_values: vec![],
            start_at_value: start_after.map(|name| (Value::Text(name.to_string()), false)),
            limit: Some(limit),
            order_ascending: true,
        }
    }

    /// Drive's answer to a names query: each contest as its label alone
    fn names_page(labels: &[String]) -> ContestedResources {
        labels
            .iter()
            .map(|label| ContestedResource(Value::Text(label.clone())))
            .collect()
    }

    async fn expect_names_page(
        sdk: &mut Sdk,
        start_after: Option<&str>,
        limit: u16,
        labels: &[String],
    ) {
        let query = names_page_query(sdk, start_after, limit);
        sdk.mock()
            .expect_fetch_many::<Identifier, ContestedResource, _, ContestedResources>(
                query,
                Some(names_page(labels)),
            )
            .await
            .expect("expected to register the page");
    }

    #[tokio::test]
    async fn should_read_every_contested_name_once_across_pages() {
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, None, 100, &names(0, 100)).await;
        expect_names_page(&mut sdk, Some(&name(99)), 100, &names(100, 200)).await;
        expect_names_page(&mut sdk, Some(&name(199)), 100, &names(200, 250)).await;

        let usernames = sdk
            .get_contested_dpns_normalized_usernames(None, None)
            .await
            .expect("expected every page to answer");

        assert_eq!(usernames, names(0, 250));
    }

    #[tokio::test]
    async fn should_stop_at_an_empty_page_after_a_full_one() {
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, None, 100, &names(0, 100)).await;
        expect_names_page(&mut sdk, Some(&name(99)), 100, &[]).await;

        let usernames = sdk
            .get_contested_dpns_normalized_usernames(None, None)
            .await
            .expect("expected both pages to answer");

        assert_eq!(usernames, names(0, 100));
    }

    #[tokio::test]
    async fn should_read_a_limit_over_100_in_pages_of_at_most_100() {
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, None, 100, &names(0, 100)).await;
        expect_names_page(&mut sdk, Some(&name(99)), 50, &names(100, 150)).await;

        let usernames = sdk
            .get_contested_dpns_normalized_usernames(Some(150), None)
            .await
            .expect("expected both pages to answer");

        assert_eq!(usernames, names(0, 150));
    }

    #[tokio::test]
    async fn should_start_after_the_given_name() {
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, Some(&name(41)), 5, &names(42, 47)).await;

        let usernames = sdk
            .get_contested_dpns_normalized_usernames(Some(5), Some(name(41)))
            .await
            .expect("expected the page to answer");

        assert_eq!(usernames, names(42, 47));
    }

    #[tokio::test]
    async fn should_list_no_current_contests_for_a_zero_limit_without_asking() {
        // No expectation is registered, so any request would fail.
        let sdk = mock_sdk();

        let contests = sdk
            .get_current_dpns_contests(None, None, Some(0))
            .await
            .expect("expected a zero limit to answer without a request");

        assert!(contests.is_empty());
    }

    #[test]
    fn should_extract_a_label_answered_as_text() {
        let label = Sdk::extract_label_from_contested_resource(ContestedResource(Value::Text(
            "alice".to_string(),
        )))
        .expect("expected a text label");

        assert_eq!(label, "alice");
    }

    #[test]
    fn should_refuse_a_contested_resource_that_is_not_text() {
        let error =
            Sdk::extract_label_from_contested_resource(ContestedResource(Value::Array(vec![
                Value::Text("dash".to_string()),
                Value::Text("alice".to_string()),
            ])))
            .expect_err("expected an array to be refused");

        assert!(matches!(error, Error::InvalidProvedResponse(_)));
    }

    /// Identity `n`: identities sort as their numbers do
    fn contender(n: u16) -> Identifier {
        let mut id = [0u8; 32];
        id[30..].copy_from_slice(&n.to_be_bytes());
        Identifier::new(id)
    }

    fn contenders(from: u16, to: u16) -> Vec<Identifier> {
        (from..to).map(contender).collect()
    }

    /// The page of contenders of the contest for `label` after `start_after`, built here rather
    /// than with the code under test, so a request shaped differently (one without a count, or
    /// a cursor that is not the last contender, exclusive) matches no expectation
    async fn expect_contenders_page(
        sdk: &mut Sdk,
        label: &str,
        start_after: Option<Identifier>,
        page: &[Identifier],
    ) {
        let query = ContestedDocumentVotePollDriveQuery {
            vote_poll: ContestedDocumentResourceVotePoll {
                contract_id: sdk
                    .get_dpns_contract_id()
                    .expect("expected the dpns contract id"),
                document_type_name: "domain".to_string(),
                index_name: "parentNameAndLabel".to_string(),
                index_values: vec![
                    Value::Text("dash".to_string()),
                    Value::Text(label.to_string()),
                ],
            },
            result_type: ContestedDocumentVotePollDriveQueryResultType::VoteTally,
            allow_include_locked_and_abstaining_vote_tally: false,
            start_at: start_after.map(|id| (id.to_buffer(), false)),
            limit: Some(100),
            offset: None,
        };
        let page = Contenders::from_iter(page.iter().map(|&identity_id| {
            (
                identity_id,
                Some(ContenderWithSerializedDocument::V0(
                    ContenderWithSerializedDocumentV0 {
                        identity_id,
                        serialized_document: None,
                        vote_tally: Some(0),
                    },
                )),
            )
        }));
        sdk.mock()
            .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
                query,
                Some(page),
            )
            .await
            .expect("expected to register the page of contenders");
    }

    #[tokio::test]
    async fn should_list_the_contested_names_an_identity_contends_for() {
        let identity = contender(1);
        let other = contender(2);
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, None, 100, &names(0, 3)).await;
        expect_contenders_page(&mut sdk, &name(0), None, &[other]).await;
        expect_contenders_page(&mut sdk, &name(1), None, &[identity, other]).await;
        expect_contenders_page(&mut sdk, &name(2), None, &[identity]).await;

        let usernames = sdk
            .get_contested_dpns_usernames_by_identity(identity, None)
            .await
            .expect("expected every query to answer");

        let labels: Vec<&str> = usernames.iter().map(|u| u.label.as_str()).collect();
        assert_eq!(labels, [name(1), name(2)]);
        assert_eq!(usernames[0].contenders, [identity, other]);
        assert_eq!(usernames[1].contenders, [identity]);
    }

    /// A contest holds up to 1,000 contenders and Drive answers 100 per query: an identity past
    /// the first 100 is found, and the name lists every contender
    #[tokio::test]
    async fn should_find_an_identity_past_the_first_100_contenders() {
        let identity = contender(150);
        let mut sdk = mock_sdk();
        expect_names_page(&mut sdk, None, 100, &names(0, 2)).await;
        // 160 contenders, the identity on the second page
        expect_contenders_page(&mut sdk, &name(0), None, &contenders(0, 100)).await;
        expect_contenders_page(
            &mut sdk,
            &name(0),
            Some(contender(99)),
            &contenders(100, 160),
        )
        .await;
        // Exactly one full page, without the identity
        expect_contenders_page(&mut sdk, &name(1), None, &contenders(200, 300)).await;
        expect_contenders_page(&mut sdk, &name(1), Some(contender(299)), &[]).await;

        let usernames = sdk
            .get_contested_dpns_usernames_by_identity(identity, None)
            .await
            .expect("expected every page to answer");

        assert_eq!(usernames.len(), 1);
        assert_eq!(usernames[0].label, name(0));
        assert_eq!(usernames[0].contenders, contenders(0, 160));
    }

    /// The vote state page of the contest for `label` after `start_after`; only a page without
    /// a start carries the abstain and lock tallies
    async fn expect_vote_state_page(
        sdk: &mut Sdk,
        label: &str,
        start_after: Option<Identifier>,
        limit: u16,
        page: &[Identifier],
    ) {
        expect_vote_state_page_with_winner(sdk, label, start_after, limit, page, None).await;
    }

    /// [`expect_vote_state_page`] of a contest whose page names `winner`
    async fn expect_vote_state_page_with_winner(
        sdk: &mut Sdk,
        label: &str,
        start_after: Option<Identifier>,
        limit: u16,
        page: &[Identifier],
        winner: Option<(ContestedDocumentVotePollWinnerInfo, BlockInfo)>,
    ) {
        let query = ContestedDocumentVotePollDriveQuery {
            vote_poll: ContestedDocumentResourceVotePoll {
                contract_id: sdk
                    .get_dpns_contract_id()
                    .expect("expected the dpns contract id"),
                document_type_name: "domain".to_string(),
                index_name: "parentNameAndLabel".to_string(),
                index_values: vec![
                    Value::Text("dash".to_string()),
                    Value::Text(label.to_string()),
                ],
            },
            result_type: ContestedDocumentVotePollDriveQueryResultType::DocumentsAndVoteTally,
            allow_include_locked_and_abstaining_vote_tally: true,
            start_at: start_after.map(|id| (id.to_buffer(), false)),
            limit: Some(limit),
            offset: None,
        };
        let first = start_after.is_none();
        let page = Contenders {
            winner,
            contenders: page
                .iter()
                .map(|&identity_id| {
                    (
                        identity_id,
                        ContenderWithSerializedDocument::V0(ContenderWithSerializedDocumentV0 {
                            identity_id,
                            serialized_document: None,
                            vote_tally: Some(1),
                        }),
                    )
                })
                .collect(),
            abstain_vote_tally: first.then_some(7),
            lock_vote_tally: first.then_some(8),
        };
        sdk.mock()
            .expect_fetch_many::<_, ContenderWithSerializedDocument, _, Contenders>(
                query,
                Some(page),
            )
            .await
            .expect("expected to register the vote state page");
    }

    /// A contest holds up to 1,000 contenders and Drive answers 100 per query: every contender
    /// is read, and the tallies of the first page are kept
    #[tokio::test]
    async fn should_read_every_contender_of_a_vote_state_across_pages() {
        let mut sdk = mock_sdk();
        expect_vote_state_page(&mut sdk, "a11ce", None, 100, &contenders(0, 100)).await;
        expect_vote_state_page(
            &mut sdk,
            "a11ce",
            Some(contender(99)),
            100,
            &contenders(100, 160),
        )
        .await;

        let state = sdk
            .get_contested_dpns_vote_state("a11ce", None)
            .await
            .expect("expected both pages to answer");

        assert_eq!(
            state.contenders.keys().copied().collect::<Vec<_>>(),
            contenders(0, 160)
        );
        assert_eq!(
            (state.abstain_vote_tally, state.lock_vote_tally),
            (Some(7), Some(8))
        );
    }

    #[tokio::test]
    async fn should_read_a_vote_state_limit_over_100_in_pages_of_at_most_100() {
        let mut sdk = mock_sdk();
        expect_vote_state_page(&mut sdk, "a11ce", None, 100, &contenders(0, 100)).await;
        expect_vote_state_page(
            &mut sdk,
            "a11ce",
            Some(contender(99)),
            20,
            &contenders(100, 120),
        )
        .await;

        let state = sdk
            .get_contested_dpns_vote_state("a11ce", Some(120))
            .await
            .expect("expected both pages to answer");

        assert_eq!(state.contenders.len(), 120);
        assert_eq!(
            (state.abstain_vote_tally, state.lock_vote_tally),
            (Some(7), Some(8))
        );
    }

    #[tokio::test]
    async fn should_read_a_vote_state_limit_of_at_most_100_in_one_page() {
        let mut sdk = mock_sdk();
        expect_vote_state_page(&mut sdk, "a11ce", None, 10, &contenders(0, 10)).await;

        let state = sdk
            .get_contested_dpns_vote_state("a11ce", Some(10))
            .await
            .expect("expected the page to answer");

        assert_eq!(state.contenders.len(), 10);
    }

    /// A full name in any case addresses the contest of its normalized label
    #[tokio::test]
    async fn should_read_the_vote_state_of_a_full_name_from_its_normalized_label() {
        let mut sdk = mock_sdk();
        expect_vote_state_page(&mut sdk, "a11ce", None, 10, &contenders(0, 10)).await;

        let state = sdk
            .get_contested_dpns_vote_state("Alice.DASH", Some(10))
            .await
            .expect("expected the page of the normalized label to answer");

        assert_eq!(state.contenders.len(), 10);
    }

    /// The query for the page of voters for `contestant` in the contest for `label` after
    /// `start_after`, built here rather than with the code under test
    fn voters_page_query(
        sdk: &Sdk,
        label: &str,
        contestant: Identifier,
        start_after: Option<Identifier>,
        limit: u16,
    ) -> ContestedDocumentVotePollVotesDriveQuery {
        ContestedDocumentVotePollVotesDriveQuery {
            vote_poll: ContestedDocumentResourceVotePoll {
                contract_id: sdk
                    .get_dpns_contract_id()
                    .expect("expected the dpns contract id"),
                document_type_name: "domain".to_string(),
                index_name: "parentNameAndLabel".to_string(),
                index_values: vec![
                    Value::Text("dash".to_string()),
                    Value::Text(label.to_string()),
                ],
            },
            contestant_id: contestant,
            start_at: start_after.map(|id| (id.to_buffer(), false)),
            limit: Some(limit),
            offset: None,
            order_ascending: true,
        }
    }

    /// Registers `page` as the answer to [`voters_page_query`]
    async fn expect_voters_page(
        sdk: &mut Sdk,
        label: &str,
        contestant: Identifier,
        start_after: Option<Identifier>,
        limit: u16,
        page: &[Identifier],
    ) {
        let query = voters_page_query(sdk, label, contestant, start_after, limit);
        let page = Voters::from_iter(page.iter().copied().map(Voter));
        sdk.mock()
            .expect_fetch_many::<usize, Voter, _, Voters>(query, Some(page))
            .await
            .expect("expected to register the page of voters");
    }

    /// Every voter is read across pages of 100, and a full name addresses the contest of its
    /// normalized label
    #[tokio::test]
    async fn should_read_every_voter_of_a_full_name_across_pages() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            None,
            100,
            &contenders(0, 100),
        )
        .await;
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            Some(contender(99)),
            100,
            &contenders(100, 130),
        )
        .await;

        let voters = sdk
            .get_contested_dpns_voters_for_identity("Alice.DASH", contestant, None)
            .await
            .expect("expected both pages to answer");

        assert_eq!(
            voters.0.iter().map(|voter| voter.0).collect::<Vec<_>>(),
            contenders(0, 130)
        );
    }

    #[tokio::test]
    async fn should_read_a_voters_limit_over_100_in_pages_of_at_most_100() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            None,
            100,
            &contenders(0, 100),
        )
        .await;
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            Some(contender(99)),
            20,
            &contenders(100, 120),
        )
        .await;

        let voters = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, Some(120))
            .await
            .expect("expected both pages to answer");

        assert_eq!(voters.0.len(), 120);
    }

    /// A contender nobody voted for in a live contest has no voters, which is not an error
    #[tokio::test]
    async fn should_read_no_voters_for_an_open_contender_without_votes() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(&mut sdk, "a11ce", contestant, None, 100, &[]).await;
        expect_vote_state_page(&mut sdk, "a11ce", None, 1, &[contestant]).await;

        let voters = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, None)
            .await
            .expect("expected an open contest without votes to answer");

        assert!(voters.0.is_empty());
    }

    /// Finalization moves the voters into the contest's stored record and deletes the live
    /// votes: an ended contest is refused rather than read as one nobody voted in
    #[tokio::test]
    async fn should_refuse_the_voters_of_a_finalized_contest() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(&mut sdk, "a11ce", contestant, None, 100, &[]).await;
        expect_vote_state_page_with_winner(
            &mut sdk,
            "a11ce",
            None,
            1,
            &[contestant],
            Some((
                ContestedDocumentVotePollWinnerInfo::WonByIdentity(contestant),
                BlockInfo::default(),
            )),
        )
        .await;

        let error = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, None)
            .await
            .expect_err("expected an ended contest to be refused");

        assert!(
            matches!(&error, Error::InvalidRequest(reason) if reason.contains("has ended")),
            "expected an invalid request saying the contest ended, got {error:?}"
        );
    }

    /// The first page is full at block 11, and the page after it is only answered from block
    /// 10, where it holds two voters: block 10 may hold fewer voters after the start than
    /// block 11 does, so the short page does not end the list and nothing is returned
    #[tokio::test]
    async fn should_refuse_a_voters_page_older_than_the_page_that_gave_its_start() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            None,
            100,
            &contenders(0, 100),
        )
        .await;
        expect_voters_page(
            &mut sdk,
            "a11ce",
            contestant,
            Some(contender(99)),
            100,
            &contenders(100, 102),
        )
        .await;
        let first_page = voters_page_query(&sdk, "a11ce", contestant, None, 100);
        sdk.mock()
            .set_response_height(10)
            .set_response_height_for_many::<usize, Voter, _, Voters>(first_page, 11);

        let error = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, None)
            .await
            .expect_err("expected the older page to be refused");

        assert!(
            matches!(
                &error,
                Error::StaleNode(StaleNodeError::Height {
                    expected_height: 11,
                    received_height: 10,
                    ..
                })
            ),
            "expected a stale node error, got {error:?}"
        );
    }

    /// The votes are gone at block 11, and the contest's state is only answered from block
    /// 10, where it still shows open: that read cannot say the contest is open at block 11
    #[tokio::test]
    async fn should_refuse_an_open_vote_state_older_than_the_empty_voters_page() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(&mut sdk, "a11ce", contestant, None, 100, &[]).await;
        expect_vote_state_page(&mut sdk, "a11ce", None, 1, &[contestant]).await;
        sdk.mock()
            .set_response_height_of::<Voters>(11)
            .set_response_height_of::<Contenders>(10);

        let error = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, None)
            .await
            .expect_err("expected the older vote state to be refused");

        assert!(
            matches!(
                &error,
                Error::StaleNode(StaleNodeError::Height {
                    expected_height: 11,
                    received_height: 10,
                    ..
                })
            ),
            "expected a stale node error, got {error:?}"
        );
    }

    /// A contest that ended stays ended, so a record naming a winner is taken from an older
    /// block than the empty page of voters
    #[tokio::test]
    async fn should_refuse_the_voters_of_a_contest_an_older_block_shows_finalized() {
        let contestant = contender(999);
        let mut sdk = mock_sdk();
        expect_voters_page(&mut sdk, "a11ce", contestant, None, 100, &[]).await;
        expect_vote_state_page_with_winner(
            &mut sdk,
            "a11ce",
            None,
            1,
            &[contestant],
            Some((
                ContestedDocumentVotePollWinnerInfo::WonByIdentity(contestant),
                BlockInfo::default(),
            )),
        )
        .await;
        sdk.mock()
            .set_response_height_of::<Voters>(11)
            .set_response_height_of::<Contenders>(10);

        let error = sdk
            .get_contested_dpns_voters_for_identity("a11ce", contestant, None)
            .await
            .expect_err("expected an ended contest to be refused");

        assert!(
            matches!(&error, Error::InvalidRequest(reason) if reason.contains("has ended")),
            "expected an invalid request saying the contest ended, got {error:?}"
        );
    }

    #[tokio::test]
    async fn should_read_no_voters_for_a_zero_limit_without_asking() {
        // No expectation is registered, so any request would fail.
        let sdk = mock_sdk();

        let voters = sdk
            .get_contested_dpns_voters_for_identity("alice", contender(1), Some(0))
            .await
            .expect("expected a zero limit to answer without a request");

        assert!(voters.0.is_empty());
    }

    /// One page of vote polls by end date, all of them the DPNS contests for `labels`
    async fn expect_end_date_page(
        sdk: &mut Sdk,
        start_time: Option<(TimestampMillis, bool)>,
        end_date: TimestampMillis,
        labels: &[&str],
    ) {
        let contract_id = sdk
            .get_dpns_contract_id()
            .expect("expected the dpns contract id");
        let polls = labels
            .iter()
            .map(|label| {
                VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
                    contract_id,
                    document_type_name: "domain".to_string(),
                    index_name: "parentNameAndLabel".to_string(),
                    index_values: vec![
                        Value::Text("dash".to_string()),
                        Value::Text(label.to_string()),
                    ],
                })
            })
            .collect::<Vec<_>>();
        let page = VotePollsGroupedByTimestamp(if polls.is_empty() {
            vec![]
        } else {
            vec![(end_date, polls)]
        });
        let query = VotePollsByEndDateDriveQuery {
            start_time,
            end_time: None,
            limit: Some(100),
            offset: None,
            order_ascending: true,
        };
        sdk.mock()
            .expect_fetch_many::<_, VotePoll, _, VotePollsGroupedByTimestamp>(query, Some(page))
            .await
            .expect("expected to register the page of vote polls");
    }

    /// The contest is listed but its vote state cannot be read (no expectation answers it): the
    /// strict read fails, where the best-effort one leaves the contest out
    #[tokio::test]
    async fn should_fail_a_strict_contest_read_whose_vote_state_fails() {
        let identity = contender(1);
        let mut sdk = mock_sdk();
        expect_end_date_page(&mut sdk, None, 50, &["alice"]).await;
        expect_end_date_page(&mut sdk, Some((50, true)), 50, &["alice"]).await;
        expect_end_date_page(&mut sdk, Some((50, false)), 50, &[]).await;

        assert!(sdk
            .get_non_resolved_dpns_contests_for_identity_strict(identity, None)
            .await
            .is_err());
        let contests = sdk
            .get_non_resolved_dpns_contests_for_identity(identity, None)
            .await
            .expect("expected the best-effort read to answer");
        assert!(contests.is_empty());
    }

    /// Answers the fetch of the DPNS contract the network stores, and the refresh that fetch
    /// makes first
    async fn expect_network_dpns(sdk: &mut Sdk) {
        expect_epoch_refresh(sdk).await;
        let stored = load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("expected the DPNS contract to load");
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored))
            .await
            .expect("expected to register the DPNS contract");
    }

    /// The contest fund of the protocol version `sdk` holds, before any doubling
    fn contest_fund(sdk: &Sdk) -> Credits {
        sdk.version()
            .fee_version
            .vote_resolution_fund_fees
            .contested_document_vote_resolution_fund_required_amount
    }

    /// A full name in any case addresses the contest of its normalized label (`Alice.DASH` is
    /// `a11ce`), and a contest nobody doubled yet costs the contest's fund
    #[tokio::test]
    async fn should_read_the_fund_to_join_a_contested_dpns_name() {
        let mut sdk = mock_sdk();
        expect_network_dpns(&mut sdk).await;
        expect_contenders_page(&mut sdk, "a11ce", None, &contenders(0, 3)).await;

        let fund = sdk
            .dpns_contest_fund_to_join("Alice.DASH")
            .await
            .expect("expected to read the fund to join");

        assert_eq!(fund, Some(contest_fund(&sdk)));
    }

    /// A contest of 250 contenders, read page by page, costs twice the contest's fund
    #[tokio::test]
    async fn should_read_the_doubled_fund_to_join_a_dpns_contest_of_250_contenders() {
        let mut sdk = mock_sdk();
        expect_network_dpns(&mut sdk).await;
        expect_contenders_page(&mut sdk, "a11ce", None, &contenders(0, 100)).await;
        expect_contenders_page(
            &mut sdk,
            "a11ce",
            Some(contender(99)),
            &contenders(100, 200),
        )
        .await;
        expect_contenders_page(
            &mut sdk,
            "a11ce",
            Some(contender(199)),
            &contenders(200, 250),
        )
        .await;

        let fund = sdk
            .dpns_contest_fund_to_join("alice")
            .await
            .expect("expected to read the fund to join");

        assert_eq!(fund, Some(2 * contest_fund(&sdk)));
    }

    /// A name of 20 characters, or with a digit other than 0 and 1, is not contested: its
    /// contest is not read (no expectation answers it), and an empty name reads nothing at all
    #[tokio::test]
    async fn should_read_no_fund_to_join_for_a_dpns_name_that_joins_no_contest() {
        let mut sdk = mock_sdk();
        expect_network_dpns(&mut sdk).await;
        for name in ["quantumexplorerdashx", "quantum2.dash"] {
            assert_eq!(
                sdk.dpns_contest_fund_to_join(name)
                    .await
                    .expect("expected no contest to be read"),
                None
            );
        }

        let sdk = mock_sdk();
        for name in ["", ".dash", ".DASH"] {
            assert_eq!(
                sdk.dpns_contest_fund_to_join(name)
                    .await
                    .expect("expected nothing to be read"),
                None
            );
        }
    }
}
