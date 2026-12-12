#[cfg(feature = "state-transitions")]
use crate::contract_group::ContractGroupMember;
#[cfg(feature = "state-transitions")]
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
#[cfg(feature = "state-transitions")]
use crate::data_contract::document_type::DocumentTypeRef;
#[cfg(feature = "state-transitions")]
use crate::data_contract::TokenContractPosition;
use crate::identifier::Identifier;
use crate::identity::identity_public_key::contract_bounds::ContractBounds::{
    ContractGroup, SingleContract, SingleContractDocumentType,
};
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
#[cfg(feature = "state-transitions")]
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
#[cfg(feature = "state-transitions")]
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
#[cfg(feature = "state-transitions")]
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
#[cfg(feature = "state-transitions")]
use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

pub type ContractBoundsType = u8;

/// A contract bounds is the bounds that the key has influence on.
/// For authentication keys the bounds mean that the keys can only be used to sign
/// within the specified contract, or within the members of the specified contract group.
/// For encryption decryption this tells clients to only use these keys for specific
/// contracts.
///
/// New variants go last: the bincode tag is the declaration index, and every stored identity
/// key carries one.
#[cfg_attr(feature = "json-conversion", derive(JsonConvertible))]
#[repr(u8)]
#[derive(
    Debug,
    PartialEq,
    Eq,
    Clone,
    Serialize,
    Deserialize,
    Encode,
    Decode,
    Ord,
    PartialOrd,
    Hash,
    DecodeUntrusted,
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[serde(tag = "$type", rename_all = "camelCase")]
pub enum ContractBounds {
    /// this key can only be used within a specific contract
    #[serde(rename = "singleContract")]
    SingleContract { id: Identifier } = 0,
    /// this key can only be used within a specific contract and for a specific document type
    #[serde(rename = "documentType", rename_all = "camelCase")]
    SingleContractDocumentType {
        id: Identifier,
        document_type_name: String,
    } = 1,
    /// this key can only be used within the members of a contract group: the contracts,
    /// document types and tokens the group holds when the key signs (protocol version 14)
    #[serde(rename = "contractGroup")]
    ContractGroup { id: Identifier } = 2,
}

/// What authorizing one batch member with a contract-bound AUTHENTICATION key needs.
#[cfg(feature = "state-transitions")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchedTransitionBoundsCheck {
    /// The member lies inside the bounds.
    Allowed,
    /// The member lies outside the bounds.
    Denied,
    /// The bounds name a contract group. The member lies inside them when its contract holds
    /// this membership in the group, or is a whole-contract member of the group. Only state can
    /// answer that; consensus reads the contract's memberships and bills the read.
    RequiresContractGroupMembership {
        contract_group_id: Identifier,
        contract_id: Identifier,
        member: ContractGroupMember,
    },
}

/// What authorizing a document create with a contract-bound AUTHENTICATION key needs.
#[cfg(feature = "state-transitions")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentCreateBoundsCheck {
    /// The created type and every type the create may consume lie inside the bounds.
    Allowed,
    /// The created type or a type the create may consume lies outside the bounds.
    Denied,
    /// The bounds name a contract group. The create lies inside them when `contract_id` is a
    /// whole-contract member of the group, or holds every one of `members` in it: the created
    /// type, then each type the create may consume. Only state can answer that.
    RequiresContractGroupMemberships {
        /// The group the bounds name.
        contract_group_id: Identifier,
        /// The contract whose memberships decide.
        contract_id: Identifier,
        /// The memberships needed when the contract is not a whole-contract member.
        members: Vec<ContractGroupMember>,
    },
}

/// Whether a key carrying contract bounds may be used with the documents of one document type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentTypeBoundsCheck {
    /// The document type lies inside the bounds.
    Allowed,
    /// The document type lies outside the bounds.
    Denied,
    /// The bounds name a contract group. The type lies inside them when its contract holds it,
    /// or is a whole-contract member, of the group: only state can answer that.
    RequiresContractGroupMembership {
        /// The group the bounds name.
        contract_group_id: Identifier,
    },
}

impl ContractBounds {
    /// Creates a new contract bounds for the key
    pub fn new_from_type(
        contract_bounds_type: u8,
        identifier: Vec<u8>,
        document_type: String,
    ) -> Result<Self, ProtocolError> {
        Ok(match contract_bounds_type {
            0 => SingleContract {
                id: Identifier::from_bytes(identifier.as_slice())?,
            },
            1 => SingleContractDocumentType {
                id: Identifier::from_bytes(identifier.as_slice())?,
                document_type_name: document_type,
            },
            2 => ContractGroup {
                id: Identifier::from_bytes(identifier.as_slice())?,
            },
            _ => {
                return Err(ProtocolError::InvalidKeyContractBoundsError(format!(
                    "unrecognized contract bounds type: {}",
                    contract_bounds_type
                )))
            }
        })
    }

