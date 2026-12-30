use dpp::identifier::Identifier;
use sqlparser::parser::ParserError;

/// Query errors
#[derive(Debug, thiserror::Error)]
pub enum QuerySyntaxError {
    /// Deserialization
    #[error("deserialization error: {0}")]
    DeserializationError(String),
    /// Unsupported error
    #[error("unsupported error: {0}")]
    Unsupported(String),
    /// Invalid SQL error
    #[error("sql parsing error: {0}")]
    SQLParsingError(#[from] ParserError),
    /// Invalid SQL error
    #[error("invalid sql error: {0}")]
    InvalidSQL(String),

    /// We asked for nothing
    #[error("no query items error: {0}")]
    NoQueryItems(&'static str),
    ///DataContract not found error
    #[error("contract not found error: {0}")]
    DataContractNotFound(&'static str),
    /// Document type not found error
    #[error("document type not found error: {0}")]
    DocumentTypeNotFound(&'static str),

    /// Duplicate non groupable clause on same field error
    #[error("duplicate non groupable clause on same field error: {0}")]
    DuplicateNonGroupableClauseSameField(&'static str),
    /// Multiple in clauses error
    #[error("multiple in clauses error: {0}")]
    MultipleInClauses(&'static str),
    /// Multiple range clauses error
    #[error("multiple range clauses error: {0}")]
    MultipleRangeClauses(&'static str),
    /// Range clauses not groupable error
    #[error("range clauses not groupable error: {0}")]
    RangeClausesNotGroupable(&'static str),

    /// Invalid between clause error
    #[error("invalid BETWEEN clause error: {0}")]
    InvalidBetweenClause(&'static str),
    /// Invalid in clause error
    #[error("invalid IN clause error: {0}")]
    InvalidInClause(String),
    /// Invalid starts with clause error
    #[error("invalid STARTSWITH clause error: {0}")]
    InvalidStartsWithClause(&'static str),

    /// Invalid where clause order error
    #[error("invalid where clause order error: {0}")]
    InvalidWhereClauseOrder(&'static str),
    /// Invalid where clause components error
    #[error("invalid where clause components error: {0}")]
    InvalidWhereClauseComponents(&'static str),

    /// Invalid orderBy properties error
    #[error("invalid order by properties error: {0}")]
    InvalidOrderByProperties(&'static str),
    /// Invalid orderBy properties order error
    #[error("invalid order by properties order error: {0}")]
    InvalidOrderByPropertiesOrder(&'static str),

    /// Invalid contract id error
    #[error("invalid contract id error: {0}")]
    InvalidContractId(&'static str),
    /// Query for a key has an invalid parameter
    #[error("query invalid key parameter error: {0}")]
    InvalidKeyParameter(String),
    /// Query invalid limit error
    #[error("query invalid limit error: {0}")]
    InvalidLimit(String),
    /// Query invalid parameter error
    #[error("query invalid parameter error: {0}")]
    InvalidParameter(String),
    /// Query invalid format for where clause error
    #[error("query invalid format for where clause error: {0}")]
    InvalidFormatWhereClause(String),

    /// Conflicting conditions error
    #[error("conflicting conditions error: {0}")]
    ConflictingConditions(&'static str),

    /// Duplicate start conditions error
    #[error("duplicate start conditions error: {0}")]
    DuplicateStartConditions(&'static str),
    /// Start document not found error
    #[error("start document not found error: {0}")]
    StartDocumentNotFound(&'static str),

    /// Invalid document type error
    #[error("invalid document type error: {0}")]
    InvalidDocumentType(&'static str),

    /// Where clause on non indexed property error
    #[error("where clause on non indexed property error: {0}")]
    WhereClauseOnNonIndexedProperty(String),
    /// Query is too far from index error
    #[error("query is too far from index: {0}")]
    QueryTooFarFromIndex(&'static str),
    /// Query on document type with no indexes error
    #[error("query on document type with no indexes: {0}")]
    QueryOnDocumentTypeWithNoIndexes(&'static str),

    /// Missing order by for range error
    #[error("missing order by for range error: {0}")]
    MissingOrderByForRange(&'static str),

    /// Range operator not in final index error
    #[error("range operator not in final index error: {0}")]
    RangeOperatorNotInFinalIndex(&'static str),
    /// In operator not in final indexes error
    #[error("in operator not in final indexes error: {0}")]
    InOperatorNotInFinalIndexesIndex(&'static str),
    /// Range operator does not have order by error
    #[error("range operator does not have order by error: {0}")]
    RangeOperatorDoesNotHaveOrderBy(&'static str),

    /// Validation error
    #[error("validation error: {0}")]
    Validation(&'static str),
    /// Where condition properties number error
    #[error("where condition properties number error: {0}")]
    WhereConditionPropertiesNumber(&'static str),

    /// Starts with illegal string error
    #[error("starts with illegal string error: {0}")]
    StartsWithIllegalString(&'static str),

    /// Invalid identity prove request error
    #[error("invalid identity prove request error: {0}")]
    InvalidIdentityProveRequest(&'static str),

    /// Requesting proof with offset error
    #[error("requesting proof with offset error: {0}")]
    RequestingProofWithOffset(String),

    /// Unknown index error
    #[error("unknown error: {0}")]
    UnknownIndex(String),

    /// Missing index values for query
    #[error("incorrect index values error: {0}")]
    IndexValuesError(String),

    /// A request answered with every key of an identity named one that holds more keys than
    /// one answer does. The SDK recognizes the text up to the colon.
    #[error(
        "identity {identity_id} holds more than the {max_keys} keys one answer holds: ask for \
         the keys that are needed, or for all keys page by page, with a request version that \
         selects keys, served from protocol version 16 (getIdentity V1, \
         getIdentityByPublicKeyHash V1 or getIdentityByNonUniquePublicKeyHash V2, and \
         getIdentityKeys V1 for the pages after the first)"
    )]
    IdentityTooLargeForOneAnswer {
        /// The identity.
        identity_id: Identifier,
        /// The most keys one answer holds.
        max_keys: u16,
    },
}
