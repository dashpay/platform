//! Documents: what a contract reads of any contract, and what it writes of its own.

use super::{Interrupt, Session};
use crate::values::{document_to_guest, from_guest, properties_from_guest, to_guest};
use dashvm::abi::host::{
    DocumentQuery, Group, Having, HostResponse, Operator, Select, Start, StoragePayer, Window,
    WindowGrid, WindowSelection, AVERAGE_SCALE,
};
use dashvm::abi::value::{Properties, Value as GuestValue};
use dashvm::abi::Id;
use dashvm::Budget;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV1Getters;
use dpp::data_contract::document_type::methods::{DocumentTypeBasicMethods, DocumentTypeV0Methods};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::DocumentTransferTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::batched_transition::{
    DocumentCreateTransition, DocumentDeleteTransition, DocumentReplaceTransition,
    DocumentTransferTransition, DocumentTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v2::DocumentBaseTransitionV2;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
use dpp::state_transition::batch_transition::document_replace_transition::DocumentReplaceTransitionV0;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use drive::drive::contract::DataContractFetchInfo;
use drive::query::aggregate_routing::{compute_aggregate_mode_and_check_limit, AggregateRouting};
use drive::query::drive_document_average_query::{
    AverageMode, DocumentAverageRequest, DocumentAverageResponse,
};
use drive::query::drive_document_ranked_query::{RankedEntry, RankedEntryValue, RANKED_AVG_SCALE};
use drive::query::drive_document_sum_query::{
    is_range_operator, DocumentSumRequest, DocumentSumResponse, SumMode,
};
use drive::query::having::{
    HavingAggregate, HavingAggregateFunction, HavingClause, HavingOperator, HavingRightOperand,
};
use drive::query::projection::SelectFunction;
use drive::query::{
    resolve_integer_range_bucket_clause, resolve_time_range_bucket_clause, CountMode,
    DocumentCountRequest, DocumentCountResponse, DocumentHavingRequest, DocumentHavingResponse,
    DocumentRankedRequest, DocumentRankedResponse, DriveDocumentQuery, IntegerRangeGridSpec,
    OrderClause, ResolvedTimeRange, SelectProjection, TimeRangeGridSpec, TimeRangeSelector,
    WhereClause, WhereOperator,
};
use std::collections::BTreeMap;
use std::sync::Arc;

impl Session<'_, '_> {
    pub(super) fn get_document(
        &mut self,
        contract_id: Option<Id>,
        document_type: &str,
        id: Id,
    ) -> Result<HostResponse, Interrupt> {
        let contract = self.readable(contract_id)?;
        let document = self.fetch_document(&contract, document_type, id.into())?;
        let document = document.as_ref().map(document_to_guest).transpose()?;
        Ok(HostResponse::Document(document))
    }

    pub(super) fn query_documents(
        &mut self,
        query: DocumentQuery,
    ) -> Result<HostResponse, Interrupt> {
        let max_clauses = usize::from(self.limits.call.max_query_clauses);
        let windows = usize::from(query.window.is_some());
        let clauses = [
            query.conditions.len().saturating_add(windows),
            query.order_by.len(),
            query.group_by.len(),
        ];
        if clauses.into_iter().any(|count| count > max_clauses) {
            return Err(Refusal::InvalidQuery.into());
        }
        let contract = self.readable(query.contract_id)?;
        let document_type = document_type_of(&contract, &query.document_type)?;
        let mut conditions = query
            .conditions
            .into_iter()
            .map(|condition| {
                Ok(WhereClause {
                    field: condition.property,
                    operator: where_operator(condition.operator),
                    value: from_guest(condition.value)?,
                })
            })
            .collect::<Result<Vec<_>, Refusal>>()?;
        let mut windows = vec![];
        if let Some(window) = query.window {
            let block_time_ms = self.env.block_info.time_ms;
            let (condition, resolved) = resolve_window(window, document_type, block_time_ms)?;
            conditions.push(condition);
            windows.push(resolved);
        }
        let order_by: Vec<OrderClause> = query
            .order_by
            .into_iter()
            .map(|order| OrderClause {
                field: order.property,
                ascending: order.ascending,
            })
            .collect();
        match query.select {
            Select::Documents => {
                if !query.group_by.is_empty() || query.having.is_some() || query.offset.is_some() {
                    return Err(Refusal::InvalidQuery.into());
                }
                let (start_at, included) = match query.start {
                    Some(Start::At(id)) => (Some(id), true),
                    Some(Start::After(id)) => (Some(id), false),
                    None => (None, true),
                };
                let config = self.query_config.clone();
                let documents = self.answer(|env, operations| {
                    let mut query = DriveDocumentQuery::from_typed_clauses(
                        conditions,
                        order_by,
                        query.limit,
                        start_at,
                        included,
                        None,
                        &contract.contract,
                        document_type,
                        &config,
                        env.platform_version,
                    )?;
                    query.resolved_time_ranges = windows;
                    env.drive.query_documents_and_add_to_operations(
                        &query,
                        Some(env.transaction),
                        operations,
                        env.platform_version,
                    )
                })?;
                let documents = documents
                    .iter()
                    .map(document_to_guest)
                    .collect::<Result<_, _>>()?;
                Ok(HostResponse::Documents(documents))
            }
            select => {
                if query.start.is_some() {
                    return Err(Refusal::InvalidQuery.into());
                }
                self.aggregate(Aggregate {
                    contract: &contract,
                    document_type,
                    select,
                    conditions,
                    windows,
                    group_by: query.group_by,
                    having: query.having,
                    order_by,
                    limit: query.limit.map(u32::from),
                    offset: query.offset,
                })
                .map(HostResponse::Groups)
            }
        }
    }

    fn aggregate(&mut self, query: Aggregate) -> Result<Vec<Group>, Interrupt> {
        let Aggregate {
            contract: DataContractFetchInfo { contract, .. },
            document_type,
            select,
            conditions,
            windows,
            group_by,
            having,
            order_by,
            limit,
            offset,
        } = query;
        let (projection, name) = match &select {
            Select::Documents | Select::Count => (SelectProjection::count_star(), "COUNT"),
            Select::Sum(property) => (SelectProjection::sum(property.clone()), "SUM"),
            Select::CountAndSum(property) | Select::Average(property) => {
                (SelectProjection::avg(property.clone()), "AVG")
            }
        };
        let having = having
            .map(|having| having_clause(having, &projection))
            .transpose()?;
        let having = having.as_slice();
        let config = self.query_config.clone();
        if limit.is_some_and(|limit| limit == 0 || limit > config.max_query_limit.into()) {
            return Err(Refusal::InvalidQuery.into());
        }
        let answer = self.answer(|env, operations| {
            let platform_version = env.platform_version;
            let routing = compute_aggregate_mode_and_check_limit(
                &projection,
                &group_by,
                &conditions,
                &order_by,
                limit,
                having,
                name,
                platform_version,
            )?;
            let transaction = Some(env.transaction);
            // An index ranks by one number, which does not tell a count from a sum.
            let ranks = !matches!(select, Select::CountAndSum(_));
            let mode = match routing {
                // Drive adds the groups of a list up when a range narrows them.
                AggregateRouting::Grouped(CountMode::GroupByIn) if has_range(&conditions) => {
                    return Ok(None)
                }
                AggregateRouting::Grouped(mode) if offset.is_none() => mode,
                AggregateRouting::Ranked if ranks => {
                    let request = DocumentRankedRequest {
                        contract,
                        document_type,
                        group_by: &group_by,
                        select: projection,
                        having,
                        order_by: &order_by,
                        where_clauses: &conditions,
                        resolved_time_ranges: &windows,
                        limit,
                        offset,
                        has_start_at: false,
                        prove: false,
                    };
                    let response = env
                        .drive
                        .execute_document_ranked_request_and_add_to_operations(
                            request,
                            transaction,
                            operations,
                            platform_version,
                        )?;
                    let rows = match response {
                        DocumentRankedResponse::Entries(page) => ranked_rows(page.entries),
                        DocumentRankedResponse::Proof(_) => vec![],
                    };
                    return Ok(Some((CountMode::GroupByRange, rows)));
                }
                AggregateRouting::HavingRange if ranks => {
                    let request = DocumentHavingRequest {
                        contract,
                        document_type,
                        group_by: &group_by,
                        select: projection,
                        having,
                        order_by: &order_by,
                        where_clauses: &conditions,
                        resolved_time_ranges: &windows,
                        limit,
                        offset,
                        has_start_at: false,
                        prove: false,
                    };
                    let response = env
                        .drive
                        .execute_document_having_request_and_add_to_operations(
                            request,
                            transaction,
                            operations,
                            platform_version,
                        )?;
                    let rows = match response {
                        DocumentHavingResponse::Entries(entries) => ranked_rows(entries),
                        DocumentHavingResponse::Proof(_) => vec![],
                    };
                    return Ok(Some((CountMode::GroupByRange, rows)));
                }
                _ => return Ok(None),
            };
            let rows = match select {
                Select::Documents | Select::Count => {
                    let request = DocumentCountRequest {
                        contract,
                        document_type,
                        where_clauses: conditions,
                        resolved_time_ranges: windows,
                        order_clauses: order_by,
                        mode,
                        limit,
                        prove: false,
                        drive_config: &config,
                    };
                    match env
                        .drive
                        .execute_document_count_request_and_add_to_operations(
                            request,
                            transaction,
                            operations,
                            platform_version,
                        )? {
                        DocumentCountResponse::Aggregate(count) => {
                            vec![Row::total(Some(count), None)]
                        }
                        DocumentCountResponse::Entries(entries) => entries
                            .into_iter()
                            .map(|entry| Row {
                                in_key: entry.in_key,
                                key: entry.key,
                                count: entry.count,
                                sum: None,
                                average: None,
                            })
                            .collect(),
                        DocumentCountResponse::Proof(_) => vec![],
                    }
                }
                Select::Sum(sum_property) => {
                    let request = DocumentSumRequest {
                        contract,
                        document_type,
                        sum_property,
                        where_clauses: conditions,
                        resolved_time_ranges: windows,
                        order_clauses: order_by,
                        mode: SumMode::from(mode),
                        limit,
                        prove: false,
                        drive_config: &config,
                    };
                    match env
                        .drive
                        .execute_document_sum_request_and_add_to_operations(
                            request,
                            transaction,
                            operations,
                            platform_version,
                        )? {
                        DocumentSumResponse::Aggregate(sum) => {
                            vec![Row::total(None, Some(sum.into()))]
                        }
                        DocumentSumResponse::Entries(entries) => entries
                            .into_iter()
                            .map(|entry| Row {
                                in_key: entry.in_key,
                                key: entry.key,
                                count: None,
                                sum: entry.sum,
                                average: None,
                            })
                            .collect(),
                        DocumentSumResponse::Proof(_) => vec![],
                    }
                }
                Select::Average(_) => return Ok(None),
                Select::CountAndSum(sum_property) => {
                    let request = DocumentAverageRequest {
                        contract,
                        document_type,
                        sum_property,
                        where_clauses: conditions,
                        resolved_time_ranges: windows,
                        order_clauses: order_by,
                        mode: AverageMode::from(mode),
                        limit,
                        prove: false,
                        drive_config: &config,
                    };
                    match env
                        .drive
                        .execute_document_average_request_and_add_to_operations(
                            request,
                            transaction,
                            operations,
                            platform_version,
                        )? {
                        DocumentAverageResponse::Aggregate { count, sum } => {
                            vec![Row::total(Some(count), Some(sum.into()))]
                        }
                        DocumentAverageResponse::Entries(entries) => entries
                            .into_iter()
                            .map(|entry| Row {
                                in_key: entry.in_key,
                                key: entry.key,
                                count: entry.count,
                                sum: entry.sum,
                                average: None,
                            })
                            .collect(),
                        DocumentAverageResponse::Proof(_) => vec![],
                    }
                }
            };
            Ok(Some((mode, rows)))
        })?;
        let (mode, rows) = answer.ok_or(Refusal::InvalidQuery)?;
        if mode == CountMode::Aggregate {
            return Ok(vec![total(&rows)?]);
        }
        rows.into_iter()
            .map(|row| {
                let keys = match (mode, row.in_key) {
                    (CountMode::GroupByCompound, Some(in_key)) => vec![in_key, row.key],
                    _ => vec![row.key],
                };
                let key = group_by
                    .iter()
                    .zip(&keys)
                    .map(|(property, key)| self.group_key(document_type, property, key))
                    .collect::<Result<_, _>>()?;
                Ok(Group {
                    key,
                    count: row.count,
                    sum: row.sum,
                    average: row.average,
                })
            })
            .collect()
    }

    fn group_key(
        &self,
        document_type: DocumentTypeRef,
        property: &str,
        key: &[u8],
    ) -> Result<GuestValue, Interrupt> {
        // An index keeps the documents without a value under the empty key.
        if key.is_empty() {
            return Ok(GuestValue::Null);
        }
        let value = document_type
            .deserialize_value_for_key(property, key, self.env.platform_version)
            .map_err(|_| Refusal::InvalidQuery)?;
        Ok(to_guest(&value)?)
    }

    /// What a guest wants a document to hold, with the properties its type generates, once the call
    /// has paid for checking all of it.
    fn checkable(
        &mut self,
        contract: &DataContractFetchInfo,
        document_type: DocumentTypeRef,
        properties: Properties,
        budget: &mut Budget,
    ) -> Result<BTreeMap<String, Value>, Interrupt> {
        let version = self.env.platform_version;
        let contract = &contract.contract;
        let mut charge = |units| {
            let charged = budget.charge(units);
            charged.map_err(|_| Interrupt::Failure(ContractCallFailure::OutOfUnits))?;
            Ok::<_, Interrupt>(budget.units)
        };
        let mut data = properties_from_guest(properties)?;
        let left = charge(contract.units_to_generate_properties(document_type, &data, version))?;
        let refusal = document_type
            .fill_generated_properties(&mut data, version)
            .map_err(|error| Interrupt::Fault(error.into()))?;
        if let Some(refusal) = refusal {
            let code = refusal.code();
            return Err(Interrupt::Failure(ContractCallFailure::Refused { code }));
        }
        let to_check = contract
            .units_to_check_document(document_type, &data, left, version)
            .map_err(|error| Interrupt::Fault(error.into()))?;
        charge(to_check)?;
        self.meter.note_used_units(budget);
        Ok(data)
    }

    pub(super) fn create_document(
        &mut self,
        document_type_name: String,
        properties: Properties,
        storage_payer: StoragePayer,
        budget: &mut Budget,
    ) -> Result<HostResponse, Interrupt> {
        let contract = self.frame()?.contract.clone();
        let document_type = document_type_of(&contract, &document_type_name)?;
        let own_id = contract.contract.id();
        let entropy = self.next_entropy();
        let id = Document::generate_document_id(
            &own_id,
            &own_id,
            &document_type_name,
            &entropy,
            0,
            self.env.platform_version,
        )
        .map_err(|error| Interrupt::Fault(error.into()))?;
        let data = self.checkable(&contract, document_type, properties, budget)?;
        let token_cost = document_type.document_creation_token_cost();
        let transition =
            DocumentTransition::Create(DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                base: base(own_id, document_type_name, id, token_cost),
                entropy,
                data,
                prefunded_voting_balance: None,
            }));
        let transition = BatchedTransition::Document(transition);
        self.act_with_entropy(transition, storage_payer, entropy)?;
        Ok(HostResponse::Id(id.to_buffer()))
    }

    pub(super) fn replace_document(
        &mut self,
        document_type_name: String,
        id: Id,
        revision: Option<u64>,
        properties: Properties,
        storage_payer: StoragePayer,
        budget: &mut Budget,
    ) -> Result<HostResponse, Interrupt> {
        let contract = self.frame()?.contract.clone();
        let stored = self.own_document(&contract, &document_type_name, id.into())?;
        let document_type = document_type_of(&contract, &document_type_name)?;
        let data = self.checkable(&contract, document_type, properties, budget)?;
        let token_cost = document_type.document_replacement_token_cost();
        let transition = DocumentTransition::Replace(DocumentReplaceTransition::V0(
            DocumentReplaceTransitionV0 {
                base: base(
                    contract.contract.id(),
                    document_type_name,
                    id.into(),
                    token_cost,
                ),
                revision: revision
                    .map_or_else(|| next_revision(&stored), |read| read.saturating_add(1)),
                data,
            },
        ));
        self.act(BatchedTransition::Document(transition), storage_payer)?;
        Ok(HostResponse::Done)
    }

    pub(super) fn delete_document(
        &mut self,
        document_type_name: String,
        id: Id,
    ) -> Result<HostResponse, Interrupt> {
        let contract = self.frame()?.contract.clone();
        self.own_document(&contract, &document_type_name, id.into())?;
        let token_cost =
            document_type_of(&contract, &document_type_name)?.document_deletion_token_cost();
        let transition =
            DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base: base(
                    contract.contract.id(),
                    document_type_name,
                    id.into(),
                    token_cost,
                ),
            }));
        self.act(BatchedTransition::Document(transition), StoragePayer::Call)?;
        Ok(HostResponse::Done)
    }

    pub(super) fn transfer_document(
        &mut self,
        document_type_name: String,
        id: Id,
        recipient: Id,
        storage_payer: StoragePayer,
    ) -> Result<HostResponse, Interrupt> {
        let contract = self.frame()?.contract.clone();
        let stored = self.own_document(&contract, &document_type_name, id.into())?;
        let token_cost =
            document_type_of(&contract, &document_type_name)?.document_transfer_token_cost();
        let transition = DocumentTransition::Transfer(DocumentTransferTransition::V0(
            DocumentTransferTransitionV0 {
                base: base(
                    contract.contract.id(),
                    document_type_name,
                    id.into(),
                    token_cost,
                ),
                revision: next_revision(&stored),
                recipient_owner_id: recipient.into(),
            },
        ));
        self.act(BatchedTransition::Document(transition), storage_payer)?;
        Ok(HostResponse::Done)
    }

    /// The contract whose documents are read.
    fn readable(
        &mut self,
        contract_id: Option<Id>,
    ) -> Result<Arc<DataContractFetchInfo>, Interrupt> {
        let own_id = self.own_id()?;
        match contract_id.map(Identifier::new) {
            Some(contract_id) if contract_id != own_id => self.contract(contract_id),
            _ => Ok(self.frame()?.contract.clone()),
        }
    }

    fn fetch_document(
        &mut self,
        contract: &DataContractFetchInfo,
        document_type: &str,
        id: Identifier,
    ) -> Result<Option<Document>, Interrupt> {
        let document_type = document_type_of(contract, document_type)?;
        let mut documents = self.answer(|env, operations| {
            let query = DriveDocumentQuery::new_primary_key_single_item_query(
                &contract.contract,
                document_type,
                id,
            );
            env.drive.query_documents_and_add_to_operations(
                &query,
                Some(env.transaction),
                operations,
                env.platform_version,
            )
        })?;
        Ok(documents.pop())
    }

    fn own_document(
        &mut self,
        contract: &DataContractFetchInfo,
        document_type: &str,
        id: Identifier,
    ) -> Result<Document, Interrupt> {
        let document = self
            .fetch_document(contract, document_type, id)?
            .ok_or(Refusal::UnknownDocument)?;
        if document.owner_id() != contract.contract.id() {
            return Err(Refusal::NotOwned.into());
        }
        Ok(document)
    }
}