    /// Gets the contract bounds type
    pub fn contract_bounds_type(&self) -> ContractBoundsType {
        match self {
            SingleContract { .. } => 0,
            SingleContractDocumentType { .. } => 1,
            ContractGroup { .. } => 2,
        }
    }

    pub fn contract_bounds_type_from_str(str: &str) -> Result<ContractBoundsType, ProtocolError> {
        match str {
            "singleContract" => Ok(0),
            "documentType" => Ok(1),
            "contractGroup" => Ok(2),
            _ => Err(ProtocolError::DecodingError(String::from(
                "Expected type to be one of singleContract, documentType or contractGroup",
            ))),
        }
    }
    /// Gets the contract bounds type
    pub fn contract_bounds_type_string(&self) -> &str {
        match self {
            SingleContract { .. } => "singleContract",
            SingleContractDocumentType { .. } => "documentType",
            ContractGroup { .. } => "contractGroup",
        }
    }

    /// Gets the identifier: the contract id, or the contract group id for a group bound. Use
    /// [`Self::contract_id`] or [`Self::contract_group_id`] when the kind matters.
    pub fn identifier(&self) -> &Identifier {
        match self {
            SingleContract { id } => id,
            SingleContractDocumentType { id, .. } => id,
            ContractGroup { id } => id,
        }
    }

    /// The bound contract id, when the bounds name one contract.
    pub fn contract_id(&self) -> Option<&Identifier> {
        match self {
            SingleContract { id } | SingleContractDocumentType { id, .. } => Some(id),
            ContractGroup { .. } => None,
        }
    }

    /// The bound contract group id, when the bounds name a contract group.
    pub fn contract_group_id(&self) -> Option<&Identifier> {
        match self {
            SingleContract { .. } | SingleContractDocumentType { .. } => None,
            ContractGroup { id } => Some(id),
        }
    }

    /// Gets the document type
    pub fn document_type(&self) -> Option<&String> {
        match self {
            SingleContract { .. } => None,
            SingleContractDocumentType {
                document_type_name: document_type,
                ..
            } => Some(document_type),
            ContractGroup { .. } => None,
        }
    }

    /// Whether a key carrying these bounds may be used with the documents of the type
    /// `document_type_name` of the contract `contract_id`. Clients scope their ENCRYPTION and
    /// DECRYPTION keys with this, as the bounds ask. A contract group bound is answered by the
    /// group's members, which only state holds: a client that does not read them treats the
    /// type as outside the bounds.
    pub fn check_document_type(
        &self,
        contract_id: &Identifier,
        document_type_name: &str,
    ) -> DocumentTypeBoundsCheck {
        match self {
            SingleContract { id } if id == contract_id => DocumentTypeBoundsCheck::Allowed,
            SingleContractDocumentType {
                id,
                document_type_name: bound_document_type_name,
            } if id == contract_id && bound_document_type_name == document_type_name => {
                DocumentTypeBoundsCheck::Allowed
            }
            SingleContract { .. } | SingleContractDocumentType { .. } => {
                DocumentTypeBoundsCheck::Denied
            }
            ContractGroup { id } => DocumentTypeBoundsCheck::RequiresContractGroupMembership {
                contract_group_id: *id,
            },
        }
    }

    /// What authorizing an operation on the token at `token_contract_position` of the contract
    /// `contract_id` with a key carrying these bounds needs: the rule
    /// [`Self::check_batched_transition`] applies to a token transition, for a client that
    /// picks a key before it builds one. Token operations are contract-wide, so a document-type
    /// bound never covers them; a contract group bound is answered by state.
    #[cfg(feature = "state-transitions")]
    pub fn check_token_operation(
        &self,
        contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> BatchedTransitionBoundsCheck {
        match self {
            SingleContract { id } if *id == contract_id => BatchedTransitionBoundsCheck::Allowed,
            SingleContract { .. } | SingleContractDocumentType { .. } => {
                BatchedTransitionBoundsCheck::Denied
            }
            ContractGroup { id } => BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                contract_group_id: *id,
                contract_id,
                member: ContractGroupMember::Token(token_contract_position),
            },
        }
    }

    /// What authorizing `transition` with a key carrying these bounds needs. Consensus uses this
    /// to authorize a batch signed by a contract-bound AUTHENTICATION key. Token operations are
    /// contract-wide, so a document-type bound never covers them. A contract group bound is
    /// answered by state: the member's contract must hold the returned membership, or be a
    /// whole-contract member of the group.
    #[cfg(feature = "state-transitions")]
    pub fn check_batched_transition(
        &self,
        transition: BatchedTransitionRef<'_>,
    ) -> BatchedTransitionBoundsCheck {
        use BatchedTransitionBoundsCheck::{Allowed, Denied, RequiresContractGroupMembership};
        let allowed_if = |inside: bool| if inside { Allowed } else { Denied };
        match (self, transition) {
            (SingleContract { id }, BatchedTransitionRef::Document(document)) => {
                allowed_if(document.data_contract_id() == *id)
            }
            (
                SingleContractDocumentType {
                    id,
                    document_type_name,
                },
                BatchedTransitionRef::Document(document),
            ) => allowed_if(
                document.data_contract_id() == *id
                    && document.document_type_name() == document_type_name.as_str(),
            ),
            (ContractGroup { id }, BatchedTransitionRef::Document(document)) => {
                RequiresContractGroupMembership {
                    contract_group_id: *id,
                    contract_id: document.data_contract_id(),
                    member: ContractGroupMember::DocumentType(
                        document.document_type_name().to_string(),
                    ),
                }
            }
            // A token operation is judged by the one rule clients also ask before building one.
            (_, BatchedTransitionRef::Token(token)) => self.check_token_operation(
                token.data_contract_id(),
                token.base().token_contract_position(),
            ),
        }
    }

