//! The keys of an identity that a request selects, and the one query that reads them with the
//! identity's balance and revision.
//!
//! An identity holds any number of keys, and a key is up to 2,001 bytes, so an answer holding
//! every key can be larger than a client accepts. A request therefore says which keys it wants:
//! keys named by id, the last key of a purpose and security level, the current key bound to a
//! contract, or one page of all keys. The prover, the read without a proof and the verifier all
//! build their query here, so the three cannot disagree on it.

use crate::drive::balances::balance_path_vec;
use crate::drive::identity::key::fetch::IdentityKeysRequest;
use crate::drive::identity::{
    identity_contract_info_group_path_key_purpose_vec, identity_key_tree_path_vec,
    identity_path_vec, identity_query_keys_purpose_tree_path_vec,
    identity_query_keys_security_level_tree_path_vec, IdentityRootStructure,
};
use crate::drive::{
    non_unique_key_hashes_sub_tree_path_vec, unique_key_hashes_tree_path_vec, Drive,
};
use crate::error::proof::ProofError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::prelude::Revision;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::version::PlatformVersion;
use grovedb::{Element, PathQuery, Query, QueryItem, SizedQuery};
use integer_encoding::VarInt;
use std::collections::{BTreeMap, BTreeSet};

/// The longest document type name a contract bound key kind may name, the longest a document
/// type may have.
pub const MAX_CONTRACT_BOUND_DOCUMENT_TYPE_NAME_LENGTH: usize = 64;

/// How a request names the identity it asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityLookup {
    /// The identity with this id.
    Id([u8; 32]),
    /// The identity holding the unique key with this hash.
    UniquePublicKeyHash([u8; 20]),
    /// The first identity, after `after` when it is set, holding a key with this hash that is
    /// not unique.
    NonUniquePublicKeyHash {
        /// The hash of the key.
        public_key_hash: [u8; 20],
        /// The identity the previous answer gave, to read the one after it.
        after: Option<[u8; 32]>,
    },
}

/// A kind of key that an identity's key index finds the last key of.
///
/// The index holds AUTHENTICATION keys by security level, and TRANSFER and VOTING keys by
/// purpose alone. ENCRYPTION and DECRYPTION keys are not in it: one bound to a contract is found
/// with a [`ContractBoundKeyKind`], any other by its id or in a page of all keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IdentityKeyKind {
    /// The AUTHENTICATION keys of one security level.
    Authentication(SecurityLevel),
    /// The TRANSFER keys.
    Transfer,
    /// The VOTING keys.
    Voting,
}

impl IdentityKeyKind {
    /// Every kind the index holds: AUTHENTICATION at each security level, TRANSFER and VOTING.
    pub fn every() -> Vec<Self> {
        SecurityLevel::full_range()
            .into_iter()
            .map(IdentityKeyKind::Authentication)
            .chain([IdentityKeyKind::Transfer, IdentityKeyKind::Voting])
            .collect()
    }

