//! Contact request query helpers
//!
//! This module provides helper functions for querying contact requests from the platform.
//!
//! The fetch is **incremental and fully paginated**: an optional `after_created_at`
//! lower bound restricts the query to documents newer than the caller's
//! high-water mark, and the helper drains *all* pages via a `StartAfter`
//! document-id cursor so a flood of requests can never bury (truncate) the
//! newest ones. Returning `Ok` means pagination ran to exhaustion without
//! error — the caller may then advance its high-water cursor; any page error
//! propagates as `Err`, leaving the caller's cursor untouched.
//!
//! From protocol version 16 DashPay has two document types of contact request,
//! `contactRequest` and `contactRequestV2` (see [`ContactRequestKind`]). A query
//! names one type, so each kind has its own helpers and its own high-water cursor:
//! [`Sdk::fetch_sent_contact_requests_resumable`] and
//! [`Sdk::fetch_sent_contact_requests_v2_resumable`], and the same two for received
//! requests. A wallet lists its contacts from both.

use super::contact_request_v2::{dashpay_contact_requests_name_a_key_exchange, ContactRequestKind};
use super::dashpay_contract_id;
use crate::platform::documents::document_query::DocumentQuery;
use crate::platform::FetchMany;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::platform_value::platform_value;
use dpp::prelude::Identifier;
use dpp::version::feature_initial_protocol_versions::DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION;
use drive::query::{OrderClause, WhereClause, WhereOperator};
use drive_proof_verifier::types::Documents;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use web_time::Instant;

/// Result of a contact request query containing the parsed documents
pub type ContactRequestDocuments = Documents;

/// Page size for the paginated contact-request fetch. The fetch drains pages
/// (retrieve-all, up to the per-sweep budget); this only bounds how many
/// documents move per round trip. 100 is the platform document-query maximum.
const CONTACT_REQUEST_PAGE_SIZE: u32 = 100;

/// Per-sweep page budget. `contactRequest` documents are public and freely
/// indexable by `toUserId`, so a hostile sender can flood a target with cheap
/// throwaway requests; without a cap, every cold-start / restore sweep would
/// fetch and hold the entire spam set in memory at once. The fetch is
/// `$createdAt`-ascending and the caller's high-water cursor resumes from the
/// max `$createdAt` fetched, so capping pages spreads a large backlog across
/// sweeps oldest-first — nothing is buried or skipped, only deferred. 50 × 100
/// = 5_000 documents per sweep, far above any legitimate pending-request count
/// (and a legit user above it just takes an extra sweep to fully ingest).
///
/// Forward progress assumes no single `$createdAt` value holds ≥ this budget of
/// matching documents. `$createdAt` is block-granular (every doc in a block
/// shares the block time), so a same-`$createdAt` cluster is bounded by one
/// block's transaction capacity — far below 5_000 fee-paid, signed
/// `contactRequest`s. If that ever ceased to hold, the timestamp cursor could
/// not advance past such a cluster (it would re-read the same oldest 5_000 each
/// sweep); the fix would be a persisted `StartAfter` document-id continuation
/// cursor rather than the `$createdAt` high-water.
///
/// The wallet caller widens that single-cluster case into a time *window*: it
/// rewinds each sweep's lower `$createdAt` bound by a 10-minute overlap
/// (`SYNC_OVERLAP_MS`) for clock-skew / page-boundary safety. So an attacker
/// who concentrates ≥ this budget of `contactRequest`s within any 10-minute
/// span targeting one recipient (≥5_000 funded `(ownerId, toUserId)` pairs —
/// costly but reachable at scale) keeps the high-water pinned at the window's
/// max `$createdAt`, and the next sweep's rewind lands back inside the same
/// window — the same non-advancing cursor, with a wider trigger. The memory
/// bound still holds (oldest-first, budget-capped); only forward progress past
/// a fully saturated window stalls, and the same `StartAfter` document-id
/// continuation cursor is the recovery.
const MAX_CONTACT_REQUEST_PAGES_PER_SWEEP: u32 = 50;

/// A contact-request sweep cut back to the part a caller can resume after
/// without skipping a request; see [`Sdk::fetch_sent_contact_requests_resumable`].
#[derive(Debug, Clone)]
pub struct ResumableContactRequests {
    /// Oldest first.
    pub documents: ContactRequestDocuments,
    /// Whether these are all the requests. If not, the rest are read by a
    /// sweep with `after_created_at` set to the last document's `$createdAt`;
    /// with no documents at all, no sweep can read past the first one's.
    pub complete: bool,
}

/// How long a `contactRequestV2` poll keeps the network's answer that its DashPay has no
/// such type ([`DashpayContactRequestV2Absence`]) before it reads the network's DashPay again.
///
/// Every mainnet and testnet wallet runs on a network below protocol version 16 until it
/// activates. Without the answer kept, every poll of every wallet would read the DashPay
/// contract again, a few kilobytes each time, to learn that nothing changed. With it, a poll
/// reads it at most once per TTL, and across activation it reads the first `contactRequestV2`
/// documents at most one TTL late, as a contact request is not a payment and a few minutes'
/// delay is acceptable. Preparing a request does not keep the answer: it reads the network's
/// DashPay each time, as it is rare and must not build the wrong type.
pub const DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL: Duration = Duration::from_secs(5 * 60);