    /// What authorizing a create of `document_type` with a key carrying these bounds needs, as
    /// consensus checks it: the create's own type ([`Self::check_document_type`]), then every
    /// type the create may consume ([`Self::check_document_consumption`]). A client asks this
    /// before it builds and signs a create. A contract group bound names the membership of the
    /// created type and of each consumed type, each once, which only state can confirm.
    #[cfg(feature = "state-transitions")]
    pub fn check_document_create(
        &self,
        document_type: DocumentTypeRef<'_>,
    ) -> DocumentCreateBoundsCheck {
        let contract_id = document_type.data_contract_id();
        let mut members = Vec::new();
        let contract_group_id = match self.check_document_type(&contract_id, document_type.name()) {
            DocumentTypeBoundsCheck::Allowed => None,
            DocumentTypeBoundsCheck::Denied => return DocumentCreateBoundsCheck::Denied,
            DocumentTypeBoundsCheck::RequiresContractGroupMembership { contract_group_id } => {
                members.push(ContractGroupMember::DocumentType(
                    document_type.name().clone(),
                ));
                Some(contract_group_id)
            }
        };
        // The bounds cover the created type, so they name its contract or a group
        for check in self.check_document_consumption_once_covered(document_type) {
            match check {
                BatchedTransitionBoundsCheck::Allowed => {}
                BatchedTransitionBoundsCheck::Denied => return DocumentCreateBoundsCheck::Denied,
                // A type that consumes its own documents needs its membership once
                BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    member, ..
                } => {
                    if !members.contains(&member) {
                        members.push(member);
                    }
                }
            }
        }
        match contract_group_id {
            None => DocumentCreateBoundsCheck::Allowed,
            Some(contract_group_id) => {
                DocumentCreateBoundsCheck::RequiresContractGroupMemberships {
                    contract_group_id,
                    contract_id,
                    members,
                }
            }
        }
    }

    /// What authorizing the documents a create of `document_type` may consume (`consume`) needs:
    /// one check per type in [`DocumentTypeRef::consumable_document_type_names`] order. A create
    /// deletes the documents it consumes with the key that signs it, so the key must be allowed
    /// to act on their types as well. Bounds of another contract deny each of them; otherwise
    /// as [`Self::check_document_consumption_once_covered`]. The created type itself is not
    /// checked here: [`Self::check_document_create`] asks both.
    #[cfg(feature = "state-transitions")]
    pub fn check_document_consumption<'a>(
        &'a self,
        document_type: DocumentTypeRef<'a>,
    ) -> impl Iterator<Item = BatchedTransitionBoundsCheck> + 'a {
        let other_contract = self
            .contract_id()
            .is_some_and(|id| *id != document_type.data_contract_id());
        self.check_document_consumption_once_covered(document_type)
            .map(move |check| {
                if other_contract {
                    BatchedTransitionBoundsCheck::Denied
                } else {
                    check
                }
            })
    }

    /// [`Self::check_document_consumption`] for bounds already known to cover a create of
    /// `document_type`, so they name its contract or a contract group: the bounds' contract id
    /// is not compared. The consumed types are types of the create's own contract: a
    /// whole-contract bound allows them, a document-type bound allows its own type only, and a
    /// contract group bound needs the contract's membership for the type. Batch
    /// `advanced_structure` v1 asks this after every transition of the batch passed
    /// [`Self::check_batched_transition`].
    #[cfg(feature = "state-transitions")]
    pub fn check_document_consumption_once_covered<'a>(
        &'a self,
        document_type: DocumentTypeRef<'a>,
    ) -> impl Iterator<Item = BatchedTransitionBoundsCheck> + 'a {
        use BatchedTransitionBoundsCheck::{Allowed, Denied, RequiresContractGroupMembership};
        let contract_id = document_type.data_contract_id();
        document_type
            .consumable_document_type_names()
            .into_iter()
            .map(move |consumed| match self {
                SingleContract { .. } => Allowed,
                SingleContractDocumentType {
                    document_type_name, ..
                } => {
                    if document_type_name == consumed {
                        Allowed
                    } else {
                        Denied
                    }
                }
                ContractGroup { id } => RequiresContractGroupMembership {
                    contract_group_id: *id,
                    contract_id,
                    member: ContractGroupMember::DocumentType(consumed.to_string()),
                },
            })
    }
}