/// A count or a sum over documents.
struct Aggregate<'q> {
    contract: &'q DataContractFetchInfo,
    document_type: DocumentTypeRef<'q>,
    select: Select,
    conditions: Vec<WhereClause>,
    windows: Vec<ResolvedTimeRange>,
    group_by: Vec<String>,
    having: Option<Having>,
    order_by: Vec<OrderClause>,
    limit: Option<u32>,
    offset: Option<u32>,
}

/// One group as Drive returns it, its keys still in the form of the index.
struct Row {
    in_key: Option<Vec<u8>>,
    key: Vec<u8>,
    count: Option<u64>,
    sum: Option<i128>,
    average: Option<i128>,
}

impl Row {
    fn total(count: Option<u64>, sum: Option<i128>) -> Self {
        Row {
            in_key: None,
            key: vec![],
            count,
            sum,
            average: None,
        }
    }
}

/// The groups of a ranking, in its order.
fn ranked_rows(entries: Vec<RankedEntry>) -> Vec<Row> {
    entries
        .into_iter()
        .map(|entry| {
            let (count, sum, average) = match entry.value {
                RankedEntryValue::Count(count) => (Some(count), None, None),
                RankedEntryValue::Sum(sum) => (None, Some(sum.into()), None),
                RankedEntryValue::AvgFixedPoint(average) => (None, None, Some(average)),
            };
            Row {
                in_key: entry.in_key,
                key: entry.key,
                count,
                sum,
                average,
            }
        })
        .collect()
}

