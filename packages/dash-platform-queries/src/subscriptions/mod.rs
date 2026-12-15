//! Filters for the `subscribeToStateTransitions` stream: the SDK builds them, DAPI evaluates
//! them against committed state transitions.
//!
//! [`StateTransitionFilter`] converts to and from its wire message;
//! [`ResolvedFilters::resolve`] validates a request's filters and binds each document filter to
//! its data contract, and [`ResolvedFilters::matches`] tells which filters a transition matches.
//!
//! Matching reads only what a transition says: of a document before the transition only the
//! `$id` is known, except for the delete of an indexOnly document, which carries its values.
//! A filter is bound to the contract version current when it is resolved; from protocol 14
//! contract updates cannot change what it reads.

mod participants;
mod proto;
mod resolved;
#[cfg(test)]
mod tests;

use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::query::{ValueClause, WhereClause};

pub use proto::subscribe_request;
pub use resolved::{FilterMatch, ResolvedFilters};

/// Most filters one subscription may carry.
pub const MAX_FILTERS: usize = 16;
/// Most addresses one address filter may watch.
pub const MAX_ADDRESSES_PER_FILTER: usize = 256;
/// Most identities one identity filter may watch.
pub const MAX_IDENTITIES_PER_FILTER: usize = 64;
/// Most owner ids (transfer recipients or buyers) one action match may list.
pub const MAX_OWNER_IDS_PER_ACTION: usize = 64;
/// Most action matches one document filter may carry.
pub const MAX_ACTIONS_PER_DOCUMENT_FILTER: usize = 12;
/// Most where clauses one action match may carry, per document side.
pub const MAX_CLAUSES_PER_ACTION: usize = 16;
/// How far above its tip a node lets a subscription start. It starts such a subscription at
/// the block after its tip, so a stream opens at most this many blocks below the height it
/// was asked to start at, and a client refuses one that opens lower.
pub const MAX_START_ABOVE_TIP: u64 = 1_000;

/// Decode a state transition a block committed, as the block's protocol version
/// (`platform_version`) decoded it for execution: from the version whose
/// `decode_raw_state_transitions` takes a raw transition to be exactly one encoded
/// transition, bytes left over after it are refused; before, they were ignored, and a
/// transition with something appended executed. A generation of that method this build does
/// not know is refused, as execution refuses it: its rules are not known here.
pub fn decode_committed_state_transition(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    match platform_version
        .drive_abci
        .methods
        .state_transition_processing
        .decode_raw_state_transitions
    {
        0 => StateTransition::deserialize_from_bytes_untrusted_in_version(bytes, platform_version),
        // Generation 2 changes the pre-decode size check. The encoding of a
        // transition that made it into a block is still exact.
        1 | 2 => StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
            bytes,
            platform_version,
        ),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "decode_committed_state_transition".to_string(),
            known_versions: vec![0, 1, 2],
            received: version,
        }),
    }
}

/// Which side of a transition a watched address must be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Role {
    /// Either side.
    #[default]
    Any,
    /// An address input the transition spends from.
    Sender,
    /// An address the transition names as an output or change output. It is credited what
    /// execution leaves for it, which can be nothing: a shield from an asset lock names
    /// where its surplus goes and may leave none.
    Recipient,
}

impl Role {
    /// Whether a party on side `side` satisfies this role.
    pub fn admits(self, side: Role) -> bool {
        self == Role::Any || self == side
    }
}

/// A document transition's action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DocumentAction {
    /// A document is created.
    Create,
    /// A document is replaced.
    Replace,
    /// A document is deleted, including the delete of an indexOnly document.
    Delete,
    /// A document is transferred to another identity.
    Transfer,
    /// A document's price is set.
    UpdatePrice,
    /// A document is purchased.
    Purchase,
}

/// One action of a [`DocumentFilter`], optionally narrowed by clauses (ANDed together).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DocumentActionMatch {
    /// The action; `None` only while building, rejected when resolved.
    pub action: Option<DocumentAction>,
    /// Create and replace: clauses on the document data the transition carries.
    pub new_document_where: Vec<WhereClause>,
    /// Clauses on the document as it was before the transition: `$id` only, except for the
    /// delete of an indexOnly document.
    pub original_document_where: Vec<WhereClause>,
    /// Transfer: the recipient, purchase: the buyer, must be one of these identities.
    pub owner_ids: Vec<Identifier>,
    /// Update price: constraint on the new price.
    pub price: Option<ValueClause>,
}

impl DocumentActionMatch {
    /// Match every transition with `action`.
    pub fn new(action: DocumentAction) -> Self {
        Self {
            action: Some(action),
            ..Default::default()
        }
    }

    /// Add a clause on the new document data.
    pub fn with_new_document_where(mut self, clause: WhereClause) -> Self {
        self.new_document_where.push(clause);
        self
    }