#[cfg(test)]
mod core_tests {
    use super::*;

    // -- new_from_type: valid types --
    #[test]
    fn test_new_from_type_single_contract() {
        let id_bytes = vec![0xAAu8; 32];
        let bounds =
            ContractBounds::new_from_type(0, id_bytes.clone(), "ignored".to_string()).unwrap();
        assert!(matches!(bounds, ContractBounds::SingleContract { .. }));
        assert_eq!(bounds.contract_bounds_type(), 0);
        assert_eq!(bounds.contract_bounds_type_string(), "singleContract");
        assert_eq!(bounds.identifier().as_bytes(), id_bytes.as_slice());
        // document_type is None for SingleContract regardless of what we passed in.
        assert!(bounds.document_type().is_none());
    }

    #[test]
    fn test_new_from_type_single_contract_document_type() {
        let id_bytes = vec![0xBBu8; 32];
        let bounds = ContractBounds::new_from_type(1, id_bytes.clone(), "myDoc".to_string())
            .expect("expected to construct SingleContractDocumentType");
        assert!(matches!(
            bounds,
            ContractBounds::SingleContractDocumentType { .. }
        ));
        assert_eq!(bounds.contract_bounds_type(), 1);
        assert_eq!(bounds.contract_bounds_type_string(), "documentType");
        assert_eq!(bounds.identifier().as_bytes(), id_bytes.as_slice());
        assert_eq!(bounds.document_type().map(String::as_str), Some("myDoc"));
    }

    #[test]
    fn should_build_contract_group_bounds_from_type_two() {
        let id_bytes = vec![0xEEu8; 32];
        let bounds = ContractBounds::new_from_type(2, id_bytes.clone(), "ignored".to_string())
            .expect("expected to construct ContractGroup");
        assert!(matches!(bounds, ContractBounds::ContractGroup { .. }));
        assert_eq!(bounds.contract_bounds_type(), 2);
        assert_eq!(bounds.contract_bounds_type_string(), "contractGroup");
        assert_eq!(bounds.identifier().as_bytes(), id_bytes.as_slice());
        assert_eq!(
            bounds.contract_group_id().map(|id| id.as_slice()),
            Some(id_bytes.as_slice())
        );
        assert!(bounds.contract_id().is_none());
        assert!(bounds.document_type().is_none());
        assert_eq!(
            ContractBounds::contract_bounds_type_from_str("contractGroup").unwrap(),
            2
        );
    }

    #[test]
    fn should_expose_the_contract_id_only_for_contract_bounds() {
        let id = Identifier::from([0x12u8; 32]);
        let single = ContractBounds::SingleContract { id };
        let typed = ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: "note".to_string(),
        };
        assert_eq!(single.contract_id(), Some(&id));
        assert_eq!(typed.contract_id(), Some(&id));
        assert!(single.contract_group_id().is_none());
        assert!(typed.contract_group_id().is_none());
    }

    // -- new_from_type: invalid type --
    #[test]
    fn test_new_from_type_unrecognized_type_returns_error() {
        let id_bytes = vec![0xCCu8; 32];
        let err = ContractBounds::new_from_type(99, id_bytes, "".to_string()).unwrap_err();
        match err {
            ProtocolError::InvalidKeyContractBoundsError(msg) => {
                assert!(msg.contains("99"), "expected error message to mention 99");
            }
            other => panic!("expected InvalidKeyContractBoundsError, got {:?}", other),
        }
    }

    // -- new_from_type: identifier wrong length --
    #[test]
    fn test_new_from_type_invalid_identifier_length_returns_error() {
        // Identifier::from_bytes requires exactly 32 bytes.
        let short = vec![0x01u8; 10];
        assert!(ContractBounds::new_from_type(0, short, "".to_string()).is_err());
    }

    // -- contract_bounds_type_from_str --
    #[test]
    fn test_contract_bounds_type_from_str_single_contract() {
        assert_eq!(
            ContractBounds::contract_bounds_type_from_str("singleContract").unwrap(),
            0
        );
    }

    #[test]
    fn test_contract_bounds_type_from_str_document_type() {
        assert_eq!(
            ContractBounds::contract_bounds_type_from_str("documentType").unwrap(),
            1
        );
    }

    #[test]
    fn test_contract_bounds_type_from_str_unknown_returns_error() {
        let err = ContractBounds::contract_bounds_type_from_str("garbage").unwrap_err();
        match err {
            ProtocolError::DecodingError(_) => {}
            other => panic!("expected ProtocolError::DecodingError, got {:?}", other),
        }
    }

    // -- equality / clone / hash (derives) --
    #[test]
    fn test_contract_bounds_equality_and_clone() {
        let id = Identifier::from([0x11u8; 32]);
        let a = ContractBounds::SingleContract { id };
        let b = a.clone();
        assert_eq!(a, b);

        let different = ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: "foo".to_string(),
        };
        assert_ne!(a, different);
    }

    #[test]
    fn test_contract_bounds_type_string_roundtrip_with_from_str() {
        // The string form produced by the variant should round-trip through from_str
        // back to its numeric discriminant.
        let id_bytes = vec![0xD0u8; 32];
        let sc = ContractBounds::new_from_type(0, id_bytes.clone(), "".to_string()).unwrap();
        let sctd = ContractBounds::new_from_type(1, id_bytes, "docType".to_string()).unwrap();

        assert_eq!(
            ContractBounds::contract_bounds_type_from_str(sc.contract_bounds_type_string())
                .unwrap(),
            sc.contract_bounds_type()
        );
        assert_eq!(
            ContractBounds::contract_bounds_type_from_str(sctd.contract_bounds_type_string())
                .unwrap(),
            sctd.contract_bounds_type()
        );
    }
}