    /// The kind of a purpose and security level. AUTHENTICATION needs a security level, TRANSFER
    /// and VOTING take none, and no other purpose is in the index.
    pub fn try_from_purpose_and_security_level(
        purpose: Purpose,
        security_level: Option<SecurityLevel>,
    ) -> Result<Self, Error> {
        match (purpose, security_level) {
            (Purpose::AUTHENTICATION, Some(security_level)) => {
                Ok(IdentityKeyKind::Authentication(security_level))
            }
            (Purpose::AUTHENTICATION, None) => Err(Error::Query(
                QuerySyntaxError::InvalidKeyParameter(
                    "an authentication key kind must name a security level".to_string(),
                ),
            )),
            (Purpose::TRANSFER, None) => Ok(IdentityKeyKind::Transfer),
            (Purpose::VOTING, None) => Ok(IdentityKeyKind::Voting),
            (Purpose::TRANSFER | Purpose::VOTING, Some(_)) => Err(Error::Query(
                QuerySyntaxError::InvalidKeyParameter(format!(
                    "{purpose} keys are not indexed by security level, so their kind names none"
                )),
            )),
            (purpose, _) => Err(Error::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                "{purpose} keys are not in the key index: name the key by id, or as a key bound to a contract"
            )))),
        }
    }

    /// The kind a search names, which gives every purpose a security level. TRANSFER and VOTING
    /// keys are not indexed by one, and need not be: Platform admits TRANSFER keys at CRITICAL
    /// only, and gives VOTING keys HIGH. A search that names another level for them is refused,
    /// rather than answered with keys of a level it did not name.
    pub fn try_from_search_entry(purpose: u32, security_level: u32) -> Result<Self, Error> {
        let invalid =
            |message: String| Error::Query(QuerySyntaxError::InvalidKeyParameter(message));
        let purpose = u8::try_from(purpose)
            .ok()
            .and_then(|purpose| Purpose::try_from(purpose).ok())
            .ok_or_else(|| invalid(format!("purpose {purpose} not recognized")))?;
        let security_level = u8::try_from(security_level)
            .ok()
            .and_then(|security_level| SecurityLevel::try_from(security_level).ok())
            .ok_or_else(|| invalid(format!("security level {security_level} not recognized")))?;
        let only_level = match purpose {
            Purpose::TRANSFER => SecurityLevel::CRITICAL,
            Purpose::VOTING => SecurityLevel::HIGH,
            _ => return Self::try_from_purpose_and_security_level(purpose, Some(security_level)),
        };
        if security_level != only_level {
            return Err(invalid(format!(
                "{purpose} keys have the security level {only_level}, not {security_level}"
            )));
        }
        Self::try_from_purpose_and_security_level(purpose, None)
    }

    /// The purpose of the keys of this kind.
    pub fn purpose(&self) -> Purpose {
        match self {
            IdentityKeyKind::Authentication(_) => Purpose::AUTHENTICATION,
            IdentityKeyKind::Transfer => Purpose::TRANSFER,
            IdentityKeyKind::Voting => Purpose::VOTING,
        }
    }

    /// The security level the kind names, which only an AUTHENTICATION kind does.
    pub fn security_level(&self) -> Option<SecurityLevel> {
        match self {
            IdentityKeyKind::Authentication(security_level) => Some(*security_level),
            IdentityKeyKind::Transfer | IdentityKeyKind::Voting => None,
        }
    }

    /// Whether `key` is of this kind.
    pub(crate) fn holds(&self, key: &IdentityPublicKey) -> bool {
        key.purpose() == self.purpose()
            && self
                .security_level()
                .is_none_or(|security_level| key.security_level() == security_level)
    }

    /// Where the index keeps the keys of this kind, by key id.
    pub(crate) fn index_path(&self, identity_id: &[u8; 32]) -> Vec<Vec<u8>> {
        match self {
            IdentityKeyKind::Authentication(security_level) => {
                identity_query_keys_security_level_tree_path_vec(identity_id, *security_level)
            }
            IdentityKeyKind::Transfer | IdentityKeyKind::Voting => {
                identity_query_keys_purpose_tree_path_vec(identity_id, self.purpose())
            }
        }
    }
}

/// The keys of one purpose that an identity bound to a contract, or to one of its document
/// types. A request for this kind reads the current key: the only one where the contract
/// allows one, the newest where it allows several.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContractBoundKeyKind {
    /// The contract the keys are bound to.
    pub contract_id: [u8; 32],
    /// The document type the keys are bound to, when they are bound to one.
    pub document_type_name: Option<String>,
    /// The purpose of the keys.
    pub purpose: Purpose,
}

impl ContractBoundKeyKind {
    /// Where the identity keeps the keys of this kind. The current key is at the empty key.
    fn path(&self, identity_id: &[u8; 32]) -> Vec<Vec<u8>> {
        let mut group_id = self.contract_id.to_vec();
        if let Some(document_type_name) = &self.document_type_name {
            group_id.extend(document_type_name.as_bytes());
        }
        identity_contract_info_group_path_key_purpose_vec(identity_id, &group_id, self.purpose)
    }
}