    /// Add a clause on the document before the transition.
    pub fn with_original_document_where(mut self, clause: WhereClause) -> Self {
        self.original_document_where.push(clause);
        self
    }

    /// Require the transfer recipient or the buyer to be one of `owner_ids`.
    pub fn with_owner_ids(mut self, owner_ids: impl IntoIterator<Item = Identifier>) -> Self {
        self.owner_ids.extend(owner_ids);
        self
    }

    /// Constrain the new price of an update-price.
    pub fn with_price(mut self, price: ValueClause) -> Self {
        self.price = Some(price);
        self
    }

    fn has_constraints(&self) -> bool {
        !self.new_document_where.is_empty()
            || !self.original_document_where.is_empty()
            || !self.owner_ids.is_empty()
            || self.price.is_some()
    }
}

/// Document transitions, in batch transitions, on one data contract.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentFilter {
    /// The data contract.
    pub data_contract_id: Identifier,
    /// `None`: every document type of the contract; the actions may then carry no clauses.
    pub document_type_name: Option<String>,
    /// Empty: every document transition, including an erase (the purge of a deleted document's
    /// retained revisions). No [`DocumentAction`] names an erase, so a filter that lists
    /// actions never delivers one.
    pub actions: Vec<DocumentActionMatch>,
    /// The identity that owns (signs) the batch.
    pub batch_owner_id: Option<Identifier>,
}

impl DocumentFilter {
    /// Every document transition on `data_contract_id`, erases included.
    pub fn new(data_contract_id: Identifier) -> Self {
        Self {
            data_contract_id,
            document_type_name: None,
            actions: Vec::new(),
            batch_owner_id: None,
        }
    }

    /// Only documents of `document_type_name`.
    pub fn with_document_type(mut self, document_type_name: impl Into<String>) -> Self {
        self.document_type_name = Some(document_type_name.into());
        self
    }

    /// Add an action alternative.
    pub fn with_action(mut self, action: DocumentActionMatch) -> Self {
        self.actions.push(action);
        self
    }

    /// Only batches owned (signed) by `batch_owner_id`.
    pub fn with_batch_owner(mut self, batch_owner_id: Identifier) -> Self {
        self.batch_owner_id = Some(batch_owner_id);
        self
    }
}

/// One filter of a state transition subscription.
#[derive(Debug, Clone, PartialEq)]
pub enum StateTransitionFilter {
    /// Document transitions on one data contract.
    Documents(DocumentFilter),
    /// Transitions that name one of these platform addresses on the `role` side.
    Addresses {
        /// The watched addresses.
        addresses: Vec<PlatformAddress>,
        /// The side they must be on.
        role: Role,
    },
    /// Transitions that credit one of these identities: an existing identity the transition
    /// credits and that did not sign it. That is the recipient of an identity credit transfer,
    /// and the identity of a top-up from an asset lock, from addresses or from the shielded
    /// pool. Credits the transition does not name the identity for are not matched: a
    /// document's or token's sale proceeds, and moderators-pot payouts (a claim of the
    /// moderators pot, and the settle a moderator's addition or removal triggers), whose
    /// recipients come from state. Neither is the initial balance of a created identity.
    IdentityRecipients(Vec<Identifier>),
}

impl StateTransitionFilter {
    /// The data contract a document filter names.
    pub fn document_data_contract_id(&self) -> Option<Identifier> {
        match self {
            StateTransitionFilter::Documents(filter) => Some(filter.data_contract_id),
            StateTransitionFilter::Addresses { .. }
            | StateTransitionFilter::IdentityRecipients(_) => None,
        }
    }
}

/// Why a subscription's filters cannot be served.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubscriptionFilterError {
    /// The request as a whole is malformed.
    #[error("invalid subscription request: {0}")]
    InvalidRequest(String),
    /// One filter is malformed or cannot be decided from a transition.
    #[error("invalid subscription filter {index}: {message}")]
    InvalidFilter {
        /// Position of the filter in the request.
        index: usize,
        /// What is wrong.
        message: String,
    },
    /// A document filter names a data contract that does not exist.
    #[error("data contract {0} not found")]
    DataContractNotFound(Identifier),
}

/// Checks that a subscription carries 1 to [`MAX_FILTERS`] filters.
pub fn check_filter_count(count: usize) -> Result<(), SubscriptionFilterError> {
    if count == 0 || count > MAX_FILTERS {
        return Err(SubscriptionFilterError::InvalidRequest(format!(
            "a subscription takes 1 to {MAX_FILTERS} filters, got {count}"
        )));
    }
    Ok(())
}

impl SubscriptionFilterError {
    fn filter(index: usize, message: impl Into<String>) -> Self {
        Self::InvalidFilter {
            index,
            message: message.into(),
        }
    }
}

fn missing_action() -> String {
    "every action match must name its action".to_string()
}