/// The one group of a query that asks for none. Drive answers a condition that lists values with
/// a row for each of them.
fn total(rows: &[Row]) -> Result<Group, Refusal> {
    let mut group = Group {
        key: vec![],
        count: rows.iter().any(|row| row.count.is_some()).then_some(0),
        sum: rows.iter().any(|row| row.sum.is_some()).then_some(0),
        average: None,
    };
    for row in rows {
        if let (Some(count), Some(added)) = (&mut group.count, row.count) {
            *count = count.checked_add(added).ok_or(Refusal::InvalidQuery)?;
        }
        if let (Some(sum), Some(added)) = (&mut group.sum, row.sum) {
            *sum = sum.checked_add(added).ok_or(Refusal::InvalidQuery)?;
        }
    }
    Ok(group)
}

fn document_type_of<'c>(
    contract: &'c DataContractFetchInfo,
    name: &str,
) -> Result<DocumentTypeRef<'c>, Interrupt> {
    contract
        .contract
        .document_type_for_name(name)
        .map_err(|_| Refusal::UnknownDocumentType.into())
}

fn next_revision(stored: &Document) -> u64 {
    stored.revision().unwrap_or(0).saturating_add(1)
}

fn base(
    contract_id: Identifier,
    document_type_name: String,
    id: Identifier,
    token_cost: Option<DocumentActionTokenCost>,
) -> DocumentBaseTransition {
    DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
        id,
        // The rules a contract is judged by do not look at its nonce.
        identity_contract_nonce: 0,
        document_type_name,
        data_contract_id: contract_id,
        // The contract wrote the price, so it agrees to it. Its main bucket pays.
        token_payment_info: token_cost.map(|cost| {
            TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: cost.contract_id,
                token_contract_position: cost.token_contract_position,
                minimum_token_cost: None,
                maximum_token_cost: Some(cost.token_amount),
                gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
            })
        }),
        action_fee_agreement: None,
    })
}