#[cfg(test)]
mod document_type_tests {
    use super::{ContractBounds, DocumentTypeBoundsCheck};
    use crate::identifier::Identifier;

    #[test]
    fn should_allow_only_the_bound_contract_or_document_type() {
        let contract_id = Identifier::from([1; 32]);
        let other_id = Identifier::from([2; 32]);
        let contract = ContractBounds::SingleContract { id: contract_id };
        let document_type = ContractBounds::SingleContractDocumentType {
            id: contract_id,
            document_type_name: "note".to_string(),
        };
        for (case, bounds, checked_contract, checked_type, expected) in [
            (
                "a contract bound, a type of it",
                &contract,
                contract_id,
                "note",
                DocumentTypeBoundsCheck::Allowed,
            ),
            (
                "a contract bound, another type of it",
                &contract,
                contract_id,
                "other",
                DocumentTypeBoundsCheck::Allowed,
            ),
            (
                "a contract bound, another contract",
                &contract,
                other_id,
                "note",
                DocumentTypeBoundsCheck::Denied,
            ),
            (
                "a type bound, that type",
                &document_type,
                contract_id,
                "note",
                DocumentTypeBoundsCheck::Allowed,
            ),
            (
                "a type bound, another type",
                &document_type,
                contract_id,
                "other",
                DocumentTypeBoundsCheck::Denied,
            ),
            (
                "a type bound, that type's name in another contract",
                &document_type,
                other_id,
                "note",
                DocumentTypeBoundsCheck::Denied,
            ),
        ] {
            assert_eq!(
                bounds.check_document_type(&checked_contract, checked_type),
                expected,
                "{case}"
            );
        }
    }

    #[test]
    fn should_leave_a_contract_group_bound_to_its_members() {
        let contract_group_id = Identifier::from([3; 32]);
        let bounds = ContractBounds::ContractGroup {
            id: contract_group_id,
        };
        assert_eq!(
            bounds.check_document_type(&Identifier::from([1; 32]), "note"),
            DocumentTypeBoundsCheck::RequiresContractGroupMembership { contract_group_id }
        );
    }
}

#[cfg(all(test, feature = "json-conversion"))]
mod tests {
    use super::*;
    use crate::serialization::JsonConvertible;

    #[test]
    fn contract_bounds_single_contract_json_round_trip() {
        let id = Identifier::from([0xABu8; 32]);
        let bounds = ContractBounds::SingleContract { id };

        let json = bounds.to_json().expect("to_json should succeed");
        assert!(
            json["id"].is_string(),
            "Identifier should be a base58 string, got: {:?}",
            json["id"]
        );

        let expected_base58 = id.to_string(platform_value::string_encoding::Encoding::Base58);
        assert_eq!(json["id"].as_str().unwrap(), expected_base58);

        let restored = ContractBounds::from_json(json).expect("from_json should succeed");
        assert_eq!(bounds, restored);
    }

    #[test]
    fn contract_bounds_document_type_json_round_trip() {
        let id = Identifier::from([0xCDu8; 32]);
        let bounds = ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: "myDocument".to_string(),
        };

        let json = bounds.to_json().expect("to_json should succeed");
        assert!(json["id"].is_string());
        assert_eq!(json["documentTypeName"].as_str().unwrap(), "myDocument");

        let restored = ContractBounds::from_json(json).expect("from_json should succeed");
        assert_eq!(bounds, restored);
    }

    #[test]
    fn should_round_trip_contract_group_bounds_through_json() {
        let id = Identifier::from([0xEFu8; 32]);
        let bounds = ContractBounds::ContractGroup { id };

        let json = bounds.to_json().expect("to_json should succeed");
        assert_eq!(json["$type"].as_str().unwrap(), "contractGroup");
        assert_eq!(
            json["id"].as_str().unwrap(),
            id.to_string(platform_value::string_encoding::Encoding::Base58)
        );
        assert!(json.get("documentTypeName").is_none());

        let restored = ContractBounds::from_json(json).expect("from_json should succeed");
        assert_eq!(bounds, restored);

        let obj = bounds.to_object().expect("to_object should succeed");
        assert_eq!(
            ContractBounds::from_object(obj).expect("from_object"),
            bounds
        );
    }

    #[test]
    fn contract_bounds_value_round_trip() {
        let id = Identifier::from([0x55u8; 32]);
        let bounds = ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: "note".to_string(),
        };

        let obj = bounds.to_object().expect("to_object should succeed");
        let restored = ContractBounds::from_object(obj).expect("from_object should succeed");
        assert_eq!(bounds, restored);
    }
}