/// When this SDK last read the network's DashPay and found no `contactRequestV2`: the fact the
/// network gave, kept for [`DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL`]. Shared between clones.
#[derive(Debug, Default)]
pub(crate) struct DashpayContactRequestV2Absence(Mutex<Option<Instant>>);

impl DashpayContactRequestV2Absence {
    /// Whether the network's DashPay was read without the type less than the TTL ago.
    fn is_fresh(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|read_at| read_at.elapsed() < DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL)
    }

    /// Keeps the answer that the network's DashPay, read just now, has no such type.
    fn record(&self) {
        self.record_at(Instant::now());
    }

    fn record_at(&self, read_at: Instant) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(read_at);
    }

    /// Drops the answer: the network's DashPay has the type.
    fn forget(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Sdk {
    /// The DashPay contract the contact requests of `kind` are read with, or `None` when it
    /// has no requests of that kind.
    ///
    /// Whether the network's DashPay has `contactRequestV2` is read from the network's DashPay
    /// itself, not inferred from a protocol version:
    ///
    /// 1. the DashPay the context provider holds, when it has the type, asked of the provider
    ///    alone (no read);
    /// 2. none, when this SDK read the network's DashPay less than
    ///    [`DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL`] ago and it had no such type, unless a
    ///    verified answer has shown the network at protocol version 16 or later since, which
    ///    is when the type comes;
    /// 3. otherwise the network's DashPay, read once with a proof whatever this SDK's ordinary
    ///    proof setting ([`Sdk::refetch_system_data_contract`]) and given to the provider, when
    ///    it has the type; none when it does not, and that answer is kept for the TTL. An SDK
    ///    that cannot verify the read gets its failure, not the provider's stale copy.
    ///
    /// The provider's DashPay alone cannot answer: a provider keeps serving the DashPay it was
    /// given before an upgrade that replaced it (#6871), and one that keeps no contract serves
    /// none. A failed read is an error, never an inbox without requests. An answer of none
    /// reads no document, so it carries no `$createdAt` and a caller's v2 cursor does not
    /// move: the requests stored meanwhile are read by the first sweep after the network's
    /// DashPay has the type.
    async fn dashpay_contract_for_contact_requests_of(
        &self,
        kind: ContactRequestKind,
    ) -> Result<Option<Arc<DataContract>>, Error> {
        if kind == ContactRequestKind::Classical {
            return Ok(Some(self.fetch_dashpay_contract().await?));
        }
        let dashpay_id = dashpay_contract_id();
        if let Some(held) = self
            .context_provider_arc()
            .get_data_contract(&dashpay_id, self.version())?
            .filter(|contract| dashpay_contact_requests_name_a_key_exchange(contract))
        {
            return Ok(Some(held));
        }
        let shown_at_16 = self
            .protocol_version_info()
            .verified_version
            .is_some_and(|version| {
                version >= DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION
            });
        if !shown_at_16 && self.dashpay_contact_request_v2_absence.is_fresh() {
            return Ok(None);
        }
        match self
            .refetch_system_data_contract(dashpay_id)
            .await?
            .filter(|contract| dashpay_contact_requests_name_a_key_exchange(contract))
        {
            Some(deployed) => {
                self.dashpay_contact_request_v2_absence.forget();
                Ok(Some(deployed))
            }
            None => {
                self.dashpay_contact_request_v2_absence.record();
                Ok(None)
            }
        }
    }

    /// Drain the contact requests of `kind`, the documents of its type, matching `filter_field ==
    /// identity_id` (and, if `after_created_at` is set, `$createdAt >
    /// after_created_at`), paginating with a `StartAfter` document-id cursor
    /// until a short/empty page proves exhaustion **or** `max_pages` (at
    /// most [`MAX_CONTACT_REQUEST_PAGES_PER_SWEEP`]) is hit.
    ///
    /// `Ok` ⇒ the fetch completed without error and the caller may advance its
    /// high-water mark to the max `$createdAt` fetched; a page error
    /// short-circuits as `Err` so the caller does not advance. The result may
    /// be a budgeted PARTIAL (oldest-first) under a `toUserId` flood — the
    /// high-water cursor resumes the remainder on the next sweep.
    async fn fetch_contact_requests_paginated(
        &self,
        kind: ContactRequestKind,
        filter_field: &str,
        identity_id: Identifier,
        after_created_at: Option<u64>,
        max_pages: u32,
    ) -> Result<ContactRequestDocuments, Error> {
        let Some(dashpay_contract) = self.dashpay_contract_for_contact_requests_of(kind).await?
        else {
            return Ok(Default::default());
        };

        let mut where_clauses = vec![WhereClause {
            field: filter_field.to_string(),
            operator: WhereOperator::Equal,
            value: platform_value!(identity_id),
        }];
        if let Some(after) = after_created_at {
            where_clauses.push(WhereClause {
                field: "$createdAt".to_string(),
                operator: WhereOperator::GreaterThan,
                value: platform_value!(after),
            });
        }

        let mut all: ContactRequestDocuments = Default::default();
        let mut start: Option<Start> = None;
        let mut pages_fetched: u32 = 0;

        loop {
            let query = DocumentQuery {
                select: drive::query::SelectProjection::documents(),
                data_contract: dashpay_contract.clone(),
                document_type_name: kind.document_type_name().to_string(),
                where_clauses: where_clauses.clone(),
                time_range_clauses: vec![],
                integer_range_clauses: vec![],
                sub_queries: vec![],
                group_by: vec![],
                having: vec![],
                // Load-bearing: a bare secondary-index equality with no
                // order-by is silently proven ABSENT by drive (observed
                // against drive 4.0.0-rc.2: `toUserId ==` returned a verified
                // empty result for an existing document). The clause also
                // pins the query to the contract's `(field, $createdAt)`
                // index, giving the deterministic order pagination relies on.
                order_by_clauses: vec![OrderClause {
                    field: "$createdAt".to_string(),
                    ascending: true,
                }],
                limit: CONTACT_REQUEST_PAGE_SIZE,
                offset: None,
                start: start.clone(),
            };

            let page = Document::fetch_many(self, query).await?;
            let page_len = page.len();
            // The last document id in query order seeds the next page's
            // cursor (distinct from the `$createdAt` high-water the caller
            // tracks — this id cursor is ephemeral, per-loop). Relies on
            // `Documents` being insertion-ordered (`IndexMap`) so `keys().last()`
            // is the `$createdAt`-ascending last doc; a `BTreeMap` here would
            // silently reorder by doc id and break pagination.
            let last_id = page.keys().last().copied();
            for (id, doc) in page {
                all.insert(id, doc);
            }
            pages_fetched += 1;

            // Stop on a short page (exhaustion) or the per-sweep page budget. A
            // budget stop on a still-full page is logged: `all` holds the oldest
            // requests (`$createdAt ASC`), the caller advances its high-water
            // cursor to the max fetched, and the next sweep resumes from here —
            // the backlog drains oldest-first across sweeps, never buried.
            if !should_fetch_another_contact_request_page(page_len, pages_fetched, max_pages) {
                if page_len >= CONTACT_REQUEST_PAGE_SIZE as usize {
                    tracing::warn!(
                        filter_field,
                        documents = all.len(),
                        pages = pages_fetched,
                        "contact-request sweep hit the per-sweep page budget; \
                         resuming the remainder next sweep"
                    );
                }
                break;
            }
            match last_id {
                Some(id) => start = Some(Start::StartAfter(id.to_buffer().to_vec())),
                None => break,
            }
        }

        Ok(all)
    }

    /// Fetch contact requests **sent** by `identity_id` (`$ownerId ==`),
    /// newer than `after_created_at` if given, fully paginated.
    pub async fn fetch_sent_contact_requests(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ContactRequestDocuments, Error> {
        self.fetch_contact_requests_paginated(
            ContactRequestKind::Classical,
            "$ownerId",
            identity_id,
            after_created_at,
            MAX_CONTACT_REQUEST_PAGES_PER_SWEEP,
        )
        .await
    }

    /// Fetch contact requests **received** by `identity_id` (`toUserId ==`),
    /// newer than `after_created_at` if given, fully paginated.
    pub async fn fetch_received_contact_requests(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ContactRequestDocuments, Error> {
        self.fetch_contact_requests_paginated(
            ContactRequestKind::Classical,
            "toUserId",
            identity_id,
            after_created_at,
            MAX_CONTACT_REQUEST_PAGES_PER_SWEEP,
        )
        .await
    }

    /// [`Self::fetch_sent_contact_requests`] for the contact requests that name a key
    /// exchange which `identity_id` sent, the documents of the type `contactRequestV2`.
    ///
    /// On a network before protocol version 16, which has no such type, nothing is read and
    /// the result is empty.
    pub async fn fetch_sent_contact_requests_v2(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ContactRequestDocuments, Error> {
        self.fetch_contact_requests_paginated(
            ContactRequestKind::KeyExchange,
            "$ownerId",
            identity_id,
            after_created_at,
            MAX_CONTACT_REQUEST_PAGES_PER_SWEEP,
        )
        .await
    }

    /// [`Self::fetch_received_contact_requests`] for the contact requests that name a key
    /// exchange which `identity_id` received, the documents of the type `contactRequestV2`.
    ///
    /// On a network before protocol version 16, which has no such type, nothing is read and
    /// the result is empty.
    pub async fn fetch_received_contact_requests_v2(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ContactRequestDocuments, Error> {
        self.fetch_contact_requests_paginated(
            ContactRequestKind::KeyExchange,
            "toUserId",
            identity_id,
            after_created_at,
            MAX_CONTACT_REQUEST_PAGES_PER_SWEEP,
        )
        .await
    }

    /// [`Self::fetch_sent_contact_requests`], cut back to what a caller can
    /// resume after with `after_created_at` = the last `$createdAt` read.
    pub async fn fetch_sent_contact_requests_resumable(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ResumableContactRequests, Error> {
        self.fetch_contact_requests_resumable(
            ContactRequestKind::Classical,
            "$ownerId",
            identity_id,
            after_created_at,
        )
        .await
    }

    /// [`Self::fetch_received_contact_requests`], cut back to what a caller
    /// can resume after with `after_created_at` = the last `$createdAt` read.
    pub async fn fetch_received_contact_requests_resumable(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ResumableContactRequests, Error> {
        self.fetch_contact_requests_resumable(
            ContactRequestKind::Classical,
            "toUserId",
            identity_id,
            after_created_at,
        )
        .await
    }

    /// [`Self::fetch_sent_contact_requests_resumable`] for the contact requests that name a
    /// key exchange which `identity_id` sent, the documents of the type `contactRequestV2`.
    /// Their `$createdAt` cursor is their own, apart from the one of the classical requests.
    ///
    /// On a network before protocol version 16, which has no such type, nothing is read and
    /// the result is empty and complete.
    pub async fn fetch_sent_contact_requests_v2_resumable(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ResumableContactRequests, Error> {
        self.fetch_contact_requests_resumable(
            ContactRequestKind::KeyExchange,
            "$ownerId",
            identity_id,
            after_created_at,
        )
        .await
    }

    /// [`Self::fetch_received_contact_requests_resumable`] for the contact requests that name
    /// a key exchange which `identity_id` received, the documents of the type
    /// `contactRequestV2`. Their `$createdAt` cursor is their own, apart from the one of the
    /// classical requests.
    ///
    /// On a network before protocol version 16, which has no such type, nothing is read and
    /// the result is empty and complete.
    pub async fn fetch_received_contact_requests_v2_resumable(
        &self,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ResumableContactRequests, Error> {
        self.fetch_contact_requests_resumable(
            ContactRequestKind::KeyExchange,
            "toUserId",
            identity_id,
            after_created_at,
        )
        .await
    }

    async fn fetch_contact_requests_resumable(
        &self,
        kind: ContactRequestKind,
        filter_field: &str,
        identity_id: Identifier,
        after_created_at: Option<u64>,
    ) -> Result<ResumableContactRequests, Error> {
        // Both before and after the sweep: pages served across an upgrade to
        // PV14 may include a lossy one. Before it only the first page can be
        // kept, so no other is read.
        let continues_before = cursor_continues(self);
        let max_pages = if continues_before {
            MAX_CONTACT_REQUEST_PAGES_PER_SWEEP
        } else {
            1
        };
        let documents = self
            .fetch_contact_requests_paginated(
                kind,
                filter_field,
                identity_id,
                after_created_at,
                max_pages,
            )
            .await?;
        Ok(resumable_prefix(
            documents,
            continues_before && cursor_continues(self),
        ))
    }

    /// Fetch both sent and received contact requests for an identity, each
    /// newer than `after_created_at` if given.
    pub async fn fetch_all_contact_requests_for_identity(
        &self,
        identity: &Identity,
        after_created_at: Option<u64>,
    ) -> Result<(ContactRequestDocuments, ContactRequestDocuments), Error> {
        let identity_id = identity.id();

        let (sent_result, received_result) = tokio::join!(
            self.fetch_sent_contact_requests(identity_id, after_created_at),
            self.fetch_received_contact_requests(identity_id, after_created_at)
        );

        Ok((sent_result?, received_result?))
    }
}

/// Whether the contact-request pagination loop should fetch another page:
/// only when the last page was full (more may remain) AND the sweep's page
/// budget has not been reached. A short page (exhaustion) stops first and
/// takes priority over the budget.
fn should_fetch_another_contact_request_page(
    last_page_len: usize,
    pages_fetched: u32,
    max_pages: u32,
) -> bool {
    last_page_len >= CONTACT_REQUEST_PAGE_SIZE as usize && pages_fetched < max_pages
}

/// The prefix of a sweep (oldest first) a caller can resume after with
/// `after_created_at` = its last `$createdAt` without skipping a request, and
/// whether it is the whole sweep. The sweep pages on a document-id cursor that
/// is lossy at a page boundary in two cases: before protocol version 14
/// (`!cursor_continues`) a continuation skips the rest of the boundary's
/// `$createdAt`, so only the first page is whole; and a sweep cut at its page
/// budget leaves the rest of its last `$createdAt` unread. Either way the
/// requests from that `$createdAt` on are dropped, to be read again next sweep.
fn resumable_prefix(
    mut documents: ContactRequestDocuments,
    cursor_continues: bool,
) -> ResumableContactRequests {
    let page = CONTACT_REQUEST_PAGE_SIZE as usize;
    let boundary = if !cursor_continues && documents.len() >= page {
        page - 1
    } else if documents.len() >= page * MAX_CONTACT_REQUEST_PAGES_PER_SWEEP as usize {
        documents.len() - 1
    } else {
        return ResumableContactRequests {
            documents,
            complete: true,
        };
    };
    let created_at = |document: &Option<Document>| document.as_ref().and_then(|d| d.created_at());
    let cut = documents
        .get_index(boundary)
        .and_then(|(_, document)| created_at(document));
    let keep = documents
        .values()
        .position(|document| created_at(document) >= cut)
        .unwrap_or(boundary);
    documents.truncate(keep);
    ResumableContactRequests {
        documents,
        complete: false,
    }
}

/// Whether the SDK's protocol version continues a page inside a `$createdAt`
/// (PV14's query lowering).
fn cursor_continues(sdk: &Sdk) -> bool {
    sdk.version()
        .drive
        .methods
        .document
        .query
        .non_primary_key_path_query
        != 0
}

#[cfg(test)]
mod tests {
    use super::{
        resumable_prefix, should_fetch_another_contact_request_page, ContactRequestDocuments,
        CONTACT_REQUEST_PAGE_SIZE, MAX_CONTACT_REQUEST_PAGES_PER_SWEEP,
    };
    use dpp::document::{Document, DocumentV0, DocumentV0Getters};
    use dpp::prelude::Identifier;

    /// One document per `$createdAt`, in sweep order.
    fn sweep(created_at: impl IntoIterator<Item = u64>) -> ContactRequestDocuments {
        created_at
            .into_iter()
            .enumerate()
            .map(|(i, created_at)| {
                let mut id = [0; 32];
                id[..8].copy_from_slice(&(i as u64).to_be_bytes());
                let document = Document::V0(DocumentV0 {
                    id: Identifier::from(id),
                    created_at: Some(created_at),
                    ..Default::default()
                });
                (Identifier::from(id), Some(document))
            })
            .collect()
    }

    fn created_at(documents: ContactRequestDocuments, cursor_continues: bool) -> (Vec<u64>, bool) {
        let resumable = resumable_prefix(documents, cursor_continues);
        let created_at = resumable
            .documents
            .values()
            .map(|document| document.as_ref().and_then(|d| d.created_at()).unwrap())
            .collect();
        (created_at, resumable.complete)
    }

    /// Before PV14 the second page skips the rest of the first page's last
    /// `$createdAt` (99 here), so only the requests before it are kept; from
    /// PV14 on the sweep is whole.
    #[test]
    fn should_stop_a_sweep_before_a_lossy_page_boundary() {
        let lossy = || sweep((0..98).chain([99; 2]).chain(100..150));
        assert_eq!(created_at(lossy(), false), ((0..98).collect(), false));
        assert_eq!(
            created_at(lossy(), true),
            ((0..98).chain([99; 2]).chain(100..150).collect(), true)
        );
        // A full first page with nothing after it may still have lost its
        // last `$createdAt` before PV14.
        assert_eq!(created_at(sweep(0..100), false), ((0..99).collect(), false));
        // One short page is whole at any version.
        assert_eq!(created_at(sweep(0..99), false), ((0..99).collect(), true));
    }

    /// A sweep cut at its page budget drops its last `$createdAt`.
    #[test]
    fn should_drop_the_last_created_at_of_a_sweep_cut_at_its_budget() {
        let budget = (CONTACT_REQUEST_PAGE_SIZE * MAX_CONTACT_REQUEST_PAGES_PER_SWEEP) as u64;
        assert_eq!(
            created_at(sweep((0..budget - 2).chain([budget; 2])), true),
            ((0..budget - 2).collect(), false)
        );
    }

    /// A page of one `$createdAt` cannot be resumed after: no documents, and
    /// not complete.
    #[test]
    fn should_keep_nothing_of_a_page_sharing_one_created_at() {
        assert_eq!(created_at(sweep([5; 150]), false), (vec![], false));
    }

    #[test]
    fn pagination_continues_until_budget_then_stops() {
        let full = CONTACT_REQUEST_PAGE_SIZE as usize;
        // Full page, still under budget → keep draining.
        let budget = MAX_CONTACT_REQUEST_PAGES_PER_SWEEP;
        assert!(should_fetch_another_contact_request_page(full, 1, budget));
        assert!(should_fetch_another_contact_request_page(
            full,
            budget - 1,
            budget
        ));
        // Full page, budget reached → stop (the high-water cursor resumes the
        // remainder next sweep; a spam flood can't force an unbounded fetch).
        assert!(!should_fetch_another_contact_request_page(
            full, budget, budget
        ));
        // A one-page sweep stops after its first full page.
        assert!(!should_fetch_another_contact_request_page(full, 1, 1));
        // A short page is exhaustion — stop regardless of how few pages ran.
        assert!(!should_fetch_another_contact_request_page(
            full - 1,
            1,
            budget
        ));
        assert!(!should_fetch_another_contact_request_page(0, 1, budget));
    }

    #[cfg(feature = "mocks")]
    mod with_mock_sdk {
        use super::*;
        use crate::platform::dashpay::contact_request_queries::DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL;
        use crate::platform::documents::document_query::DocumentQuery;
        use crate::{Sdk, SdkBuilder};
        use dapi_grpc::platform::v0::get_documents_request::get_documents_request_v0::Start;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::DataContract;
        use dpp::platform_value::platform_value;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::version::feature_initial_protocol_versions::DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION;
        use dpp::version::PlatformVersion;
        use drive::query::{OrderClause, WhereClause, WhereOperator};
        use std::sync::Arc;
        use std::time::Duration;
        use web_time::Instant;

        /// Serves the DashPay contract (nothing else), so the sweep's contract lookup never
        /// reaches the network or a dump directory
        struct DashpayOnlyContextProvider(Arc<DataContract>);

        impl dash_context_provider::ContextProvider for DashpayOnlyContextProvider {
            fn get_data_contract(
                &self,
                id: &Identifier,
                _platform_version: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, crate::error::ContextProviderError> {
                Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
            }

            fn get_token_configuration(
                &self,
                _token_id: &Identifier,
            ) -> Result<
                Option<
                    dpp::data_contract::associated_token::token_configuration::TokenConfiguration,
                >,
                crate::error::ContextProviderError,
            > {
                Ok(None)
            }

            fn get_quorum_public_key(
                &self,
                _quorum_type: u32,
                _quorum_hash: [u8; 32],
                _core_chain_locked_height: u32,
            ) -> Result<[u8; 48], crate::error::ContextProviderError> {
                Err(crate::error::ContextProviderError::Config(
                    "no quorum keys in this test".to_string(),
                ))
            }

            fn get_platform_activation_height(
                &self,
            ) -> Result<dpp::prelude::CoreBlockHeight, crate::error::ContextProviderError>
            {
                Ok(1)
            }
        }

        /// The page of requests to `recipient` from `start`, built here rather than with the
        /// code under test, so a request shaped differently matches no expectation
        fn received_page_query(
            contract: &Arc<DataContract>,
            recipient: Identifier,
            start: Option<Start>,
        ) -> DocumentQuery {
            DocumentQuery {
                select: drive::query::SelectProjection::documents(),
                data_contract: Arc::clone(contract),
                document_type_name: "contactRequest".to_string(),
                where_clauses: vec![WhereClause {
                    field: "toUserId".to_string(),
                    operator: WhereOperator::Equal,
                    value: platform_value!(recipient),
                }],
                time_range_clauses: vec![],
                integer_range_clauses: vec![],
                sub_queries: vec![],
                group_by: vec![],
                having: vec![],
                order_by_clauses: vec![OrderClause {
                    field: "$createdAt".to_string(),
                    ascending: true,
                }],
                limit: CONTACT_REQUEST_PAGE_SIZE,
                offset: None,
                start,
            }
        }

        /// Before PV14 only the first page of a sweep can be kept, so a backlog of several
        /// pages costs one request: the mock answers only the first page, and asking for the
        /// second would fail the sweep
        #[tokio::test]
        async fn should_read_one_page_of_a_resumable_sweep_before_pv14() {
            let version = PlatformVersion::get(13).expect("expected protocol version 13");
            let contract = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, version)
                    .expect("expected the dashpay contract"),
            );
            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_version(version)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&contract)))
                .build()
                .expect("expected a mock sdk");
            let recipient = Identifier::new([7; 32]);
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, ContactRequestDocuments>(
                    received_page_query(&contract, recipient, None),
                    Some(sweep(0..CONTACT_REQUEST_PAGE_SIZE as u64)),
                )
                .await
                .expect("expected to register the first page");

            let resumable = sdk
                .fetch_received_contact_requests_resumable(recipient, None)
                .await
                .expect("expected one page to answer");

            assert_eq!(
                resumable.documents.len(),
                CONTACT_REQUEST_PAGE_SIZE as usize - 1
            );
            assert!(!resumable.complete);
        }

        /// The contact requests that name a key exchange are the documents of another type,
        /// `contactRequestV2`, so they are read by a query of their own: the mock answers that
        /// query alone, and a
        /// query for `contactRequest` documents would fail the sweep. The classical helper
        /// keeps asking for `contactRequest`.
        #[tokio::test]
        async fn should_read_contact_requests_v2_from_their_own_document_type() {
            let version = PlatformVersion::latest();
            let contract = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, version)
                    .expect("expected the dashpay contract"),
            );
            let recipient = Identifier::new([7; 32]);
            let v2_query = DocumentQuery {
                document_type_name: "contactRequestV2".to_string(),
                ..received_page_query(&contract, recipient, None)
            };

            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_version(version)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&contract)))
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, ContactRequestDocuments>(
                    v2_query,
                    Some(sweep(0..3)),
                )
                .await
                .expect("expected to register the contactRequestV2 page");

            let v2 = sdk
                .fetch_received_contact_requests_v2_resumable(recipient, None)
                .await
                .expect("expected the contactRequestV2 documents");
            assert_eq!(v2.documents.len(), 3);
            assert!(v2.complete);
            // The whole sweep, as a caller with its own high-water mark reads it.
            assert_eq!(
                sdk.fetch_received_contact_requests_v2(recipient, None)
                    .await
                    .expect("expected the contactRequestV2 documents")
                    .len(),
                3
            );

            sdk.fetch_received_contact_requests_resumable(recipient, None)
                .await
                .expect_err("the classical requests are another query, which is not staged");
        }

        /// Before protocol version 16 DashPay has no `contactRequestV2`. A poll reads the
        /// network's DashPay, finds no such type and answers no requests, empty and complete.
        /// For [`DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL`] the next polls answer the same without
        /// a request, the answer withdrawn from the mock notwithstanding. Once the TTL has
        /// passed a poll reads the network's DashPay again: a network that has upgraded meanwhile
        /// gives the type, and the poll reads the `contactRequestV2` documents.
        #[tokio::test]
        async fn should_keep_the_networks_answer_of_no_contact_requests_v2_for_the_ttl() {
            let before = PlatformVersion::get(15).expect("expected protocol version 15");
            let held = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, before)
                    .expect("expected the dashpay contract"),
            );
            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_version(before)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&held)))
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch(held.id(), Some(held.as_ref().clone()))
                .await
                .expect("expected to register the DashPay fetch");
            let identity_id = Identifier::new([7; 32]);

            let first = sdk
                .fetch_received_contact_requests_v2_resumable(identity_id, None)
                .await
                .expect("expected an empty answer");
            assert!(first.documents.is_empty() && first.complete);

            assert!(
                sdk.mock()
                    .remove_fetch_expectation::<DataContract, _>(held.id())
                    .await,
                "the network's answer is withdrawn"
            );
            for resumable in [
                sdk.fetch_received_contact_requests_v2_resumable(identity_id, None)
                    .await,
                sdk.fetch_sent_contact_requests_v2_resumable(identity_id, Some(5))
                    .await,
            ] {
                let resumable = resumable.expect("the kept answer, without a request");
                assert!(resumable.documents.is_empty());
                assert!(resumable.complete);
            }
            for documents in [
                sdk.fetch_received_contact_requests_v2(identity_id, None)
                    .await,
                sdk.fetch_sent_contact_requests_v2(identity_id, Some(5))
                    .await,
            ] {
                assert!(documents
                    .expect("the kept answer, without a request")
                    .is_empty());
            }

            // The TTL has passed: the network's DashPay is read again, and none is staged
            sdk.dashpay_contact_request_v2_absence.record_at(
                Instant::now()
                    .checked_sub(DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL + Duration::from_secs(1))
                    .expect("an instant before the TTL"),
            );
            sdk.fetch_received_contact_requests_v2_resumable(identity_id, None)
                .await
                .expect_err("the answer expired, so the network's DashPay is read again");
        }

        /// An SDK whose context provider still serves the DashPay from before protocol version
        /// 16, as a poller left running across the upgrade: it reads the network's DashPay, and
        /// then the `contactRequestV2` documents. An empty, complete answer would hide them.
        #[tokio::test]
        async fn should_read_the_networks_dashpay_when_the_provider_holds_one_from_before_16() {
            let latest = PlatformVersion::latest();
            let held = Arc::new(
                load_system_data_contract(
                    SystemDataContract::Dashpay,
                    PlatformVersion::get(15).expect("expected protocol version 15"),
                )
                .expect("expected the dashpay contract"),
            );
            let current = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, latest)
                    .expect("expected the dashpay contract"),
            );
            let recipient = Identifier::new([7; 32]);
            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_initial_version(latest)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&held)))
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch(current.id(), Some(current.as_ref().clone()))
                .await
                .expect("expected to register the DashPay fetch");
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, ContactRequestDocuments>(
                    DocumentQuery {
                        document_type_name: "contactRequestV2".to_string(),
                        ..received_page_query(&current, recipient, None)
                    },
                    Some(sweep(0..3)),
                )
                .await
                .expect("expected to register the contactRequestV2 page");

            let v2 = sdk
                .fetch_received_contact_requests_v2_resumable(recipient, None)
                .await
                .expect("expected the contactRequestV2 documents");

            assert_eq!(v2.documents.len(), 3);
            assert!(v2.complete);
        }

        /// Serves no contract and keeps none it is given: a provider whose registration is the
        /// trait's default no-op.
        struct NoContractProvider;

        impl dash_context_provider::ContextProvider for NoContractProvider {
            fn get_data_contract(
                &self,
                _id: &Identifier,
                _platform_version: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, crate::error::ContextProviderError> {
                Ok(None)
            }

            fn get_token_configuration(
                &self,
                _token_id: &Identifier,
            ) -> Result<
                Option<
                    dpp::data_contract::associated_token::token_configuration::TokenConfiguration,
                >,
                crate::error::ContextProviderError,
            > {
                Ok(None)
            }

            fn get_quorum_public_key(
                &self,
                _quorum_type: u32,
                _quorum_hash: [u8; 32],
                _core_chain_locked_height: u32,
            ) -> Result<[u8; 48], crate::error::ContextProviderError> {
                Err(crate::error::ContextProviderError::Config(
                    "no quorum keys in this test".to_string(),
                ))
            }

            fn get_platform_activation_height(
                &self,
            ) -> Result<dpp::prelude::CoreBlockHeight, crate::error::ContextProviderError>
            {
                Ok(1)
            }
        }

        /// An SDK built without proofs reads the network's DashPay with a proof anyway and
        /// decides from it: a deployed DashPay without `contactRequestV2` answers none, empty
        /// and complete; with no proved answer to read, the poll fails instead of answering
        /// from the provider's copy.
        #[tokio::test]
        async fn should_decide_contact_requests_v2_from_a_proved_read_without_proofs() {
            use dapi_grpc::platform::v0::{get_data_contract_request, GetDataContractRequest};

            let before = PlatformVersion::get(15).expect("expected protocol version 15");
            let held = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, before)
                    .expect("expected the dashpay contract"),
            );
            let proved_read = GetDataContractRequest {
                version: Some(get_data_contract_request::Version::V0(
                    get_data_contract_request::GetDataContractRequestV0 {
                        id: held.id().to_vec(),
                        prove: true,
                    },
                )),
            };

            let unread: Sdk = SdkBuilder::new_mock()
                .with_version(before)
                .with_proofs(false)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&held)))
                .build()
                .expect("expected a mock sdk");
            unread
                .fetch_received_contact_requests_v2_resumable(Identifier::new([7; 32]), None)
                .await
                .expect_err("no proved answer is staged, so the poll fails");

            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_version(before)
                .with_proofs(false)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&held)))
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch::<DataContract, _>(proved_read, Some(held.as_ref().clone()))
                .await
                .expect("expected to register the proved DashPay read");
            let resumable = sdk
                .fetch_received_contact_requests_v2_resumable(Identifier::new([7; 32]), None)
                .await
                .expect("the deployed DashPay answers");
            assert!(resumable.documents.is_empty());
            assert!(resumable.complete);
        }

        /// A kept answer of no `contactRequestV2` ends once a verified answer shows the network
        /// at protocol version 16, which is when the type comes: the next poll reads the
        /// network's DashPay again within the TTL, and then the `contactRequestV2` documents.
        #[tokio::test]
        async fn should_read_again_once_a_verified_answer_shows_protocol_version_16() {
            let before = PlatformVersion::get(15).expect("expected protocol version 15");
            let held = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, before)
                    .expect("expected the dashpay contract"),
            );
            let current = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                    .expect("expected the dashpay contract"),
            );
            let recipient = Identifier::new([7; 32]);
            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_initial_version(before)
                .with_context_provider(DashpayOnlyContextProvider(Arc::clone(&held)))
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch(held.id(), Some(held.as_ref().clone()))
                .await
                .expect("expected to register the DashPay fetch");
            let first = sdk
                .fetch_received_contact_requests_v2_resumable(recipient, None)
                .await
                .expect("expected an empty answer");
            assert!(first.documents.is_empty() && first.complete);

            // The network upgrades, and a verified answer shows it
            assert!(
                sdk.mock()
                    .remove_fetch_expectation::<DataContract, _>(held.id())
                    .await
            );
            sdk.mock()
                .expect_fetch(current.id(), Some(current.as_ref().clone()))
                .await
                .expect("expected to register the DashPay fetch");
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, ContactRequestDocuments>(
                    DocumentQuery {
                        document_type_name: "contactRequestV2".to_string(),
                        ..received_page_query(&current, recipient, None)
                    },
                    Some(sweep(0..3)),
                )
                .await
                .expect("expected to register the contactRequestV2 page");
            sdk.mock_verified_protocol_version(
                DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION,
            )
            .expect("a verified version");

            let v2 = sdk
                .fetch_received_contact_requests_v2_resumable(recipient, None)
                .await
                .expect("expected the contactRequestV2 documents");
            assert_eq!(v2.documents.len(), 3);
        }

        /// A provider that keeps no contract does not make every poll read DashPay: the first
        /// poll reads it once and keeps the answer of no `contactRequestV2`, and a poll within
        /// the TTL makes no read, the network's answer withdrawn from the mock notwithstanding.
        #[tokio::test]
        async fn should_read_dashpay_once_per_ttl_for_a_provider_that_keeps_no_contract() {
            let before = PlatformVersion::get(15).expect("expected protocol version 15");
            let deployed = load_system_data_contract(SystemDataContract::Dashpay, before)
                .expect("expected the dashpay contract");
            let mut sdk: Sdk = SdkBuilder::new_mock()
                .with_version(before)
                .with_context_provider(NoContractProvider)
                .build()
                .expect("expected a mock sdk");
            sdk.mock()
                .expect_fetch(deployed.id(), Some(deployed.clone()))
                .await
                .expect("expected to register the DashPay fetch");
            let identity_id = Identifier::new([7; 32]);

            let first = sdk
                .fetch_received_contact_requests_v2_resumable(identity_id, None)
                .await
                .expect("expected an empty answer");
            assert!(first.documents.is_empty() && first.complete);

            assert!(
                sdk.mock()
                    .remove_fetch_expectation::<DataContract, _>(deployed.id())
                    .await
            );
            let second = sdk
                .fetch_received_contact_requests_v2_resumable(identity_id, None)
                .await
                .expect("the kept answer, with no read");
            assert!(second.documents.is_empty() && second.complete);
        }

        /// An SDK whose read of the network's DashPay fails reports the failure, not an inbox
        /// without requests: no answer is staged, so the read fails.
        #[tokio::test]
        async fn should_fail_rather_than_read_no_contact_requests_v2_unverified() {
            let before = PlatformVersion::get(14).expect("expected protocol version 14");
            let held = Arc::new(
                load_system_data_contract(SystemDataContract::Dashpay, before)
                    .expect("expected the dashpay contract"),
            );
            let sdk: Sdk = SdkBuilder::new_mock()
                .with_initial_version(before)
                .with_context_provider(DashpayOnlyContextProvider(held))
                .build()
                .expect("expected a mock sdk");

            sdk.fetch_received_contact_requests_v2_resumable(Identifier::new([7; 32]), None)
                .await
                .expect_err("the version read fails, and so does the sweep");
        }
    }
}