fn has_range(conditions: &[WhereClause]) -> bool {
    conditions
        .iter()
        .any(|condition| is_range_operator(condition.operator))
}

fn where_operator(operator: Operator) -> WhereOperator {
    match operator {
        Operator::Equal => WhereOperator::Equal,
        Operator::GreaterThan => WhereOperator::GreaterThan,
        Operator::GreaterThanOrEqual => WhereOperator::GreaterThanOrEquals,
        Operator::LessThan => WhereOperator::LessThan,
        Operator::LessThanOrEqual => WhereOperator::LessThanOrEquals,
        Operator::Between => WhereOperator::Between,
        Operator::BetweenExcludeBounds => WhereOperator::BetweenExcludeBounds,
        Operator::BetweenExcludeLeft => WhereOperator::BetweenExcludeLeft,
        Operator::BetweenExcludeRight => WhereOperator::BetweenExcludeRight,
        Operator::In => WhereOperator::In,
        Operator::StartsWith => WhereOperator::StartsWith,
        Operator::Contains => WhereOperator::Contains,
        Operator::ContainsAny => WhereOperator::ContainsAny,
    }
}

/// The condition a window stands for, and the grid it is one of.
fn resolve_window(
    window: Window,
    document_type: DocumentTypeRef,
    block_time_ms: u64,
) -> Result<(WhereClause, ResolvedTimeRange), Refusal> {
    let Window {
        property,
        selection,
        grid,
    } = window;
    let selector = match selection {
        WindowSelection::Newest => TimeRangeSelector::Newest,
        WindowSelection::Oldest => TimeRangeSelector::Oldest,
        WindowSelection::StartingAt(start_ms) => TimeRangeSelector::ByStart { start_ms },
        WindowSelection::StartingFrom(start) => {
            let grid = grid.map(|WindowGrid { range, step, phase }| IntegerRangeGridSpec {
                range,
                step,
                phase,
            });
            return resolve_integer_range_bucket_clause(
                &property,
                &start.into(),
                grid,
                document_type,
            )
            .map_err(|_| Refusal::InvalidQuery);
        }
    };
    let grid = grid.map(|WindowGrid { range, step, phase }| TimeRangeGridSpec {
        range_seconds: range,
        step_seconds: step,
        phase_seconds: phase,
    });
    resolve_time_range_bucket_clause(&property, selector, grid, document_type, block_time_ms)
        .map_err(|_| Refusal::InvalidQuery)
}