/// Keys of an identity named one by one. Each entry is answered with at most one key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectedIdentityKeys {
    /// Keys named by id. An id the identity does not hold is left out of the answer.
    pub key_ids: BTreeSet<KeyID>,
    /// The last key of each of these kinds: the last entry of that kind in the identity's key
    /// index, a disabled key included. The index is in storage order of the key ids, which is
    /// their numeric order for ids below 128 only, so the last entry is the key added last for
    /// an identity that numbers its keys in order and holds fewer than 128.
    pub last_of_kinds: BTreeSet<IdentityKeyKind>,
    /// The current key of each of these contract bound kinds.
    pub current_contract_bound: BTreeSet<ContractBoundKeyKind>,
}

impl SelectedIdentityKeys {
    /// How many keys the selection can be answered with.
    pub fn len(&self) -> usize {
        self.key_ids.len() + self.last_of_kinds.len() + self.current_contract_bound.len()
    }

    /// Whether the selection names no key.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The keys of an identity a request asks for beside its balance and revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityKeySelection {
    /// One page of all keys: the first `max_returned_elements` keys in storage order after
    /// `start_after`, or from the first key when it is not set.
    AllKeys {
        /// The last key of the page before.
        start_after: Option<KeyID>,
    },
    /// Keys named one by one.
    Selected(SelectedIdentityKeys),
}

impl IdentityKeySelection {
    /// The first page of all keys.
    pub fn first_page() -> Self {
        IdentityKeySelection::AllKeys { start_after: None }
    }

    /// The direction every part of the query for this selection runs in: forwards for a page
    /// of all keys, backwards for keys named one by one, where an index is read from its end.
    pub(crate) fn runs_left_to_right(&self) -> bool {
        matches!(self, IdentityKeySelection::AllKeys { .. })
    }

    /// Reads keys named one by one off the entries of a request: the key ids, the kinds as a
    /// purpose and an optional security level, and the contract bound kinds as a contract id,
    /// an optional document type name and a purpose, each number as the request carries it.
    ///
    /// The node and the verifier both read a request here, so they refuse the same ones. The
    /// entries are counted as the request lists them, before a repeated one is dropped: a
    /// request cannot make its reader sort out a list longer than an answer holds, and one
    /// that names a key a hundred and one times is refused as one that names too many.
    ///
    /// The entries come as iterators of a known length, and none is read before the count is
    /// checked, so a caller that converts or copies an entry as it hands it over does no such
    /// work for a request that is refused for its length.
    pub fn selected_from_request_entries(
        key_ids: impl ExactSizeIterator<Item = KeyID>,
        last_of_kinds: impl ExactSizeIterator<Item = (i32, Option<u32>)>,
        current_contract_bound: impl ExactSizeIterator<Item = (Vec<u8>, Option<String>, i32)>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let max = platform_version.drive_abci.query.max_returned_elements as usize;
        let named = key_ids.len() + last_of_kinds.len() + current_contract_bound.len();
        if named > max {
            return Err(Error::Query(QuerySyntaxError::InvalidLimit(format!(
                "a key selection names {named} keys, more than the {max} one response holds"
            ))));
        }
        let purpose = |purpose: i32| {
            Purpose::try_from(purpose).map_err(|_| {
                Error::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                    "purpose {purpose} not recognized"
                )))
            })
        };
        let last_of_kinds = last_of_kinds
            .map(|(kind_purpose, security_level)| {
                let security_level = security_level
                    .map(|security_level| {
                        u8::try_from(security_level)
                            .ok()
                            .and_then(|security_level| SecurityLevel::try_from(security_level).ok())
                            .ok_or_else(|| {
                                Error::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                                    "security level {security_level} not recognized"
                                )))
                            })
                    })
                    .transpose()?;
                IdentityKeyKind::try_from_purpose_and_security_level(
                    purpose(kind_purpose)?,
                    security_level,
                )
            })
            .collect::<Result<_, Error>>()?;
        let current_contract_bound = current_contract_bound
            .map(|(contract_id, document_type_name, bound_purpose)| {
                Ok(ContractBoundKeyKind {
                    contract_id: contract_id.try_into().map_err(|_| {
                        Error::Query(QuerySyntaxError::InvalidKeyParameter(
                            "contract_id must be a valid identifier (32 bytes long)".to_string(),
                        ))
                    })?,
                    document_type_name,
                    purpose: purpose(bound_purpose)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
            key_ids: key_ids.collect(),
            last_of_kinds,
            current_contract_bound,
        });
        selection.validate(platform_version)?;
        Ok(selection)
    }

    /// Checks that the selection can be answered within one response: it names at most
    /// `max_returned_elements` keys, and a document type name is one a document type can have.
    pub fn validate(&self, platform_version: &PlatformVersion) -> Result<(), Error> {
        let IdentityKeySelection::Selected(selected) = self else {
            return Ok(());
        };
        let max = platform_version.drive_abci.query.max_returned_elements as usize;
        if selected.len() > max {
            return Err(Error::Query(QuerySyntaxError::InvalidLimit(format!(
                "a key selection names {} keys, more than the {max} one response holds",
                selected.len()
            ))));
        }
        for bound in &selected.current_contract_bound {
            if let Some(document_type_name) = &bound.document_type_name {
                if document_type_name.is_empty()
                    || document_type_name.len() > MAX_CONTRACT_BOUND_DOCUMENT_TYPE_NAME_LENGTH
                {
                    return Err(Error::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                        "a document type name is from 1 to {MAX_CONTRACT_BOUND_DOCUMENT_TYPE_NAME_LENGTH} bytes"
                    ))));
                }
            }
        }
        Ok(())
    }
}

