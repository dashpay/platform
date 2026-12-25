// Conditional imports for the features "server" or "verify"
#[cfg(any(feature = "server", feature = "verify"))]
use {
    crate::{
        drive::identity::{
            identity_contract_info_group_path_key_purpose_vec, identity_key_tree_path_vec,
            identity_query_keys_security_level_tree_path_vec, identity_query_keys_tree_path_vec,
            identity_transfer_keys_path_vec,
            key::fetch::KeyKindRequestType::{AllKeysOfKindRequest, CurrentKeyOfKindRequest},
            key::fetch::KeyRequestType::{
                AllKeys, ContractBoundKey, ContractDocumentTypeBoundKey, ContractGroupBoundKey,
                KeysOfKinds, SearchKey, SpecificKeys,
            },
            key::selection::IdentityKeyKind,
            IdentityRootStructure,
        },
        drive::RootTree,
        error::{query::QuerySyntaxError, Error},
        query::{Query, QueryItem},
    },
    dpp::{
        identity::{KeyID, Purpose, SecurityLevel},
        version::PlatformVersion,
    },
    grovedb::{PathQuery, SizedQuery},
    integer_encoding::VarInt,
    std::collections::{BTreeMap, BTreeSet},
};

#[cfg(feature = "server")]
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;

#[cfg(feature = "server")]
use {
    crate::error::{drive::DriveError, fee::FeeError, identity::IdentityError},
    dpp::{
        fee::Credits, identity::IdentityPublicKey, serialization::PlatformDeserializableTrusted,
    },
    grovedb::{
        query_result_type::{
            Key, Path, PathKeyOptionalElementTrio, QueryResultElement, QueryResultElements,
        },
        Element,
        Element::Item,
    },
    std::collections::HashSet,
};

// Modules conditionally compiled for the feature "server"
#[cfg(feature = "server")]
mod fetch_all_current_identity_keys;
#[cfg(feature = "server")]
mod fetch_all_identity_keys;
#[cfg(feature = "server")]
mod fetch_identities_all_keys;
#[cfg(feature = "server")]
mod fetch_identity_keys;
#[cfg(feature = "server")]
mod fetch_withdrawal_destination_key;
#[cfg(feature = "server")]
pub use fetch_withdrawal_destination_key::WithdrawalDestinationKey;

#[cfg(any(feature = "server", feature = "verify"))]
/// The kind of keys you are requesting
/// A kind is a purpose/security level pair
/// Do you want to get all keys in that pair
/// Or just the current one?
///
/// For contract-bound keys the purpose subtree keeps its current key at the empty key: the
/// only key under `StorageKeyRequirements::Unique`, or a sibling reference to the newest key id
/// under `MultipleReferenceToLatest` (every bound authentication key). The key id entries hold
/// every key registered under `Multiple` or `MultipleReferenceToLatest`.
#[derive(Clone, Copy)]
pub enum KeyKindRequestType {
    /// Get only the last key of a certain kind
    CurrentKeyOfKindRequest,
    /// Get all keys of a certain kind. For contract-bound keys this lists the key id entries,
    /// skipping the current-key slot so the newest key is not repeated; a `Unique` bound key
    /// has no key id entry and is read with `CurrentKeyOfKindRequest`.
    AllKeysOfKindRequest,
}

#[cfg(any(feature = "server", feature = "verify"))]
/// The type of key request
#[derive(Clone)]
pub enum KeyRequestType {
    /// Get all keys of an identity
    AllKeys,
    /// Get specific keys for an identity
    SpecificKeys(Vec<KeyID>),
    /// Search for keys on an identity, as request V0 asks for it. The query selects nothing,
    /// so the answer holds no key, whatever keys the identity has. It cannot change: a client
    /// that sent V0 verifies the proof against it. [`KeyRequestType::KeysOfKinds`] is the
    /// search that finds keys.
    SearchKey(BTreeMap<PurposeU8, BTreeMap<SecurityLevelU8, KeyKindRequestType>>),
    /// The keys of these kinds, read from the identity's key index: the last entry of a kind,
    /// or the first entries, as many as the limit. The limit is one of each kind. Answered in
    /// the order of the kinds, then in storage order.
    KeysOfKinds(BTreeMap<IdentityKeyKind, KeyKindRequestType>),
    /// Recent withdrawal keys
    RecentWithdrawalKeys,
    /// Search for contract bound keys
    ContractBoundKey([u8; 32], Purpose, KeyKindRequestType),
    /// Search for contract bound keys
    ContractDocumentTypeBoundKey([u8; 32], String, Purpose, KeyKindRequestType),
    /// Search for keys bound to a contract group
    ContractGroupBoundKey([u8; 32], Purpose, KeyKindRequestType),
    /// Get Current Authentication Master Key
    LatestAuthenticationMasterKey,
}

#[cfg(any(feature = "server", feature = "verify"))]
/// The key purpose as u8.
pub type PurposeU8 = u8;
#[cfg(any(feature = "server", feature = "verify"))]
/// The key security level as u8.
pub type SecurityLevelU8 = u8;

#[cfg(feature = "server")]
/// Type alias for a hashset of IdentityPublicKey Ids as the outcome of the query.
pub type KeyIDHashSet = HashSet<KeyID>;

#[cfg(feature = "server")]
/// Type alias for a vec of IdentityPublicKey Ids as the outcome of the query.
pub type KeyIDVec = Vec<KeyID>;

#[cfg(feature = "server")]
/// Type alias for a vec of IdentityPublicKeys as the outcome of the query.
pub type KeyVec = Vec<IdentityPublicKey>;

#[cfg(feature = "server")]
/// Type alias for a vec of serialized IdentityPublicKeys as the outcome of the query.
pub type SerializedKeyVec = Vec<Vec<u8>>;

#[cfg(feature = "server")]
/// Type alias for a single IdentityPublicKey as the outcome of the query.
pub type SingleIdentityPublicKeyOutcome = IdentityPublicKey;

#[cfg(feature = "server")]
/// Type alias for an optional single IdentityPublicKey as the outcome of the query.
pub type OptionalSingleIdentityPublicKeyOutcome = Option<IdentityPublicKey>;

#[cfg(feature = "server")]
/// Type alias for a Vector for key id to identity public key pair common pattern.
pub type KeyIDIdentityPublicKeyPairVec = Vec<(KeyID, IdentityPublicKey)>;

#[cfg(feature = "server")]
/// Type alias for a Vector for key id to optional identity public key pair common pattern.
pub type KeyIDOptionalIdentityPublicKeyPairVec = Vec<(KeyID, Option<IdentityPublicKey>)>;

#[cfg(feature = "server")]
/// Type alias for a Vector for query key path to optional identity public key pair common pattern.
pub type QueryKeyPathOptionalIdentityPublicKeyTrioVec = Vec<(Path, Key, Option<IdentityPublicKey>)>;

#[cfg(feature = "server")]
/// Type alias for a bTreemap for a key id to identity public key pair common pattern.
pub type KeyIDIdentityPublicKeyPairBTreeMap = BTreeMap<KeyID, IdentityPublicKey>;

#[cfg(feature = "server")]
/// Type alias for a bTreemap for a key id to optional identity public key pair common pattern.
pub type KeyIDOptionalIdentityPublicKeyPairBTreeMap = BTreeMap<KeyID, Option<IdentityPublicKey>>;

#[cfg(feature = "server")]
/// Type alias for a bTreemap for a query key path to optional identity public key pair common pattern.
pub type QueryKeyPathOptionalIdentityPublicKeyTrioBTreeMap =
    BTreeMap<(Path, Key), Option<IdentityPublicKey>>;