#[cfg(all(test, feature = "state-transitions"))]
pub(crate) mod batched_transition_tests {
    use super::{BatchedTransitionBoundsCheck, ContractBounds};
    use crate::contract_group::ContractGroupMember;
    use crate::identifier::Identifier;
    use crate::state_transition::batch_transition::batched_transition::{
        document_create_transition::DocumentCreateTransitionV0,
        document_delete_transition::DocumentDeleteTransitionV0,
        document_erase_transition::DocumentEraseTransitionV0,
        document_index_only_delete_transition::DocumentIndexOnlyDeleteTransitionV0,
        document_purchase_transition::DocumentPurchaseTransitionV0,
        document_replace_transition::DocumentReplaceTransitionV0,
        document_transfer_transition::DocumentTransferTransitionV0,
        document_update_price_transition::DocumentUpdatePriceTransitionV0,
        token_transfer_transition::TokenTransferTransitionV0, BatchedTransitionRef,
        DocumentTransition, TokenTransition,
    };
    use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionTypeGetter;
    use std::collections::BTreeSet;

    // Default transitions target contract [0; 32] and the empty document type name.
    pub(crate) fn documents() -> Vec<DocumentTransition> {
        vec![
            DocumentTransition::Create(DocumentCreateTransitionV0::default().into()),
            DocumentTransition::Replace(DocumentReplaceTransitionV0::default().into()),
            DocumentTransition::Delete(DocumentDeleteTransitionV0::default().into()),
            DocumentTransition::IndexOnlyDelete(
                DocumentIndexOnlyDeleteTransitionV0::default().into(),
            ),
            DocumentTransition::Transfer(DocumentTransferTransitionV0::default().into()),
            DocumentTransition::UpdatePrice(DocumentUpdatePriceTransitionV0::default().into()),
            DocumentTransition::Purchase(DocumentPurchaseTransitionV0::default().into()),
            DocumentTransition::Erase(DocumentEraseTransitionV0::default().into()),
        ]
    }

    /// One transition per token action; `should_list_every_token_action` keeps it complete.
    pub(crate) fn tokens() -> Vec<TokenTransition> {
        vec![
            TokenTransition::Burn(Default::default()),
            TokenTransition::Mint(Default::default()),
            TokenTransition::Transfer(TokenTransferTransitionV0::default().into()),
            TokenTransition::Freeze(Default::default()),
            TokenTransition::Unfreeze(Default::default()),
            TokenTransition::DestroyFrozenFunds(Default::default()),
            TokenTransition::Claim(Default::default()),
            TokenTransition::EmergencyAction(Default::default()),
            TokenTransition::ConfigUpdate(Default::default()),
            TokenTransition::DirectPurchase(Default::default()),
            TokenTransition::SetPriceForDirectPurchase(Default::default()),
            TokenTransition::Shield(Default::default()),
            TokenTransition::Unshield(Default::default()),
            TokenTransition::ShieldedTransfer(Default::default()),
            TokenTransition::MintToPool(Default::default()),
            TokenTransition::BurnFromPool(Default::default()),
            TokenTransition::ClaimToPool(Default::default()),
            TokenTransition::DirectPurchaseToPool(Default::default()),
        ]
    }