/// An identity with the keys a request selected, which may not be all of its keys.
#[derive(Clone, Debug, PartialEq)]
pub struct IdentityWithKeys {
    /// The id of the identity.
    pub id: Identifier,
    /// The balance of the identity. `None` when the request did not ask for it.
    pub balance: Option<Credits>,
    /// The revision of the identity. An identity update, which adds and disables keys, raises
    /// it. Other changes to a key do not: a change of a key's limits, and the keys a
    /// masternode identity is given by the network. So two answers with one revision are not
    /// known to hold the same keys; only two answers of one block are.
    pub revision: Revision,
    /// The selected keys the identity holds.
    pub public_keys: BTreeMap<KeyID, IdentityPublicKey>,
    /// For a page of all keys that is full: the last key of the page, to ask for the next page
    /// after. `None` for a shorter page, which proves that no key follows, and for keys named
    /// one by one.
    pub next_start_after: Option<KeyID>,
}

impl IdentityWithKeys {
    /// The keys in the order the identity stores them in, which is the order a page of all
    /// keys is read in: by the encoding of the key id, which is the id's own order below 128
    /// only.
    pub fn public_keys_in_storage_order(&self) -> Vec<&IdentityPublicKey> {
        let mut keys: Vec<_> = self.public_keys.iter().collect();
        keys.sort_by_key(|(id, _)| id.encode_var_vec());
        keys.into_iter().map(|(_, key)| key).collect()
    }
}

/// One row of a query result: the path of an element, its key, and the element when it exists.
pub(crate) type IdentityWithKeysRow = (Vec<Vec<u8>>, Vec<u8>, Option<Element>);