#[cfg(feature = "server")]
/// A trait to get typed results from raw results from Drive
pub trait IdentityPublicKeyResult {
    /// Get a typed result from a trio of path key elements
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error>
    where
        Self: Sized;
    /// Get a typed result from query results
    fn try_from_query_results(
        value: QueryResultElements,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error>
    where
        Self: Sized;
}

#[cfg(feature = "server")]
fn element_to_serialized_identity_public_key(element: Element) -> Result<Vec<u8>, Error> {
    let Item(value, _) = element else {
        return Err(Error::Drive(DriveError::CorruptedElementType(
            "expected item for identity public key",
        )));
    };

    Ok(value)
}

#[cfg(feature = "server")]
fn element_to_identity_public_key(element: Element) -> Result<IdentityPublicKey, Error> {
    let Item(value, _) = element else {
        return Err(Error::Drive(DriveError::CorruptedElementType(
            "expected item for identity public key",
        )));
    };

    IdentityPublicKey::deserialize_from_bytes_trusted(value.as_slice()).map_err(Error::from)
}

#[cfg(feature = "server")]
fn element_to_identity_public_key_id(element: Element) -> Result<KeyID, Error> {
    let public_key = element_to_identity_public_key(element)?;

    Ok(public_key.id())
}

#[cfg(feature = "server")]
fn element_to_identity_public_key_id_and_object_pair(
    element: Element,
) -> Result<(KeyID, IdentityPublicKey), Error> {
    let public_key = element_to_identity_public_key(element)?;

    Ok((public_key.id(), public_key))
}

#[cfg(feature = "server")]
fn element_to_identity_public_key_id_and_some_object_pair(
    element: Element,
) -> Result<(KeyID, Option<IdentityPublicKey>), Error> {
    let public_key = element_to_identity_public_key(element)?;

    Ok((public_key.id(), Some(public_key)))
}

#[cfg(feature = "server")]
fn key_and_optional_element_to_identity_public_key_id_and_object_pair(
    (_path, key, maybe_element): (Path, Key, Option<Element>),
) -> Result<(KeyID, Option<IdentityPublicKey>), Error> {
    if let Some(element) = maybe_element {
        let public_key = element_to_identity_public_key(element)?;

        return Ok((public_key.id(), Some(public_key)));
    }

    let (key_id, _) = KeyID::decode_var(key.as_slice()).ok_or_else(|| {
        Error::Drive(DriveError::CorruptedSerialization(String::from(
            "can't decode key id",
        )))
    })?;

    Ok((key_id, None))
}

#[cfg(feature = "server")]
fn supported_query_result_element_to_identity_public_key(
    query_result_element: QueryResultElement,
) -> Result<IdentityPublicKey, Error> {
    match query_result_element {
        QueryResultElement::ElementResultItem(element)
        | QueryResultElement::KeyElementPairResultItem((_, element))
        | QueryResultElement::PathKeyElementTrioResultItem((_, _, element)) => {
            element_to_identity_public_key(element)
        }
    }
}

#[cfg(feature = "server")]
fn supported_query_result_element_to_serialized_identity_public_key(
    query_result_element: QueryResultElement,
) -> Result<Vec<u8>, Error> {
    match query_result_element {
        QueryResultElement::ElementResultItem(element)
        | QueryResultElement::KeyElementPairResultItem((_, element))
        | QueryResultElement::PathKeyElementTrioResultItem((_, _, element)) => {
            element_to_serialized_identity_public_key(element)
        }
    }
}

#[cfg(feature = "server")]
fn supported_query_result_element_to_identity_public_key_id(
    query_result_element: QueryResultElement,
) -> Result<KeyID, Error> {
    match query_result_element {
        QueryResultElement::ElementResultItem(element)
        | QueryResultElement::KeyElementPairResultItem((_, element))
        | QueryResultElement::PathKeyElementTrioResultItem((_, _, element)) => {
            element_to_identity_public_key_id(element)
        }
    }
}

#[cfg(feature = "server")]
fn supported_query_result_element_to_identity_public_key_id_and_object_pair(
    query_result_element: QueryResultElement,
) -> Result<(KeyID, IdentityPublicKey), Error> {
    match query_result_element {
        QueryResultElement::ElementResultItem(element)
        | QueryResultElement::KeyElementPairResultItem((_, element))
        | QueryResultElement::PathKeyElementTrioResultItem((_, _, element)) => {
            element_to_identity_public_key_id_and_object_pair(element)
        }
    }
}

#[cfg(feature = "server")]
fn supported_query_result_element_to_identity_public_key_id_and_some_object_pair(
    query_result_element: QueryResultElement,
) -> Result<(KeyID, Option<IdentityPublicKey>), Error> {
    match query_result_element {
        QueryResultElement::ElementResultItem(element)
        | QueryResultElement::KeyElementPairResultItem((_, element))
        | QueryResultElement::PathKeyElementTrioResultItem((_, _, element)) => {
            element_to_identity_public_key_id_and_some_object_pair(element)
        }
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for SingleIdentityPublicKeyOutcome {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        let mut keys = value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key)
            .collect::<Result<Vec<_>, Error>>()?;

        if keys.is_empty() {
            return Err(Error::Identity(IdentityError::IdentityPublicKeyNotFound(
                "no result found".to_string(),
            )));
        }

        if keys.len() > 1 {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "more than one key was returned when expecting only one result",
            )));
        }

        Ok(keys.remove(0))
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let mut keys = value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key)
            .collect::<Result<Vec<_>, Error>>()?;

        if keys.is_empty() {
            return Err(Error::Identity(IdentityError::IdentityPublicKeyNotFound(
                "no result found".to_string(),
            )));
        }

        if keys.len() > 1 {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "more than one key was returned when expecting only one result",
            )));
        }

        Ok(keys.remove(0))
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for OptionalSingleIdentityPublicKeyOutcome {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        let mut keys = value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key)
            .collect::<Result<Vec<_>, Error>>()?;

        if keys.is_empty() {
            return Ok(None);
        }

        if keys.len() > 1 {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "more than one key was returned when expecting only one result",
            )));
        }

        Ok(Some(keys.remove(0)))
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let mut keys = value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key)
            .collect::<Result<Vec<_>, Error>>()?;

        if keys.is_empty() {
            return Ok(None);
        }

        if keys.len() > 1 {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "more than one key was returned when expecting only one result",
            )));
        }

        Ok(Some(keys.remove(0)))
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDHashSet {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key_id)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key_id)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key_id)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key_id)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for SerializedKeyVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_serialized_identity_public_key)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_serialized_identity_public_key)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDIdentityPublicKeyPairVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key_id_and_object_pair)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key_id_and_object_pair)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDOptionalIdentityPublicKeyPairVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .into_iter()
            .map(key_and_optional_element_to_identity_public_key_id_and_object_pair)
            .collect()
    }

    fn try_from_query_results(
        _value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        Err(Error::Drive(DriveError::NotSupported(
            "KeyIDOptionalIdentityPublicKeyPairVec try from QueryResultElements in IdentityPublicKeyResult",
        )))
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for QueryKeyPathOptionalIdentityPublicKeyTrioVec {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .into_iter()
            .map(|(path, key, maybe_element)| {
                let maybe_public_key = if let Some(element) = maybe_element {
                    Some(element_to_identity_public_key(element)?)
                } else {
                    None
                };

                Ok((path, key, maybe_public_key))
            })
            .collect()
    }

    fn try_from_query_results(
        _value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        Err(Error::Drive(DriveError::NotSupported(
            "QueryKeyPathOptionalIdentityPublicKeyTrioVec try from QueryResultElements",
        )))
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDIdentityPublicKeyPairBTreeMap {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        // We do not care about non-existence
        value
            .into_iter()
            .filter_map(|(_, _, maybe_element)| maybe_element)
            .map(element_to_identity_public_key_id_and_object_pair)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key_id_and_object_pair)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for KeyIDOptionalIdentityPublicKeyPairBTreeMap {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .into_iter()
            .map(key_and_optional_element_to_identity_public_key_id_and_object_pair)
            .collect()
    }

    fn try_from_query_results(
        value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .elements
            .into_iter()
            .map(supported_query_result_element_to_identity_public_key_id_and_some_object_pair)
            .collect()
    }
}

#[cfg(feature = "server")]
impl IdentityPublicKeyResult for QueryKeyPathOptionalIdentityPublicKeyTrioBTreeMap {
    fn try_from_path_key_optional(
        value: Vec<PathKeyOptionalElementTrio>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        value
            .into_iter()
            .map(|(path, key, maybe_element)| {
                let maybe_public_key = if let Some(element) = maybe_element {
                    Some(element_to_identity_public_key(element)?)
                } else {
                    None
                };

                Ok(((path, key), maybe_public_key))
            })
            .collect()
    }

    fn try_from_query_results(
        _value: QueryResultElements,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        Err(Error::Drive(DriveError::NotSupported(
            "QueryKeyPathOptionalIdentityPublicKeyTrioVec try from QueryResultElements",
        )))
    }
}

#[cfg(any(feature = "server", feature = "verify"))]
/// A request to get Keys from an Identity
#[derive(Clone)]
pub struct IdentityKeysRequest {
    /// The request identity id
    pub identity_id: [u8; 32],
    /// The type of key request
    pub request_type: KeyRequestType,
    /// The limit of the amount of keys you wish to get back
    pub limit: Option<u16>,
    /// The offset of the start of the amount of keys you wish to get back
    pub offset: Option<u16>,
}

impl IdentityKeysRequest {
    #[cfg(feature = "server")]
    /// Gets the processing cost of an identity keys request
    pub fn processing_cost(&self, platform_version: &PlatformVersion) -> Result<Credits, Error> {
        match &self.request_type {
            AllKeys => Err(Error::Fee(FeeError::OperationNotAllowed(
                "You can not get costs for requesting all keys",
            ))),
            SpecificKeys(keys) => Ok(keys.len() as u64
                * platform_version
                    .fee_version
                    .processing
                    .fetch_single_identity_key_processing_cost),
            SearchKey(_) | KeysOfKinds(_) => Err(Error::Fee(FeeError::OperationNotAllowed(
                "You can not get costs for requesting search key",
            ))),
            ContractBoundKey(_, _, key_kind)
            | ContractDocumentTypeBoundKey(_, _, _, key_kind)
            | ContractGroupBoundKey(_, _, key_kind) => {
                match key_kind {
                    CurrentKeyOfKindRequest => {
                        // not accessible
                        Ok(platform_version
                            .fee_version
                            .processing
                            .fetch_single_identity_key_processing_cost)
                    }
                    AllKeysOfKindRequest => Err(Error::Fee(FeeError::OperationNotAllowed(
                        "You can not get costs for an all keys of kind request",
                    ))),
                }
            }
            KeyRequestType::RecentWithdrawalKeys => Ok(self.limit.unwrap_or(10) as Credits
                * platform_version
                    .fee_version
                    .processing
                    .fetch_single_identity_key_processing_cost),
            KeyRequestType::LatestAuthenticationMasterKey => Ok(platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost),
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for all current keys for the identity
    pub fn new_all_current_keys_query(identity_id: [u8; 32]) -> Self {
        let mut sec_btree_map = BTreeMap::new();
        for security_level in 0..=SecurityLevel::last() as u8 {
            sec_btree_map.insert(security_level, CurrentKeyOfKindRequest);
        }
        let mut purpose_btree_map = BTreeMap::new();
        for purpose in Purpose::searchable_purposes() {
            purpose_btree_map.insert(purpose as u8, sec_btree_map.clone());
        }
        IdentityKeysRequest {
            identity_id,
            request_type: SearchKey(purpose_btree_map),
            limit: None,
            offset: None,
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for the current authentication key bound to a contract group
    pub fn new_contract_group_authentication_keys_query(
        identity_id: [u8; 32],
        contract_group_id: [u8; 32],
    ) -> Self {
        IdentityKeysRequest {
            identity_id,
            request_type: ContractGroupBoundKey(
                contract_group_id,
                Purpose::AUTHENTICATION,
                CurrentKeyOfKindRequest,
            ),
            limit: None,
            offset: None,
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for an encryption key for a specific contract
    pub fn new_contract_encryption_keys_query(
        identity_id: [u8; 32],
        contract_id: [u8; 32],
    ) -> Self {
        IdentityKeysRequest {
            identity_id,
            request_type: ContractBoundKey(
                contract_id,
                Purpose::ENCRYPTION,
                CurrentKeyOfKindRequest,
            ),
            limit: None,
            offset: None,
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for a decryption key for a specific contract
    pub fn new_contract_decryption_keys_query(
        identity_id: [u8; 32],
        contract_id: [u8; 32],
    ) -> Self {
        IdentityKeysRequest {
            identity_id,
            request_type: ContractBoundKey(
                contract_id,
                Purpose::DECRYPTION,
                CurrentKeyOfKindRequest,
            ),
            limit: None,
            offset: None,
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for an encryption key for a specific contract document type
    pub fn new_document_type_encryption_keys_query(
        identity_id: [u8; 32],
        contract_id: [u8; 32],
        document_type_name: String,
    ) -> Self {
        IdentityKeysRequest {
            identity_id,
            request_type: ContractDocumentTypeBoundKey(
                contract_id,
                document_type_name,
                Purpose::ENCRYPTION,
                CurrentKeyOfKindRequest,
            ),
            limit: None,
            offset: None,
        }
    }

    #[cfg(feature = "server")]
    /// Make a request for an decryption key for a specific contract document type
    pub fn new_document_type_decryption_keys_query(
        identity_id: [u8; 32],
        contract_id: [u8; 32],
        document_type_name: String,
    ) -> Self {
        IdentityKeysRequest {
            identity_id,
            request_type: ContractDocumentTypeBoundKey(
                contract_id,
                document_type_name,
                Purpose::DECRYPTION,
                CurrentKeyOfKindRequest,
            ),
            limit: None,
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Make a request for all current keys for the identity
    pub fn new_all_keys_query(identity_id: &[u8; 32], limit: Option<u16>) -> Self {
        IdentityKeysRequest {
            identity_id: *identity_id,
            request_type: AllKeys,
            limit,
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Make a request for specific keys for the identity
    pub fn new_specific_keys_query(identity_id: &[u8; 32], key_ids: Vec<KeyID>) -> Self {
        // Saturate rather than truncate: a list longer than u16::MAX must not wrap
        // to a small (or zero) limit that would silently drop keys.
        let limit = u16::try_from(key_ids.len()).unwrap_or(u16::MAX);
        IdentityKeysRequest {
            identity_id: *identity_id,
            request_type: SpecificKeys(key_ids),
            limit: Some(limit),
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Make a request for specific keys for the identity
    pub fn new_specific_keys_query_without_limit(
        identity_id: &[u8; 32],
        key_ids: Vec<KeyID>,
    ) -> Self {
        IdentityKeysRequest {
            identity_id: *identity_id,
            request_type: SpecificKeys(key_ids),
            limit: None,
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Make a request for a specific key for the identity without a limit
    /// Not have a limit is needed if you want to merge path queries
    pub fn new_specific_key_query_without_limit(identity_id: &[u8; 32], key_id: KeyID) -> Self {
        IdentityKeysRequest {
            identity_id: *identity_id,
            request_type: SpecificKeys(vec![key_id]),
            limit: None,
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Make a request for a specific key for the identity
    pub fn new_specific_key_query(identity_id: &[u8; 32], key_id: KeyID) -> Self {
        IdentityKeysRequest {
            identity_id: *identity_id,
            request_type: SpecificKeys(vec![key_id]),
            limit: Some(1),
            offset: None,
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Reads a search by purpose and security level off the entries of a request: a purpose, a
    /// security level and whether to return the last key of the kind or every key, each number
    /// as the request carries it.
    ///
    /// The node and the verifier both read a request here, so they refuse the same ones and
    /// use the same limit: `max_returned_elements` when the request sets none. The limit is one
    /// of each kind, so a kind asked for with every key and answered with fewer keys than the
    /// limit is answered with all of them.
    pub fn keys_of_kinds_from_request_entries(
        identity_id: [u8; 32],
        entries: impl IntoIterator<Item = (u32, u32, i32)>,
        limit: Option<u32>,
        offset: Option<u32>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let max = platform_version.drive_abci.query.max_returned_elements;
        let limit = match limit {
            None => max,
            Some(limit) => u16::try_from(limit)
                .ok()
                .filter(|limit| (1..=max).contains(limit))
                .ok_or_else(|| {
                    Error::Query(QuerySyntaxError::InvalidLimit(format!(
                        "limit {limit} out of bounds of [1, {max}]"
                    )))
                })?,
        };
        if offset.is_some_and(|offset| offset > 0) {
            return Err(Error::Query(QuerySyntaxError::InvalidParameter(
                "a search for keys does not support offsets".to_string(),
            )));
        }
        let kinds = entries
            .into_iter()
            .map(|(purpose, security_level, key_kind)| {
                let kind = IdentityKeyKind::try_from_search_entry(purpose, security_level)?;
                let key_kind = match key_kind {
                    0 => CurrentKeyOfKindRequest,
                    1 => AllKeysOfKindRequest,
                    unknown => {
                        return Err(Error::Query(QuerySyntaxError::InvalidKeyParameter(
                            format!("unknown key kind request type {unknown}"),
                        )))
                    }
                };
                Ok((kind, key_kind))
            })
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        if kinds.is_empty() {
            return Err(Error::Query(QuerySyntaxError::InvalidKeyParameter(
                "a search for keys must name a purpose and a security level".to_string(),
            )));
        }
        Ok(IdentityKeysRequest {
            identity_id,
            request_type: KeysOfKinds(kinds),
            limit: Some(limit),
            offset: None,
        })
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Create the path query for the request
    pub fn into_path_query(self) -> PathQuery {
        let IdentityKeysRequest {
            identity_id,
            request_type: key_request,
            mut limit,
            offset,
        } = self;

        match key_request {
            AllKeys => {
                let query_keys_path = identity_key_tree_path_vec(identity_id.as_slice());
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query: Self::all_keys_query(),
                        limit,
                        offset,
                    },
                }
            }
            SpecificKeys(key_ids) => {
                let query_keys_path = identity_key_tree_path_vec(identity_id.as_slice());
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query: Self::specific_keys_query(key_ids.as_slice()),
                        limit,
                        offset: None,
                    },
                }
            }
            SearchKey(map) => {
                let query_keys_path = identity_query_keys_tree_path_vec(identity_id);
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query: Self::construct_search_query(&map),
                        limit,
                        offset,
                    },
                }
            }
            KeysOfKinds(kinds) => {
                // The query starts at the identities, so that it is answered with nothing for
                // an identity that does not exist, where a path into it could not be read.
                let mut query = Query::new_single_key(identity_id.to_vec());
                query.set_subquery_path(vec![vec![
                    IdentityRootStructure::IdentityTreeKeyReferences as u8,
                ]]);
                query.set_subquery(Self::keys_of_kinds_query(&kinds, limit));
                PathQuery {
                    path: vec![vec![RootTree::Identities as u8]],
                    // The limit is one of each kind, not of the answer: GroveDB takes a kind
                    // without a key off a shared limit, which would then leave out a key while
                    // the answer holds fewer keys than the limit.
                    query: SizedQuery::new(query, None, None),
                }
            }
            // A contract id and a contract group id are both 32-byte group keys of the same
            // contract-info level, so the two requests build the same query.
            ContractBoundKey(group_key, purpose, key_request_type)
            | ContractGroupBoundKey(group_key, purpose, key_request_type) => {
                let query_keys_path = identity_contract_info_group_path_key_purpose_vec(
                    &identity_id,
                    &group_key,
                    purpose,
                );
                let query = match key_request_type {
                    CurrentKeyOfKindRequest => {
                        limit = Some(1);
                        Query::new_single_key(vec![])
                    }
                    AllKeysOfKindRequest => {
                        // Every purpose keeps its current-key alias at the empty key of the
                        // purpose subtree; listing must not repeat it.
                        Query::new_single_query_item(QueryItem::RangeAfter(vec![]..))
                    }
                };
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query,
                        limit,
                        offset,
                    },
                }
            }
            ContractDocumentTypeBoundKey(
                contract_id,
                document_type_name,
                purpose,
                key_request_type,
            ) => {
                let mut group_id = contract_id.to_vec();
                group_id.extend(document_type_name.as_bytes());
                let query_keys_path = identity_contract_info_group_path_key_purpose_vec(
                    &identity_id,
                    &group_id,
                    purpose,
                );
                let query = match key_request_type {
                    CurrentKeyOfKindRequest => {
                        limit = Some(1);
                        Query::new_single_key(vec![])
                    }
                    AllKeysOfKindRequest => {
                        // Every purpose keeps its current-key alias at the empty key of the
                        // purpose subtree; listing must not repeat it.
                        Query::new_single_query_item(QueryItem::RangeAfter(vec![]..))
                    }
                };
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query,
                        limit,
                        offset,
                    },
                }
            }
            KeyRequestType::RecentWithdrawalKeys => {
                let query_keys_path = identity_transfer_keys_path_vec(&identity_id);
                let mut query = Query::new_with_direction(false);
                query.insert_all();
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query,
                        limit,
                        offset,
                    },
                }
            }
            KeyRequestType::LatestAuthenticationMasterKey => {
                let query_keys_path = identity_query_keys_security_level_tree_path_vec(
                    &identity_id,
                    SecurityLevel::MASTER,
                );
                let mut query = Query::new_with_direction(false);
                query.insert_all();
                PathQuery {
                    path: query_keys_path,
                    query: SizedQuery {
                        query,
                        limit: Some(1),
                        offset,
                    },
                }
            }
        }
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// All keys
    fn all_keys_query() -> Query {
        let mut query = Query::new();
        query.insert_all();
        query
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Fetch a specific key knowing the id
    fn specific_keys_query(key_ids: &[KeyID]) -> Query {
        // Collapse duplicates before touching the GroveDB query. `Query::insert_key`
        // already ignores a key it holds, but it rescans every item on each insert,
        // so a duplicate-heavy list would pay quadratic work for nothing. The
        // resulting query is identical: GroveDB keeps its items sorted, so the
        // insertion order does not matter.
        let distinct_key_ids: BTreeSet<KeyID> = key_ids.iter().copied().collect();
        let mut query = Query::new();
        for key_id in distinct_key_ids {
            query.insert_key(key_id.encode_var_vec());
        }
        query
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// The entries of `kinds` in the key index of an identity. The index holds AUTHENTICATION
    /// keys by security level, and keys of any other purpose directly under the purpose.
    fn keys_of_kinds_query(
        kinds: &BTreeMap<IdentityKeyKind, KeyKindRequestType>,
        limit_of_each_kind: Option<u16>,
    ) -> Query {
        let mut purposes = Query::new();
        let mut security_levels = Query::new();
        for (kind, key_kind) in kinds {
            let mut entries = Query::new_range_full();
            match key_kind {
                CurrentKeyOfKindRequest => {
                    entries.left_to_right = false;
                    entries.limit = Some(1);
                }
                AllKeysOfKindRequest => entries.limit = limit_of_each_kind,
            }
            let (tree, key) = match kind.security_level() {
                Some(security_level) => (&mut security_levels, security_level as u8),
                None => (&mut purposes, kind.purpose() as u8),
            };
            tree.insert_key(vec![key]);
            tree.add_conditional_subquery(QueryItem::Key(vec![key]), None, Some(entries));
        }
        if !security_levels.items.is_empty() {
            let key = vec![Purpose::AUTHENTICATION as u8];
            purposes.insert_key(key.clone());
            purposes.add_conditional_subquery(QueryItem::Key(key), None, Some(security_levels));
        }
        purposes
    }

    #[cfg(any(feature = "server", feature = "verify"))]
    /// Construct the query for the request
    fn construct_search_query(
        key_requests: &BTreeMap<PurposeU8, BTreeMap<SecurityLevelU8, KeyKindRequestType>>,
    ) -> Query {
        fn construct_security_level_query(
            key_requests: &BTreeMap<SecurityLevelU8, KeyKindRequestType>,
        ) -> Query {
            let mut query = Query::new();

            for (security_level, key_request_type) in key_requests {
                let key = vec![*security_level];
                let subquery = match key_request_type {
                    CurrentKeyOfKindRequest => {
                        let mut subquery = Query::new();
                        subquery.insert_key(vec![]);
                        subquery
                    }
                    AllKeysOfKindRequest => {
                        let mut subquery = Query::new();
                        subquery.insert_range_after(vec![]..);
                        subquery
                    }
                };
                query.add_conditional_subquery(QueryItem::Key(key), None, Some(subquery));
            }
            query
        }
        let mut query = Query::new();

        for (purpose, leftover_query) in key_requests {
            let key = vec![*purpose];
            if !leftover_query.is_empty() {
                query.add_conditional_subquery(
                    QueryItem::Key(key),
                    None,
                    Some(construct_security_level_query(leftover_query)),
                );
            }
        }
        query
    }
}

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive;
    use dpp::block::block_info::BlockInfo;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::Identity;

    use super::*;

    #[test]
    fn test_fetch_all_keys_on_identity() {
        let drive = setup_drive(None);
        let platform_version = PlatformVersion::latest();

        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let public_keys = drive
            .fetch_all_identity_keys(
                identity.id().to_buffer(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch keys");

        assert_eq!(public_keys.len(), 5);
    }

    #[test]
    fn test_fetch_single_identity_key() {
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        let platform_version = PlatformVersion::first();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0]),
            limit: Some(1),
            offset: None,
        };

        let public_keys: KeyIDIdentityPublicKeyPairBTreeMap = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch keys");

        assert_eq!(public_keys.len(), 1);
    }

    #[test]
    fn test_fetch_multiple_identity_key() {
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        let platform_version = PlatformVersion::first();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0, 4]),
            limit: Some(2),
            offset: None,
        };

        let public_keys: KeyIDIdentityPublicKeyPairBTreeMap = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch keys");

        assert_eq!(public_keys.len(), 2);
    }

    #[test]
    fn test_fetch_unknown_identity_key_returns_not_found() {
        let drive = setup_drive(None);

        let transaction = drive.grove.start_transaction();

        let platform_version = PlatformVersion::first();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(12345), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0, 6]),
            limit: Some(2),
            offset: None,
        };

        let public_keys: KeyIDIdentityPublicKeyPairBTreeMap = drive
            .fetch_identity_keys(key_request.clone(), Some(&transaction), platform_version)
            .expect("expected to fetch keys");

        assert_eq!(public_keys.len(), 1); //because we are not requesting with options

        let public_keys: KeyIDOptionalIdentityPublicKeyPairBTreeMap = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch keys");

        assert_eq!(public_keys.len(), 2);
    }

    // --- IdentityKeysRequest constructor and path query tests ---

    #[test]
    fn test_new_all_keys_query_structure() {
        let identity_id: [u8; 32] = [1u8; 32];
        let request = IdentityKeysRequest::new_all_keys_query(&identity_id, None);

        assert_eq!(request.identity_id, identity_id);
        assert!(matches!(request.request_type, AllKeys));
        assert!(request.limit.is_none());
        assert!(request.offset.is_none());

        let path_query = request.into_path_query();
        assert_eq!(path_query.path.len(), 3);
        assert_eq!(path_query.path[1], identity_id.to_vec());
        assert!(path_query.query.limit.is_none());
    }

    #[test]
    fn test_new_all_keys_query_with_limit() {
        let identity_id: [u8; 32] = [2u8; 32];
        let request = IdentityKeysRequest::new_all_keys_query(&identity_id, Some(10));

        assert_eq!(request.limit, Some(10));

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(10));
    }

    #[test]
    fn test_new_specific_keys_query_structure() {
        let identity_id: [u8; 32] = [3u8; 32];
        let key_ids: Vec<u32> = vec![0, 1, 2];
        let request = IdentityKeysRequest::new_specific_keys_query(&identity_id, key_ids.clone());

        assert_eq!(request.identity_id, identity_id);
        assert!(matches!(request.request_type, SpecificKeys(_)));
        assert_eq!(request.limit, Some(3));

        let path_query = request.into_path_query();
        assert_eq!(path_query.path.len(), 3);
        assert_eq!(path_query.query.limit, Some(3));
    }

    #[test]
    fn test_new_specific_keys_query_saturates_limit_for_oversized_lists() {
        let identity_id: [u8; 32] = [8u8; 32];
        let key_ids: Vec<KeyID> = vec![0; u16::MAX as usize + 1];
        let request = IdentityKeysRequest::new_specific_keys_query(&identity_id, key_ids);

        assert_eq!(request.limit, Some(u16::MAX));
    }

    #[test]
    fn test_new_specific_keys_query_single_key() {
        let identity_id: [u8; 32] = [4u8; 32];
        let request = IdentityKeysRequest::new_specific_key_query(&identity_id, 42);

        assert_eq!(request.limit, Some(1));

        if let SpecificKeys(ref ids) = request.request_type {
            assert_eq!(ids.len(), 1);
            assert_eq!(ids[0], 42);
        } else {
            panic!("expected SpecificKeys request type");
        }

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_specific_keys_query_deduplicates_key_ids_before_building_the_query() {
        let identity_id: [u8; 32] = [7u8; 32];

        let distinct = IdentityKeysRequest::new_specific_keys_query_without_limit(
            &identity_id,
            vec![0, 1, 200, 300],
        )
        .into_path_query();
        assert_eq!(distinct.query.query.items.len(), 4);

        // Ids whose varint encodings do not sort in numeric order, repeated many times.
        let duplicated: Vec<KeyID> = [300, 0, 200, 1, 0]
            .into_iter()
            .cycle()
            .take(5_000)
            .collect();
        let deduplicated =
            IdentityKeysRequest::new_specific_keys_query_without_limit(&identity_id, duplicated)
                .into_path_query();

        assert_eq!(deduplicated.path, distinct.path);
        assert_eq!(deduplicated.query.query.items, distinct.query.query.items);
        assert_eq!(deduplicated.query.limit, distinct.query.limit);
    }

    #[test]
    fn test_fetch_duplicate_key_ids_returns_each_key_once() {
        let drive = setup_drive(None);
        let platform_version = PlatformVersion::latest();

        drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(77777), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        // The limit-setting constructor sizes the limit by the raw list length.
        let key_ids: Vec<KeyID> = [1, 0].into_iter().cycle().take(1_000).collect();
        let key_request =
            IdentityKeysRequest::new_specific_keys_query(&identity.id().to_buffer(), key_ids);

        let public_keys: KeyIDIdentityPublicKeyPairBTreeMap = drive
            .fetch_identity_keys(key_request, None, platform_version)
            .expect("expected to fetch keys");

        assert_eq!(public_keys.keys().copied().collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn test_new_specific_keys_query_without_limit() {
        let identity_id: [u8; 32] = [5u8; 32];
        let request =
            IdentityKeysRequest::new_specific_keys_query_without_limit(&identity_id, vec![0, 1]);

        assert!(request.limit.is_none());

        let path_query = request.into_path_query();
        assert!(path_query.query.limit.is_none());
    }

    #[test]
    fn test_new_specific_key_query_without_limit() {
        let identity_id: [u8; 32] = [6u8; 32];
        let request = IdentityKeysRequest::new_specific_key_query_without_limit(&identity_id, 99);

        assert!(request.limit.is_none());

        if let SpecificKeys(ref ids) = request.request_type {
            assert_eq!(ids, &[99]);
        } else {
            panic!("expected SpecificKeys request type");
        }
    }

    #[test]
    fn test_new_all_current_keys_query_structure() {
        let identity_id: [u8; 32] = [7u8; 32];
        let request = IdentityKeysRequest::new_all_current_keys_query(identity_id);

        assert_eq!(request.identity_id, identity_id);
        assert!(matches!(request.request_type, SearchKey(_)));
        assert!(request.limit.is_none());

        let path_query = request.into_path_query();
        assert_eq!(path_query.path.len(), 3);
        assert_eq!(path_query.path[1], identity_id.to_vec());
    }

    #[test]
    fn test_new_contract_encryption_keys_query_structure() {
        let identity_id: [u8; 32] = [8u8; 32];
        let contract_id: [u8; 32] = [9u8; 32];
        let request =
            IdentityKeysRequest::new_contract_encryption_keys_query(identity_id, contract_id);

        assert_eq!(request.identity_id, identity_id);
        assert!(request.limit.is_none());

        if let ContractBoundKey(ref cid, ref purpose, _) = request.request_type {
            assert_eq!(cid, &contract_id);
            assert_eq!(*purpose, Purpose::ENCRYPTION);
        } else {
            panic!("expected ContractBoundKey request type");
        }

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_new_contract_decryption_keys_query_structure() {
        let identity_id: [u8; 32] = [10u8; 32];
        let contract_id: [u8; 32] = [11u8; 32];
        let request =
            IdentityKeysRequest::new_contract_decryption_keys_query(identity_id, contract_id);

        if let ContractBoundKey(ref cid, ref purpose, _) = request.request_type {
            assert_eq!(cid, &contract_id);
            assert_eq!(*purpose, Purpose::DECRYPTION);
        } else {
            panic!("expected ContractBoundKey request type");
        }

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_new_document_type_encryption_keys_query_structure() {
        let identity_id: [u8; 32] = [12u8; 32];
        let contract_id: [u8; 32] = [13u8; 32];
        let doc_type = "note".to_string();

        let request = IdentityKeysRequest::new_document_type_encryption_keys_query(
            identity_id,
            contract_id,
            doc_type.clone(),
        );

        if let ContractDocumentTypeBoundKey(ref cid, ref dt, ref purpose, _) = request.request_type
        {
            assert_eq!(cid, &contract_id);
            assert_eq!(dt, &doc_type);
            assert_eq!(*purpose, Purpose::ENCRYPTION);
        } else {
            panic!("expected ContractDocumentTypeBoundKey request type");
        }

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_new_document_type_decryption_keys_query_structure() {
        let identity_id: [u8; 32] = [14u8; 32];
        let contract_id: [u8; 32] = [15u8; 32];
        let doc_type = "message".to_string();

        let request = IdentityKeysRequest::new_document_type_decryption_keys_query(
            identity_id,
            contract_id,
            doc_type.clone(),
        );

        if let ContractDocumentTypeBoundKey(ref cid, ref dt, ref purpose, _) = request.request_type
        {
            assert_eq!(cid, &contract_id);
            assert_eq!(dt, &doc_type);
            assert_eq!(*purpose, Purpose::DECRYPTION);
        } else {
            panic!("expected ContractDocumentTypeBoundKey request type");
        }

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_into_path_query_recent_withdrawal_keys() {
        let identity_id: [u8; 32] = [16u8; 32];
        let request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::RecentWithdrawalKeys,
            limit: Some(5),
            offset: None,
        };

        let path_query = request.into_path_query();
        assert_eq!(path_query.path.len(), 4);
        assert_eq!(path_query.query.limit, Some(5));
    }

    #[test]
    fn test_into_path_query_latest_authentication_master_key() {
        let identity_id: [u8; 32] = [17u8; 32];
        let request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::LatestAuthenticationMasterKey,
            limit: None,
            offset: None,
        };

        let path_query = request.into_path_query();
        assert_eq!(path_query.path.len(), 5);
        assert_eq!(path_query.query.limit, Some(1));
    }

    #[test]
    fn test_into_path_query_contract_bound_key_all_keys_of_kind() {
        let identity_id: [u8; 32] = [18u8; 32];
        let contract_id: [u8; 32] = [19u8; 32];

        for purpose in [
            Purpose::AUTHENTICATION,
            Purpose::ENCRYPTION,
            Purpose::DECRYPTION,
        ] {
            let request = IdentityKeysRequest {
                identity_id,
                request_type: ContractBoundKey(contract_id, purpose, AllKeysOfKindRequest),
                limit: None,
                offset: None,
            };

            let path_query = request.into_path_query();
            assert!(path_query.query.limit.is_none());
            // The current-key alias at the empty key must not be listed for any purpose.
            assert_eq!(
                path_query.query.query.items,
                vec![QueryItem::RangeAfter(vec![]..)],
                "{purpose:?}"
            );
        }
    }

    /// A contract-level bound ENCRYPTION or DECRYPTION key stored under
    /// `MultipleReferenceToLatest` keeps its current-key alias at the empty key of its purpose
    /// subtree, where the current-key query reads it, and the alias must not be repeated when
    /// the keys of that kind are listed.
    #[test]
    fn test_fetch_contract_bound_encryption_and_decryption_keys_with_multiple_reference_to_latest()
    {
        use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::config::v0::DataContractConfigSettersV0;
        use dpp::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};
        use dpp::serialization::PlatformSerializable;
        use dpp::tests::fixtures::get_dashpay_contract_fixture;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let transaction = drive.grove.start_transaction();

        let identity = Identity::random_identity(2, Some(4242), platform_version)
            .expect("expected a random identity");
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        // The DashPay contract opts document-type keys in with `2`; opt the contract itself in.
        let mut contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, platform_version.protocol_version)
                .data_contract_owned();
        contract
            .config_mut()
            .set_requires_identity_encryption_bounded_key(Some(
                StorageKeyRequirements::MultipleReferenceToLatest,
            ));
        contract
            .config_mut()
            .set_requires_identity_decryption_bounded_key(Some(
                StorageKeyRequirements::MultipleReferenceToLatest,
            ));
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to apply contract");

        let bounds = ContractBounds::SingleContract { id: contract.id() };
        let mut rng = rand::rngs::StdRng::seed_from_u64(4243);
        let keys: Vec<IdentityPublicKey> = [
            (2u32, Purpose::ENCRYPTION),
            (3, Purpose::DECRYPTION),
            (4, Purpose::ENCRYPTION),
        ]
        .into_iter()
        .map(|(id, purpose)| {
            IdentityPublicKey::random_key_with_known_attributes(
                id,
                &mut rng,
                purpose,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
                Some(bounds.clone()),
                platform_version,
            )
            .expect("expected a bound key")
            .0
        })
        .collect();
        for key in &keys {
            let register = |apply: bool| {
                drive
                    .add_new_unique_keys_to_identity(
                        identity.id().to_buffer(),
                        vec![key.clone()],
                        &BlockInfo::default(),
                        apply,
                        Some(&transaction),
                        platform_version,
                    )
                    .expect("expected to add a bound key")
            };
            let estimated = register(false);
            let actual = register(true);
            // The estimate prices the purpose subtree with room for the alias reference.
            assert!(
                estimated.processing_fee >= actual.processing_fee,
                "estimate {} must cover execution {}",
                estimated.processing_fee,
                actual.processing_fee
            );
            assert!(estimated.storage_fee >= actual.storage_fee);
        }

        let key_ids = |purpose: Purpose, kind: KeyKindRequestType| -> KeyIDVec {
            drive
                .fetch_identity_keys(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: ContractBoundKey(contract.id().to_buffer(), purpose, kind),
                        limit: Some(16),
                        offset: None,
                    },
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to fetch bound key ids")
        };
        assert_eq!(
            key_ids(Purpose::ENCRYPTION, CurrentKeyOfKindRequest),
            vec![4],
            "the newest encryption key is current"
        );
        assert_eq!(
            key_ids(Purpose::ENCRYPTION, AllKeysOfKindRequest),
            vec![2, 4],
            "listing must not repeat the current key alias"
        );
        assert_eq!(
            key_ids(Purpose::DECRYPTION, CurrentKeyOfKindRequest),
            vec![3]
        );
        assert_eq!(key_ids(Purpose::DECRYPTION, AllKeysOfKindRequest), vec![3]);

        // `getIdentitiesContractKeys` reads the same current-key slot.
        let contract_keys = drive
            .fetch_identities_contract_keys(
                &[identity.id().to_buffer()],
                &contract.id().to_buffer(),
                None,
                vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch the identity's contract keys");
        let expected_current = |key_id: u32| {
            keys.iter()
                .find(|key| key.id() == key_id)
                .expect("expected the key")
                .serialize_to_bytes()
                .expect("expected to serialize the key")
        };
        assert_eq!(
            contract_keys.get(&identity.id()),
            Some(&BTreeMap::from([
                (Purpose::ENCRYPTION, expected_current(4)),
                (Purpose::DECRYPTION, expected_current(3)),
            ]))
        );

        let issues = drive
            .grove
            .visualize_verify_grovedb(
                Some(&transaction),
                true,
                false,
                &platform_version.drive.grove_version,
            )
            .expect("expected to verify grovedb");
        assert!(issues.is_empty(), "grovedb issues: {issues:?}");
    }

    /// Two bound keys of one purpose registered in one batch both write the current-key alias
    /// of their purpose subtree. The write naming the highest key id is the one kept, whatever
    /// the order of the keys, and the batch passes consistency verification.
    #[test]
    fn test_current_key_of_two_bound_encryption_keys_added_in_one_batch_is_the_newest() {
        use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::config::v0::DataContractConfigSettersV0;
        use dpp::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};
        use dpp::tests::fixtures::get_dashpay_contract_fixture;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(4246);

        for order in [[5u32, 7], [7, 5]] {
            // The helper turns batching consistency verification on.
            let drive = setup_drive_with_initial_state_structure(None);

            let identity = Identity::random_identity(2, Some(4247), platform_version)
                .expect("expected a random identity");
            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to insert identity");

            // The DashPay contract opts `contactRequest` keys in with `2`; opt the contract
            // itself in as well.
            let mut contract = get_dashpay_contract_fixture(
                Some(identity.id()),
                1,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            contract
                .config_mut()
                .set_requires_identity_encryption_bounded_key(Some(
                    StorageKeyRequirements::MultipleReferenceToLatest,
                ));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to apply contract");

            for (bounds, first_key_id) in [
                (ContractBounds::SingleContract { id: contract.id() }, 0),
                (
                    ContractBounds::SingleContractDocumentType {
                        id: contract.id(),
                        document_type_name: "contactRequest".to_string(),
                    },
                    10,
                ),
            ] {
                let keys: Vec<IdentityPublicKey> = order
                    .iter()
                    .map(|id| {
                        IdentityPublicKey::random_key_with_known_attributes(
                            first_key_id + id,
                            &mut rng,
                            Purpose::ENCRYPTION,
                            SecurityLevel::MEDIUM,
                            KeyType::ECDSA_SECP256K1,
                            Some(bounds.clone()),
                            platform_version,
                        )
                        .expect("expected a bound key")
                        .0
                    })
                    .collect();
                drive
                    .add_new_unique_keys_to_identity(
                        identity.id().to_buffer(),
                        keys,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to add both bound keys in one batch");
            }

            let key_ids = |request_type: KeyRequestType| -> KeyIDVec {
                drive
                    .fetch_identity_keys(
                        IdentityKeysRequest {
                            identity_id: identity.id().to_buffer(),
                            request_type,
                            limit: Some(16),
                            offset: None,
                        },
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch bound key ids")
            };
            let contract_id = contract.id().to_buffer();
            assert_eq!(
                key_ids(ContractBoundKey(
                    contract_id,
                    Purpose::ENCRYPTION,
                    CurrentKeyOfKindRequest
                )),
                vec![7],
                "keys added in the order {order:?}"
            );
            assert_eq!(
                key_ids(ContractBoundKey(
                    contract_id,
                    Purpose::ENCRYPTION,
                    AllKeysOfKindRequest
                )),
                vec![5, 7]
            );
            assert_eq!(
                key_ids(ContractDocumentTypeBoundKey(
                    contract_id,
                    "contactRequest".to_string(),
                    Purpose::ENCRYPTION,
                    CurrentKeyOfKindRequest
                )),
                vec![17],
                "document type keys added in the order {order:?}"
            );

            let issues = drive
                .grove
                .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
                .expect("expected to verify grovedb");
            assert!(issues.is_empty(), "grovedb issues: {issues:?}");
        }
    }

    /// A contract-level bound ENCRYPTION or DECRYPTION key stored under `Unique` is the only
    /// element of its purpose subtree, at the empty key. It has no key id entry, so listing the
    /// keys of that kind returns nothing and the key is read as the current one.
    #[test]
    fn test_fetch_contract_bound_encryption_and_decryption_keys_with_unique() {
        use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::config::v0::DataContractConfigSettersV0;
        use dpp::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};
        use dpp::tests::fixtures::get_dashpay_contract_fixture;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let transaction = drive.grove.start_transaction();

        let identity = Identity::random_identity(2, Some(4244), platform_version)
            .expect("expected a random identity");
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let mut contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, platform_version.protocol_version)
                .data_contract_owned();
        contract
            .config_mut()
            .set_requires_identity_encryption_bounded_key(Some(StorageKeyRequirements::Unique));
        contract
            .config_mut()
            .set_requires_identity_decryption_bounded_key(Some(StorageKeyRequirements::Unique));
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to apply contract");

        let bounds = ContractBounds::SingleContract { id: contract.id() };
        let mut rng = rand::rngs::StdRng::seed_from_u64(4245);
        for (id, purpose) in [(2u32, Purpose::ENCRYPTION), (3, Purpose::DECRYPTION)] {
            let key = IdentityPublicKey::random_key_with_known_attributes(
                id,
                &mut rng,
                purpose,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
                Some(bounds.clone()),
                platform_version,
            )
            .expect("expected a bound key")
            .0;
            drive
                .add_new_unique_keys_to_identity(
                    identity.id().to_buffer(),
                    vec![key],
                    &BlockInfo::default(),
                    true,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to add a bound key");
        }

        let key_ids = |purpose: Purpose, kind: KeyKindRequestType| -> KeyIDVec {
            drive
                .fetch_identity_keys(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: ContractBoundKey(contract.id().to_buffer(), purpose, kind),
                        limit: Some(16),
                        offset: None,
                    },
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to fetch bound key ids")
        };
        for (purpose, key_id) in [(Purpose::ENCRYPTION, 2), (Purpose::DECRYPTION, 3)] {
            assert_eq!(
                key_ids(purpose, CurrentKeyOfKindRequest),
                vec![key_id],
                "the unique {purpose} key is current"
            );
            assert_eq!(
                key_ids(purpose, AllKeysOfKindRequest),
                KeyIDVec::new(),
                "a unique {purpose} key has no key id entry to list"
            );
        }

        let issues = drive
            .grove
            .visualize_verify_grovedb(
                Some(&transaction),
                true,
                false,
                &platform_version.drive.grove_version,
            )
            .expect("expected to verify grovedb");
        assert!(issues.is_empty(), "grovedb issues: {issues:?}");
    }

    #[test]
    fn test_into_path_query_contract_document_type_bound_key_all_keys() {
        let identity_id: [u8; 32] = [20u8; 32];
        let contract_id: [u8; 32] = [21u8; 32];
        let doc_type = "profile".to_string();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: ContractDocumentTypeBoundKey(
                contract_id,
                doc_type,
                Purpose::DECRYPTION,
                AllKeysOfKindRequest,
            ),
            limit: Some(50),
            offset: None,
        };

        let path_query = request.into_path_query();
        assert_eq!(path_query.query.limit, Some(50));
    }

    #[test]
    fn test_processing_cost_specific_keys() {
        let identity_id: [u8; 32] = [30u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest::new_specific_keys_query(&identity_id, vec![0, 1, 2]);
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for specific keys");

        let expected = 3u64
            * platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost;
        assert_eq!(cost, expected);
    }

    #[test]
    fn test_processing_cost_all_keys_not_allowed() {
        let identity_id: [u8; 32] = [31u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest::new_all_keys_query(&identity_id, None);
        let result = request.processing_cost(platform_version);
        assert!(result.is_err(), "AllKeys should not allow cost calculation");
    }

    #[test]
    fn test_processing_cost_search_key_not_allowed() {
        let identity_id: [u8; 32] = [32u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest::new_all_current_keys_query(identity_id);
        let result = request.processing_cost(platform_version);
        assert!(
            result.is_err(),
            "SearchKey should not allow cost calculation"
        );
    }

    #[test]
    fn test_processing_cost_contract_bound_current_key() {
        let identity_id: [u8; 32] = [33u8; 32];
        let contract_id: [u8; 32] = [34u8; 32];
        let platform_version = PlatformVersion::latest();

        let request =
            IdentityKeysRequest::new_contract_encryption_keys_query(identity_id, contract_id);
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for contract bound current key");

        assert_eq!(
            cost,
            platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost
        );
    }

    #[test]
    fn test_processing_cost_contract_bound_all_keys_not_allowed() {
        let identity_id: [u8; 32] = [35u8; 32];
        let contract_id: [u8; 32] = [36u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: ContractBoundKey(contract_id, Purpose::ENCRYPTION, AllKeysOfKindRequest),
            limit: None,
            offset: None,
        };
        let result = request.processing_cost(platform_version);
        assert!(
            result.is_err(),
            "AllKeysOfKindRequest should not allow cost calculation"
        );
    }

    #[test]
    fn test_processing_cost_contract_doc_type_bound_current_key() {
        let identity_id: [u8; 32] = [37u8; 32];
        let contract_id: [u8; 32] = [38u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest::new_document_type_encryption_keys_query(
            identity_id,
            contract_id,
            "doc".to_string(),
        );
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for doc type bound key");

        assert_eq!(
            cost,
            platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost
        );
    }

    #[test]
    fn test_processing_cost_contract_doc_type_bound_all_keys_not_allowed() {
        let identity_id: [u8; 32] = [39u8; 32];
        let contract_id: [u8; 32] = [40u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: ContractDocumentTypeBoundKey(
                contract_id,
                "doc".to_string(),
                Purpose::ENCRYPTION,
                AllKeysOfKindRequest,
            ),
            limit: None,
            offset: None,
        };
        let result = request.processing_cost(platform_version);
        assert!(
            result.is_err(),
            "AllKeysOfKindRequest on doc-type bound should not allow cost"
        );
    }

    #[test]
    fn test_processing_cost_recent_withdrawal_keys() {
        let identity_id: [u8; 32] = [41u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::RecentWithdrawalKeys,
            limit: Some(3),
            offset: None,
        };
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for recent withdrawal keys");

        assert_eq!(
            cost,
            3u64 * platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost
        );
    }

    #[test]
    fn test_processing_cost_recent_withdrawal_keys_default_limit() {
        let identity_id: [u8; 32] = [42u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::RecentWithdrawalKeys,
            limit: None,
            offset: None,
        };
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for recent withdrawal keys with default limit");

        assert_eq!(
            cost,
            10u64
                * platform_version
                    .fee_version
                    .processing
                    .fetch_single_identity_key_processing_cost
        );
    }

    #[test]
    fn test_processing_cost_latest_authentication_master_key() {
        let identity_id: [u8; 32] = [43u8; 32];
        let platform_version = PlatformVersion::latest();

        let request = IdentityKeysRequest {
            identity_id,
            request_type: KeyRequestType::LatestAuthenticationMasterKey,
            limit: None,
            offset: None,
        };
        let cost = request
            .processing_cost(platform_version)
            .expect("expected cost for latest auth master key");

        assert_eq!(
            cost,
            platform_version
                .fee_version
                .processing
                .fetch_single_identity_key_processing_cost
        );
    }

    // --- Helper function tests ---

    #[test]
    fn test_element_to_identity_public_key_with_valid_item() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let (key, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            1,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key: dpp::identity::IdentityPublicKey = key.into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");

        let element = Item(serialized, None);
        let result = element_to_identity_public_key(element);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), key);
    }

    #[test]
    fn test_element_to_identity_public_key_with_non_item_element() {
        let element = Element::empty_tree();
        let result = element_to_identity_public_key(element);
        assert!(result.is_err());
    }

    #[test]
    fn test_element_to_identity_public_key_id_with_valid_item() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(99);
        let (key, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            5,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key: dpp::identity::IdentityPublicKey = key.into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");

        let element = Item(serialized, None);
        let result = element_to_identity_public_key_id(element);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 5u32);
    }

    #[test]
    fn test_element_to_serialized_identity_public_key_valid() {
        let data = vec![1, 2, 3, 4, 5];
        let element = Item(data.clone(), None);
        let result = element_to_serialized_identity_public_key(element);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), data);
    }

    #[test]
    fn test_element_to_serialized_identity_public_key_non_item() {
        let element = Element::empty_tree();
        let result = element_to_serialized_identity_public_key(element);
        assert!(result.is_err());
    }

    #[test]
    fn test_element_to_identity_public_key_id_and_object_pair() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(123);
        let (key, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            7,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key: dpp::identity::IdentityPublicKey = key.into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");

        let element = Item(serialized, None);
        let result = element_to_identity_public_key_id_and_object_pair(element);
        assert!(result.is_ok());
        let (id, pk) = result.unwrap();
        assert_eq!(id, 7u32);
        assert_eq!(pk, key);
    }

    #[test]
    fn test_element_to_identity_public_key_id_and_some_object_pair() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(456);
        let (key, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            3,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key: dpp::identity::IdentityPublicKey = key.into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");

        let element = Item(serialized, None);
        let result = element_to_identity_public_key_id_and_some_object_pair(element);
        assert!(result.is_ok());
        let (id, maybe_pk) = result.unwrap();
        assert_eq!(id, 3u32);
        assert!(maybe_pk.is_some());
        assert_eq!(maybe_pk.unwrap(), key);
    }

    #[test]
    fn test_key_and_optional_element_to_pair_with_element() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(789);
        let (key, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            10,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key: dpp::identity::IdentityPublicKey = key.into();
        let serialized = key.serialize_to_bytes().expect("expected to serialize key");

        let element = Item(serialized, None);
        let path: Vec<Vec<u8>> = vec![vec![1]];
        let encoded_key = 10u32.encode_var_vec();
        let trio = (path, encoded_key, Some(element));

        let result = key_and_optional_element_to_identity_public_key_id_and_object_pair(trio);
        assert!(result.is_ok());
        let (id, maybe_pk) = result.unwrap();
        assert_eq!(id, 10u32);
        assert!(maybe_pk.is_some());
    }

    #[test]
    fn test_key_and_optional_element_to_pair_without_element() {
        use integer_encoding::VarInt;

        let path: Vec<Vec<u8>> = vec![vec![1]];
        let encoded_key = 42u32.encode_var_vec();
        let trio = (path, encoded_key, None);

        let result = key_and_optional_element_to_identity_public_key_id_and_object_pair(trio);
        assert!(result.is_ok());
        let (id, maybe_pk) = result.unwrap();
        assert_eq!(id, 42u32);
        assert!(maybe_pk.is_none());
    }

    // --- IdentityPublicKeyResult trait impls tests ---

    #[test]
    fn test_key_vec_try_from_path_key_optional_with_elements() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::serialization::PlatformSerializable;
        use rand::SeedableRng;

        let platform_version = PlatformVersion::latest();
        let mut rng = rand::rngs::StdRng::seed_from_u64(100);

        let (key1, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            0,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key1: dpp::identity::IdentityPublicKey = key1.into();
        let serialized1 = key1.serialize_to_bytes().expect("serialize");

        let (key2, _) = IdentityPublicKeyV0::random_ecdsa_master_authentication_key_with_rng(
            1,
            &mut rng,
            platform_version,
        )
        .expect("expected a random key");
        let key2: dpp::identity::IdentityPublicKey = key2.into();
        let serialized2 = key2.serialize_to_bytes().expect("serialize");

        let trios: Vec<PathKeyOptionalElementTrio> = vec![
            (vec![vec![1]], vec![0], Some(Item(serialized1, None))),
            (vec![vec![1]], vec![1], Some(Item(serialized2, None))),
            (vec![vec![1]], vec![2], None),
        ];

        let result = KeyVec::try_from_path_key_optional(trios, platform_version);
        assert!(result.is_ok());
        let keys = result.unwrap();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn test_key_id_vec_try_from_path_key_optional_empty() {
        let platform_version = PlatformVersion::latest();
        let trios: Vec<PathKeyOptionalElementTrio> = vec![];

        let result = KeyIDVec::try_from_path_key_optional(trios, platform_version);
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_single_key_try_from_path_key_optional_empty_returns_error() {
        let platform_version = PlatformVersion::latest();
        let trios: Vec<PathKeyOptionalElementTrio> = vec![];

        let result =
            SingleIdentityPublicKeyOutcome::try_from_path_key_optional(trios, platform_version);
        assert!(result.is_err());
    }

    #[test]
    fn test_optional_single_key_try_from_path_key_optional_empty_returns_none() {
        let platform_version = PlatformVersion::latest();
        let trios: Vec<PathKeyOptionalElementTrio> = vec![];

        let result = OptionalSingleIdentityPublicKeyOutcome::try_from_path_key_optional(
            trios,
            platform_version,
        );
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn test_key_id_optional_pair_vec_try_from_query_results_not_supported() {
        use grovedb::query_result_type::QueryResultElements;

        let platform_version = PlatformVersion::latest();
        let elements = QueryResultElements { elements: vec![] };

        let result = KeyIDOptionalIdentityPublicKeyPairVec::try_from_query_results(
            elements,
            platform_version,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_query_path_trio_vec_try_from_query_results_not_supported() {
        use grovedb::query_result_type::QueryResultElements;

        let platform_version = PlatformVersion::latest();
        let elements = QueryResultElements { elements: vec![] };

        let result = QueryKeyPathOptionalIdentityPublicKeyTrioVec::try_from_query_results(
            elements,
            platform_version,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_query_path_trio_btree_map_try_from_query_results_not_supported() {
        use grovedb::query_result_type::QueryResultElements;

        let platform_version = PlatformVersion::latest();
        let elements = QueryResultElements { elements: vec![] };

        let result = QueryKeyPathOptionalIdentityPublicKeyTrioBTreeMap::try_from_query_results(
            elements,
            platform_version,
        );
        assert!(result.is_err());
    }

    // --- Integration tests that exercise fetch through drive ---

    #[test]
    fn test_fetch_identity_keys_as_key_id_hash_set() {
        let drive = setup_drive(None);
        let platform_version = PlatformVersion::latest();
        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(77777), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0, 1]),
            limit: Some(2),
            offset: None,
        };

        let key_ids: KeyIDHashSet = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch key ids");

        assert_eq!(key_ids.len(), 2);
        assert!(key_ids.contains(&0));
        assert!(key_ids.contains(&1));
    }

    #[test]
    fn test_fetch_identity_keys_as_key_id_vec() {
        let drive = setup_drive(None);
        let platform_version = PlatformVersion::latest();
        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(88888), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0]),
            limit: Some(1),
            offset: None,
        };

        let key_ids: KeyIDVec = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch key id vec");

        assert_eq!(key_ids.len(), 1);
    }

    #[test]
    fn test_fetch_identity_keys_as_serialized_key_vec() {
        let drive = setup_drive(None);
        let platform_version = PlatformVersion::latest();
        let transaction = drive.grove.start_transaction();

        drive
            .create_initial_state_structure(Some(&transaction), platform_version)
            .expect("expected to create root tree successfully");

        let identity = Identity::random_identity(5, Some(99999), platform_version)
            .expect("expected a random identity");

        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to insert identity");

        let key_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: SpecificKeys(vec![0]),
            limit: Some(1),
            offset: None,
        };

        let serialized_keys: SerializedKeyVec = drive
            .fetch_identity_keys(key_request, Some(&transaction), platform_version)
            .expect("expected to fetch serialized keys");

        assert_eq!(serialized_keys.len(), 1);
        assert!(!serialized_keys[0].is_empty());
    }
}