    #[test]
    fn single_contract_bounds_cover_every_operation_on_that_contract_only() {
        let bounds = ContractBounds::SingleContract {
            id: Identifier::from([0; 32]),
        };
        let foreign = ContractBounds::SingleContract {
            id: Identifier::from([1; 32]),
        };
        for document in documents() {
            let member = BatchedTransitionRef::Document(&document);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Allowed,
                "{document:?}"
            );
            assert_eq!(
                foreign.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Denied,
                "{document:?}"
            );
        }
        for token in tokens() {
            let member = BatchedTransitionRef::Token(&token);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Allowed,
                "{token:?}"
            );
            assert_eq!(
                foreign.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Denied,
                "{token:?}"
            );
        }
    }

    #[test]
    fn document_type_bounds_cover_that_type_only_and_never_tokens() {
        let bounds = ContractBounds::SingleContractDocumentType {
            id: Identifier::from([0; 32]),
            document_type_name: String::new(),
        };
        let other_type = ContractBounds::SingleContractDocumentType {
            id: Identifier::from([0; 32]),
            document_type_name: "other".to_string(),
        };
        for document in documents() {
            let member = BatchedTransitionRef::Document(&document);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Allowed,
                "{document:?}"
            );
            assert_eq!(
                other_type.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Denied,
                "{document:?}"
            );
        }
        for token in tokens() {
            let member = BatchedTransitionRef::Token(&token);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::Denied,
                "token operations are contract-wide: {token:?}"
            );
        }
    }

    #[test]
    fn should_defer_contract_group_bounds_to_state_with_the_member_to_look_up() {
        let group_id = Identifier::from([7; 32]);
        let bounds = ContractBounds::ContractGroup { id: group_id };
        for document in documents() {
            let member = BatchedTransitionRef::Document(&document);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    contract_group_id: group_id,
                    contract_id: Identifier::from([0; 32]),
                    member: ContractGroupMember::DocumentType(String::new()),
                },
                "{document:?}"
            );
        }
        for token in tokens() {
            let member = BatchedTransitionRef::Token(&token);
            assert_eq!(
                bounds.check_batched_transition(member),
                BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    contract_group_id: group_id,
                    contract_id: Identifier::from([0; 32]),
                    member: ContractGroupMember::Token(0),
                },
                "{token:?}"
            );
        }
    }

    #[test]
    fn should_list_every_token_action() {
        let actions: BTreeSet<String> = tokens()
            .iter()
            .map(|token| token.action_type().to_string())
            .collect();
        assert_eq!(actions.len(), 18, "{actions:?}");
    }
}

#[cfg(all(test, feature = "state-transitions", feature = "dpns-contract"))]
mod document_create_tests {
    use super::{BatchedTransitionBoundsCheck, ContractBounds, DocumentCreateBoundsCheck};
    use crate::contract_group::ContractGroupMember;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::DataContract;
    use crate::identifier::Identifier;
    use crate::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use crate::tests::fixtures::get_document_type_consuming_two_types_schema;
    use crate::version::PlatformVersion;
    use platform_value::string_encoding::Encoding;
    use serde_json::json;
    use BatchedTransitionBoundsCheck::{Allowed, Denied, RequiresContractGroupMembership};

    /// DPNS, whose `domain` create consumes a `preorder` and whose `preorder` consumes nothing.
    fn dpns() -> DataContract {
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("expected the bundled DPNS contract")
    }

    fn document_type_bound(id: Identifier, name: &str) -> ContractBounds {
        ContractBounds::SingleContractDocumentType {
            id,
            document_type_name: name.to_string(),
        }
    }