impl Drive {
    /// The query for an identity's revision and the keys `selection` names, with the
    /// identity's balance when `with_balance` is set.
    ///
    /// A page of all keys reads the keys tree forwards under a limit of
    /// `max_returned_elements`. Keys named one by one read each index backwards under a limit
    /// of one, which is what makes an entry the last of its kind, so every part of that query
    /// runs backwards: GroveDB merges only queries of one direction.
    pub fn identity_with_keys_query(
        identity_id: &[u8; 32],
        selection: &IdentityKeySelection,
        with_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<PathQuery, Error> {
        Self::merge_identity_with_keys_parts(
            Self::identity_with_keys_parts(identity_id, selection, with_balance, platform_version)?,
            selection,
            platform_version,
        )
    }

    /// The query a lookup by key hash is answered with: the index entry that names the identity,
    /// together with [`Self::identity_with_keys_query`] for that identity.
    ///
    /// For a hash that is not unique the index part covers every entry after the cursor up to
    /// the identity, so exactly one entry proves that the identity is the first after it.
    pub fn identity_with_keys_by_public_key_hash_query(
        lookup: &IdentityLookup,
        identity_id: &[u8; 32],
        selection: &IdentityKeySelection,
        with_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<PathQuery, Error> {
        let mut parts =
            Self::identity_with_keys_parts(identity_id, selection, with_balance, platform_version)?;
        match lookup {
            IdentityLookup::Id(_) => {}
            IdentityLookup::UniquePublicKeyHash(public_key_hash) => {
                parts.push(Self::identity_id_by_unique_public_key_hash_query(
                    *public_key_hash,
                ));
            }
            IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash,
                after,
            } => {
                if after.is_some_and(|after| after >= *identity_id) {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "non-unique identity proof endpoint must follow the cursor".to_string(),
                    )));
                }
                let mut index_query =
                    Self::identity_id_by_non_unique_public_key_hash_query(*public_key_hash, *after);
                let range = match after {
                    Some(after) => {
                        QueryItem::RangeAfterToInclusive(after.to_vec()..=identity_id.to_vec())
                    }
                    None => QueryItem::RangeToInclusive(..=identity_id.to_vec()),
                };
                index_query
                    .query
                    .query
                    .set_subquery(Query::new_single_query_item(range));
                parts.push(index_query);
            }
        }
        Self::merge_identity_with_keys_parts(parts, selection, platform_version)
    }

    /// The query for the index entries that answer a lookup by key hash on their own, which is
    /// what proves that no identity answers it. It runs in the direction the proof of
    /// `selection` runs, so that a verifier reads either answer the same way. `None` for a
    /// lookup by id.
    pub fn identity_lookup_index_query(
        lookup: &IdentityLookup,
        selection: &IdentityKeySelection,
    ) -> Option<PathQuery> {
        let mut index_query = match lookup {
            IdentityLookup::Id(_) => return None,
            IdentityLookup::UniquePublicKeyHash(public_key_hash) => {
                Self::identity_id_by_unique_public_key_hash_query(*public_key_hash)
            }
            IdentityLookup::NonUniquePublicKeyHash {
                public_key_hash,
                after,
            } => Self::identity_id_by_non_unique_public_key_hash_query(*public_key_hash, *after),
        };
        index_query.query.query.left_to_right = selection.runs_left_to_right();
        Some(index_query)
    }

    fn identity_with_keys_parts(
        identity_id: &[u8; 32],
        selection: &IdentityKeySelection,
        with_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<PathQuery>, Error> {
        selection.validate(platform_version)?;
        let mut parts = vec![];
        if with_balance {
            parts.push(Self::identity_balance_query(identity_id));
        }
        parts.push(Self::identity_revision_query(identity_id));
        match selection {
            IdentityKeySelection::AllKeys { start_after } => {
                let mut query = Query::new();
                match start_after {
                    Some(start_after) => {
                        query.insert_item(QueryItem::RangeAfter(start_after.encode_var_vec()..))
                    }
                    None => query.insert_all(),
                }
                parts.push(PathQuery::new(
                    identity_key_tree_path_vec(identity_id),
                    SizedQuery::new(
                        query,
                        Some(platform_version.drive_abci.query.max_returned_elements),
                        None,
                    ),
                ));
            }
            IdentityKeySelection::Selected(selected) => {
                for kind in &selected.last_of_kinds {
                    let mut query = Query::new_with_direction(false);
                    query.insert_all();
                    parts.push(PathQuery::new(
                        kind.index_path(identity_id),
                        SizedQuery::new(query, Some(1), None),
                    ));
                }
                for bound in &selected.current_contract_bound {
                    parts.push(PathQuery::new(
                        bound.path(identity_id),
                        SizedQuery::new(Query::new_single_key(vec![]), Some(1), None),
                    ));
                }
                if !selected.key_ids.is_empty() {
                    parts.push(
                        IdentityKeysRequest::new_specific_keys_query_without_limit(
                            identity_id,
                            selected.key_ids.iter().copied().collect(),
                        )
                        .into_path_query(),
                    );
                }
            }
        }
        Ok(parts)
    }

    fn merge_identity_with_keys_parts(
        mut parts: Vec<PathQuery>,
        selection: &IdentityKeySelection,
        platform_version: &PlatformVersion,
    ) -> Result<PathQuery, Error> {
        let left_to_right = selection.runs_left_to_right();
        for part in parts.iter_mut() {
            part.query.query.left_to_right = left_to_right;
        }
        PathQuery::merge(
            parts.iter().collect(),
            &platform_version.drive.grove_version,
        )
        .map_err(Error::from)
    }

    /// Reads an identity with its selected keys from the rows the query of
    /// [`Self::identity_with_keys_query`] returned, and refuses a row that query does not ask
    /// for. `rows` are in the order the query returned them. No row at all is an identity that
    /// does not exist.
    pub(crate) fn identity_with_keys_from_rows(
        identity_id: &[u8; 32],
        selection: &IdentityKeySelection,
        with_balance: bool,
        rows: Vec<IdentityWithKeysRow>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<IdentityWithKeys>, Error> {
        let balance_path = balance_path_vec();
        let identity_path = identity_path_vec(identity_id);
        let keys_path = identity_key_tree_path_vec(identity_id);
        let selected = match selection {
            IdentityKeySelection::AllKeys { .. } => None,
            IdentityKeySelection::Selected(selected) => Some(selected),
        };
        let kind_paths: Vec<(Vec<Vec<u8>>, IdentityKeyKind)> = selected
            .map(|selected| {
                selected
                    .last_of_kinds
                    .iter()
                    .map(|kind| (kind.index_path(identity_id), *kind))
                    .collect()
            })
            .unwrap_or_default();
        let bound_paths: Vec<(Vec<Vec<u8>>, Purpose)> = selected
            .map(|selected| {
                selected
                    .current_contract_bound
                    .iter()
                    .map(|bound| (bound.path(identity_id), bound.purpose))
                    .collect()
            })
            .unwrap_or_default();

        let mut balance = None;
        let mut revision = None;
        let mut public_keys = BTreeMap::<KeyID, IdentityPublicKey>::new();
        let mut keys_tree_rows = 0usize;
        let mut last_keys_tree_key_id = None;
        let mut answered_kinds = BTreeSet::new();
        let mut answered_bounds = BTreeSet::new();
        let had_rows = !rows.is_empty();

        for (path, key, maybe_element) in rows {
            let Some(element) = maybe_element else {
                return Err(Error::Proof(ProofError::CorruptedProof(
                    "an identity with keys answer holds an absent element".to_string(),
                )));
            };
            if with_balance && path == balance_path && key == identity_id {
                let Element::SumItem(signed_balance, _) = element else {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "the balance of an identity must be a sum item".to_string(),
                    )));
                };
                balance = Some(Credits::try_from(signed_balance).map_err(|_| {
                    Error::Proof(ProofError::Overflow("balance can't be negative"))
                })?);
            } else if path == identity_path
                && key == [IdentityRootStructure::IdentityTreeRevision as u8]
            {
                let item_bytes = element.into_item_bytes().map_err(Error::from)?;
                revision = Some(Revision::from_be_bytes(item_bytes.try_into().map_err(
                    |_| Error::Proof(ProofError::IncorrectValueSize("revision should be 8 bytes")),
                )?));
            } else if path == keys_path {
                let public_key = Self::identity_public_key_from_element(element)?;
                if public_key.id().encode_var_vec() != key {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "an identity key is not stored under its id".to_string(),
                    )));
                }
                if selected.is_some_and(|selected| !selected.key_ids.contains(&public_key.id())) {
                    return Err(Error::Proof(ProofError::TooManyElements(
                        "an identity with keys answer holds a key that was not asked for",
                    )));
                }
                keys_tree_rows += 1;
                last_keys_tree_key_id = Some(public_key.id());
                public_keys.insert(public_key.id(), public_key);
            } else if let Some((_, kind)) =
                kind_paths.iter().find(|(kind_path, _)| *kind_path == path)
            {
                let public_key = Self::identity_public_key_from_element(element)?;
                if !kind.holds(&public_key) || public_key.id().encode_var_vec() != key {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "the key index of an identity names a key of another kind".to_string(),
                    )));
                }
                if !answered_kinds.insert(*kind) {
                    return Err(Error::Proof(ProofError::TooManyElements(
                        "an identity with keys answer holds two last keys of one kind",
                    )));
                }
                public_keys.insert(public_key.id(), public_key);
            } else if let Some((bound_path, purpose)) = bound_paths
                .iter()
                .find(|(bound_path, _)| *bound_path == path)
            {
                let public_key = Self::identity_public_key_from_element(element)?;
                if !key.is_empty() || public_key.purpose() != *purpose {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "the current contract bound key of an identity is not at its place"
                            .to_string(),
                    )));
                }
                if !answered_bounds.insert(bound_path.clone()) {
                    return Err(Error::Proof(ProofError::TooManyElements(
                        "an identity with keys answer holds two current keys of one kind",
                    )));
                }
                public_keys.insert(public_key.id(), public_key);
            } else {
                return Err(Error::Proof(ProofError::TooManyElements(
                    "an identity with keys answer holds an element that was not asked for",
                )));
            }
        }

        if !had_rows {
            return Ok(None);
        }
        let revision = revision.ok_or(Error::Proof(ProofError::IncompleteProof(
            "an identity with keys answer holds no revision",
        )))?;
        if with_balance && balance.is_none() {
            return Err(Error::Proof(ProofError::IncompleteProof(
                "an identity with keys answer holds no balance",
            )));
        }
        let page_size = platform_version.drive_abci.query.max_returned_elements as usize;
        let next_start_after = match selection {
            IdentityKeySelection::AllKeys { .. } if keys_tree_rows >= page_size => {
                last_keys_tree_key_id
            }
            _ => None,
        };
        Ok(Some(IdentityWithKeys {
            id: Identifier::from(*identity_id),
            balance,
            revision,
            public_keys,
            next_start_after,
        }))
    }

    fn identity_public_key_from_element(element: Element) -> Result<IdentityPublicKey, Error> {
        let item_bytes = element.into_item_bytes().map_err(Error::from)?;
        IdentityPublicKey::deserialize_from_bytes_untrusted(&item_bytes).map_err(Error::from)
    }

    /// Takes the index entries of a lookup by key hash out of `rows`, and checks that they
    /// name `identity_id` and nothing else.
    pub(crate) fn take_public_key_hash_index_rows(
        lookup: &IdentityLookup,
        identity_id: &[u8; 32],
        rows: Vec<IdentityWithKeysRow>,
    ) -> Result<Vec<IdentityWithKeysRow>, Error> {
        let mut index_entries = 0usize;
        let mut rest = Vec::with_capacity(rows.len());
        for (path, key, maybe_element) in rows {
            let names_identity = match lookup {
                IdentityLookup::Id(_) => None,
                IdentityLookup::UniquePublicKeyHash(public_key_hash) => (path
                    == unique_key_hashes_tree_path_vec()
                    && key == public_key_hash)
                    .then(|| {
                        matches!(&maybe_element, Some(Element::Item(value, _)) if value == identity_id)
                    }),
                IdentityLookup::NonUniquePublicKeyHash {
                    public_key_hash, ..
                } => (path == non_unique_key_hashes_sub_tree_path_vec(*public_key_hash)).then(
                    || {
                        key == identity_id
                            && matches!(&maybe_element, Some(Element::Item(value, _)) if value.is_empty())
                    },
                ),
            };
            match names_identity {
                Some(true) => index_entries += 1,
                Some(false) => {
                    return Err(Error::Proof(ProofError::CorruptedProof(
                        "a lookup by key hash must prove exactly the identity it answers with"
                            .to_string(),
                    )))
                }
                None => rest.push((path, key, maybe_element)),
            }
        }
        let expected = usize::from(!matches!(lookup, IdentityLookup::Id(_)));
        if index_entries != expected {
            return Err(Error::Proof(ProofError::CorruptedProof(
                "a lookup by key hash must prove exactly the identity it answers with".to_string(),
            )));
        }
        Ok(rest)
    }
}