/// A bound on what a query selects, the only aggregate an index bounds.
fn having_clause(having: Having, selected: &SelectProjection) -> Result<HavingClause, Refusal> {
    let operator = match having.operator {
        Operator::Equal => HavingOperator::Equal,
        Operator::GreaterThan => HavingOperator::GreaterThan,
        Operator::GreaterThanOrEqual => HavingOperator::GreaterThanOrEquals,
        Operator::LessThan => HavingOperator::LessThan,
        Operator::LessThanOrEqual => HavingOperator::LessThanOrEquals,
        Operator::Between => HavingOperator::Between,
        Operator::BetweenExcludeBounds => HavingOperator::BetweenExcludeBounds,
        Operator::BetweenExcludeLeft => HavingOperator::BetweenExcludeLeft,
        Operator::BetweenExcludeRight => HavingOperator::BetweenExcludeRight,
        Operator::In | Operator::StartsWith | Operator::Contains | Operator::ContainsAny => {
            return Err(Refusal::InvalidQuery)
        }
    };
    let function = match selected.function {
        SelectFunction::Count => HavingAggregateFunction::Count,
        SelectFunction::Sum => HavingAggregateFunction::Sum,
        SelectFunction::Avg => HavingAggregateFunction::Avg,
        _ => return Err(Refusal::InvalidQuery),
    };
    Ok(HavingClause {
        aggregate: HavingAggregate {
            function,
            field: selected.field.clone(),
        },
        operator,
        right: HavingRightOperand::Value(from_guest(having.value)?),
    })
}

const _: () = assert!(AVERAGE_SCALE == RANKED_AVG_SCALE);