    /// A commit-reveal contract: a `pair` create consumes a `preorder` and a `ticket`, and a
    /// `ticket` create consumes a `ticket`.
    fn commit_reveal() -> DataContract {
        let byte_array = |position: u32| {
            json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "position": position
            })
        };
        let mut ticket_secret = byte_array(1);
        ticket_secret["refersTo"] = json!({
            "type": "deletableDocument",
            "documentType": "ticket",
            "findBy": { "commitment": { "function": "sys.hash.sha256d", "params": ["secret"] } },
            "where": { "$ownerId": "$ownerId" },
            "consume": true
        });
        let contract = json!({
            "$formatVersion": "1",
            "id": Identifier::from([3; 32]).to_string(Encoding::Base58),
            "ownerId": Identifier::from([4; 32]).to_string(Encoding::Base58),
            "version": 1,
            "documentSchemas": {
                "preorder": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": true,
                    "properties": { "saltedDomainHash": byte_array(0) },
                    "indices": [{
                        "name": "saltedHash",
                        "properties": [{ "saltedDomainHash": "asc" }],
                        "unique": true
                    }],
                    "required": ["saltedDomainHash"],
                    "additionalProperties": false
                },
                "ticket": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": true,
                    "properties": { "commitment": byte_array(0), "secret": ticket_secret },
                    "indices": [{
                        "name": "byCommitment",
                        "properties": [{ "commitment": "asc" }],
                        "unique": true
                    }],
                    "required": ["commitment"],
                    "transient": ["secret"],
                    "additionalProperties": false
                },
                "pair": get_document_type_consuming_two_types_schema()
            }
        });
        DataContract::from_value(
            platform_value::to_value(contract).expect("expected the contract to convert"),
            true,
            PlatformVersion::latest(),
        )
        .expect("expected the commit-reveal contract to parse")
    }

    #[test]
    fn should_check_each_consumed_type_against_the_bounds() {
        let dpns = dpns();
        let domain = dpns.document_type_for_name("domain").expect("domain");
        let group_id = Identifier::from([7; 32]);
        let foreign = Identifier::from([1; 32]);
        for (bounds, expected) in [
            (ContractBounds::SingleContract { id: dpns.id() }, Allowed),
            (document_type_bound(dpns.id(), "preorder"), Allowed),
            (document_type_bound(dpns.id(), "domain"), Denied),
            // Bounds of another contract cover no consumed type
            (ContractBounds::SingleContract { id: foreign }, Denied),
            (document_type_bound(foreign, "preorder"), Denied),
            (
                ContractBounds::ContractGroup { id: group_id },
                RequiresContractGroupMembership {
                    contract_group_id: group_id,
                    contract_id: dpns.id(),
                    member: ContractGroupMember::DocumentType("preorder".to_string()),
                },
            ),
        ] {
            assert_eq!(
                bounds
                    .check_document_consumption(domain)
                    .collect::<Vec<_>>(),
                vec![expected],
                "{bounds:?}"
            );
        }
        // Bounds known to cover the create: the contract id is not compared
        assert_eq!(
            ContractBounds::SingleContract { id: foreign }
                .check_document_consumption_once_covered(domain)
                .collect::<Vec<_>>(),
            vec![Allowed]
        );
        let preorder = dpns.document_type_for_name("preorder").expect("preorder");
        assert_eq!(
            document_type_bound(dpns.id(), "domain")
                .check_document_consumption(preorder)
                .count(),
            0,
            "a type that consumes nothing needs no more than its own check"
        );
    }

    #[test]
    fn should_require_a_create_key_to_cover_its_type_and_every_type_it_consumes() {
        let dpns = dpns();
        let domain = dpns.document_type_for_name("domain").expect("domain");
        let preorder = dpns.document_type_for_name("preorder").expect("preorder");
        let group_id = Identifier::from([7; 32]);
        let document_type_member = |name: &str| ContractGroupMember::DocumentType(name.to_string());
        let group_needs = |members| DocumentCreateBoundsCheck::RequiresContractGroupMemberships {
            contract_group_id: group_id,
            contract_id: dpns.id(),
            members,
        };
        for (bounds, document_type, expected) in [
            (
                ContractBounds::SingleContract { id: dpns.id() },
                domain,
                DocumentCreateBoundsCheck::Allowed,
            ),
            (
                ContractBounds::SingleContract {
                    id: Identifier::from([1; 32]),
                },
                domain,
                DocumentCreateBoundsCheck::Denied,
            ),
            // The create's own type is covered, the preorder it consumes is not
            (
                document_type_bound(dpns.id(), "domain"),
                domain,
                DocumentCreateBoundsCheck::Denied,
            ),
            // The consumed type alone does not cover the create
            (
                document_type_bound(dpns.id(), "preorder"),
                domain,
                DocumentCreateBoundsCheck::Denied,
            ),
            (
                document_type_bound(dpns.id(), "preorder"),
                preorder,
                DocumentCreateBoundsCheck::Allowed,
            ),
            // The created type, then the preorder it consumes
            (
                ContractBounds::ContractGroup { id: group_id },
                domain,
                group_needs(vec![
                    document_type_member("domain"),
                    document_type_member("preorder"),
                ]),
            ),
            (
                ContractBounds::ContractGroup { id: group_id },
                preorder,
                group_needs(vec![document_type_member("preorder")]),
            ),
        ] {
            assert_eq!(
                bounds.check_document_create(document_type),
                expected,
                "{bounds:?}"
            );
        }
    }

    #[test]
    fn should_check_every_type_a_create_consumes_and_name_each_membership_once() {
        let contract = commit_reveal();
        let pair = contract.document_type_for_name("pair").expect("pair");
        let ticket = contract.document_type_for_name("ticket").expect("ticket");
        let group_id = Identifier::from([7; 32]);
        let member = |name: &str| ContractGroupMember::DocumentType(name.to_string());
        let requires = |name: &str| RequiresContractGroupMembership {
            contract_group_id: group_id,
            contract_id: contract.id(),
            member: member(name),
        };
        let group_needs = |members| DocumentCreateBoundsCheck::RequiresContractGroupMemberships {
            contract_group_id: group_id,
            contract_id: contract.id(),
            members,
        };
        let group = ContractBounds::ContractGroup { id: group_id };

        // Consumed types in name order: the first covered does not decide for the second
        for (bounds, expected) in [
            (
                ContractBounds::SingleContract { id: contract.id() },
                vec![Allowed, Allowed],
            ),
            (
                document_type_bound(contract.id(), "preorder"),
                vec![Allowed, Denied],
            ),
            (
                document_type_bound(contract.id(), "ticket"),
                vec![Denied, Allowed],
            ),
            (
                group.clone(),
                vec![requires("preorder"), requires("ticket")],
            ),
        ] {
            assert_eq!(
                bounds.check_document_consumption(pair).collect::<Vec<_>>(),
                expected,
                "{bounds:?}"
            );
        }
        assert_eq!(
            document_type_bound(contract.id(), "pair").check_document_create(pair),
            DocumentCreateBoundsCheck::Denied
        );
        assert_eq!(
            group.check_document_create(pair),
            group_needs(vec![member("pair"), member("preorder"), member("ticket")])
        );

        // A type that consumes its own documents
        assert_eq!(
            document_type_bound(contract.id(), "ticket").check_document_create(ticket),
            DocumentCreateBoundsCheck::Allowed
        );
        assert_eq!(
            group.check_document_create(ticket),
            group_needs(vec![member("ticket")]),
            "the created type is named once"
        );
    }
}
