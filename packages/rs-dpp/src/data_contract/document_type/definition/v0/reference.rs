//! `refersTo`, `ownerRefersTo` and `creatorRefersTo`: what a value, a document's owner or its
//! creator names, and the conditions what it names must meet.

use super::keywords::keywords;
use super::nested::Nested;
use super::support::{Always, Integer, NameOrConstant, OneOrMany, OrderedMap, Scalar, Single};
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

keywords! {
    /// The keywords of a reference.
    pub struct Reference {
        /// What is referred to: an identity, a contract, a token, a key or a kind of document.
        /// A reference that reads its target from the referring document may list the kinds
        /// it admits.
        "type" => target: OneOrMany<ReferenceTarget>,
        /// The contract of the document referred to: its id, or `$self.<property>` to read it
        /// from the referring document.
        "contractId" => contract_id: ContractId,
        /// The type of the document referred to, or `$self.<property>`.
        "documentType" => document_type: String,
        /// How the document referred to is found, when not by its id: properties of an index
        /// of its type, each with where its value comes from.
        "findBy" => find_by: OrderedMap<LookupSource>,
        /// Conditions the document referred to must meet.
        "where" => conditions: OrderedMap<WhereCondition>,
        /// The typed array of the referring document whose elements are the documents
        /// referred to.
        "inList" => in_list: String,
        /// The write deletes the document it refers to.
        "consume" => consume: Always,
        /// Further conditions on the document a lookup finds.
        "constraints" => constraints: LookupConstraints,
        /// What the contract referred to must be.
        "contractRequirements" => contract_requirements: ContractRequirements,
        /// The property holding the id of the key referred to.
        "keyIdProperty" => key_id_property: String,
        /// The identity whose key is referred to: a property, `$ownerId` or `$creatorId`.
        "identityProperty" => identity_property: String,
        /// What the key referred to must be.
        "keyRequirements" => key_requirements: KeyRequirements,
        /// What the document type read from the referring document must declare.
        "documentTypeRequirements" => document_type_requirements: DocumentTypeRequirements,
        /// References of which one must hold.
        "anyOf" => any_of: Vec<Nested<Reference>>,
        /// References that must all hold.
        "allOf" => all_of: Vec<Nested<Reference>>,
    }
}

/// What a reference refers to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub enum ReferenceTarget {
    /// An identity.
    Identity,
    /// A contract.
    Contract,
    /// A token.
    Token,
    /// A document of a type whose documents are never deleted.
    PermanentDocument,
    /// A key of an identity.
    IdentityPublicKey,
    /// A document of a type whose documents can be deleted.
    DeletableDocument,
    /// A document of a type its contract's moderators can delete.
    ModeratedDocument,
}

/// The id of a contract, as a reference writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum ContractId {
    /// The id in base58, or `$self.<property>`.
    Text(String),
    /// The id's 32 bytes.
    Bytes(Vec<u8>),
}

/// Where the value of a `findBy` property comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum LookupSource {
    /// A property of the referring document, `.` for the referring value itself, or
    /// `$ownerId`.
    Property(String),
    /// A function of them.
    Function(LookupFunction),
}

keywords! {
    /// A function a lookup key is computed with.
    pub struct LookupFunction {
        always {
            /// The function.
            "function" => function: LookupFunctionName,
            /// What it reads: properties of the referring document, `.`, `$ownerId`, or
            /// literals.
            "params" => params: Vec<NameOrConstant<String>>,
        }
    }
}

/// The functions a lookup key is computed with.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
pub enum LookupFunctionName {
    /// SHA-256 applied twice.
    #[serde(rename = "sys.hash.sha256d")]
    Sha256d,
}

/// A condition on a property of the document referred to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum WhereCondition {
    /// It equals a property of the referring document, or `$ownerId`.
    Property(String),
    /// A comparison, written as an object of one key.
    Comparison(WhereComparison),
}

/// A comparison of a `where`. The order of the variants is their encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub enum WhereComparison {
    /// `{ "const": literal }`: it equals the literal.
    Const(Scalar),
    /// `{ "notEqual": property }` or `{ "notEqual": { "const": literal } }`.
    NotEqual(NameOrConstant<Scalar>),
    /// `{ "in": [literals] }`.
    In(Vec<Scalar>),
    /// `{ "greaterThan": bound }`.
    GreaterThan(NameOrConstant<Integer>),
    /// `{ "greaterThanOrEqual": bound }`.
    GreaterThanOrEqual(NameOrConstant<Integer>),
    /// `{ "lessThan": bound }`.
    LessThan(NameOrConstant<Integer>),
    /// `{ "lessThanOrEqual": bound }`.
    LessThanOrEqual(NameOrConstant<Integer>),
    /// `{ "contains": property }`: its list holds the value of the property.
    Contains(String),
    /// `{ "containsAll": property }`: its list holds every element of the property.
    ContainsAll(String),
}

keywords! {
    /// `constraints`: further conditions on the document a lookup finds.
    pub struct LookupConstraints {
        /// How many blocks old the document must be.
        "minimumAgeBlocks" => minimum_age_blocks: u32,
        /// Which document is taken when several match.
        "chooseFirst" => choose_first: ChooseFirst,
    }
}

keywords! {
    /// `chooseFirst`: which of several matching documents is taken.
    pub struct ChooseFirst {
        always {
            /// The property of the documents referred to they are grouped by.
            "among" => among: String,
            /// A property of them with the function its value must equal.
            "validWhen" => valid_when: Single<LookupFunction>,
            /// The order in which the first is chosen.
            "by" => by: Vec<ChooseFirstOrder>,
        }
    }
}

/// One step of a `chooseFirst` ordering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum ChooseFirstOrder {
    /// A property, ascending.
    Property(String),
    /// A property with its direction: `asc` or `desc`.
    Directed(Single<String>),
}

keywords! {
    /// `contractRequirements`: what the contract referred to must be.
    pub struct ContractRequirements {
        /// The state of its moderation: `elected` or `electionOpen`.
        "moderation" => moderation: String,
        /// How long ago it must have been registered.
        "minimumAgeSeconds" => minimum_age_seconds: u32,
        /// How long ago it must last have been updated.
        "minimumSecondsSinceUpdate" => minimum_seconds_since_update: u32,
        /// Whose it must be: `self`, the writer's, or `other`.
        "owner" => owner: String,
        /// It must be read-only.
        "readonly" => readonly: Always,
        /// It must keep its history.
        "keepsHistory" => keeps_history: Always,
        /// Whether its owner must be protected.
        "ownerProtected" => owner_protected: bool,
    }
}

keywords! {
    /// `keyRequirements`: what the key referred to must be.
    pub struct KeyRequirements {
        /// What the key is for.
        "purpose" => purpose: String,
        /// The document type the key is bound to.
        "boundTo" => bound_to: String,
    }
}

keywords! {
    /// `documentTypeRequirements`: what a document type read from the referring document must
    /// declare.
    pub struct DocumentTypeRequirements {
        always {
            /// The properties it may be asked for, each under a name of the requirement's own.
            "properties" => properties: OrderedMap<RequiredProperty>,
        }
        /// Which of them it must declare: one, or a combination.
        "require" => require: RequiredProperties,
        /// A condition the document type must meet.
        "when" => when: TypeCondition,
    }
}

keywords! {
    /// A property a document type may be asked to declare.
    pub struct RequiredProperty {
        always {
            /// The property's name, or `$self.<property>` to read it from the referring
            /// document.
            "name" => name: String,
            /// The kind of value it must hold.
            "type" => value_type: String,
        }
        /// It must hold bytes.
        "byteArray" => byte_array: Always,
        /// The most bytes it may take.
        "maxBytes" => max_bytes: u32,
        /// The requirements whose properties it must differ from.
        "distinctFrom" => distinct_from: OneOrMany<String>,
        /// A condition the property must meet.
        "when" => when: TypeCondition,
    }
}

/// `require`: which of a requirement's properties a document type must declare.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum RequiredProperties {
    /// The one named.
    One(String),
    /// A combination of them.
    Combination(RequiredCombination),
}

/// A combination of a requirement's properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub enum RequiredCombination {
    /// Any of them.
    AnyOf(Vec<RequiredTerm>),
    /// All of them.
    AllOf(Vec<RequiredTerm>),
}

/// A term of a combination: a property, or a combination inside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum RequiredTerm {
    /// A property of the requirement.
    Property(String),
    /// A combination.
    Combination(Nested<RequiredCombination>),
}

/// A condition on a document type, or on a property of it, that a reference reads from the
/// referring document. The order of the variants is their encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub enum TypeCondition {
    /// `{ "equal": [a, b] }`.
    Equal(NameOrConstant<String>, NameOrConstant<String>),
    /// `{ "notEqual": [a, b] }`.
    NotEqual(NameOrConstant<String>, NameOrConstant<String>),
    /// `{ "in": [a, [texts]] }`.
    In(String, Vec<String>),
    /// `{ "notIn": [a, [texts]] }`.
    NotIn(String, Vec<String>),
    /// `{ "contains": [list, a] }`.
    Contains(String, NameOrConstant<String>),
    /// `{ "present": setting }`.
    Present(String),
    /// `{ "absent": setting }`.
    Absent(String),
    /// `{ "not": condition }`.
    Not(Box<Nested<TypeCondition>>),
    /// `{ "anyOf": [conditions] }`.
    AnyOf(Vec<Nested<TypeCondition>>),
    /// `{ "allOf": [conditions] }`.
    AllOf(Vec<Nested<TypeCondition>>),
    /// `{ "ifThen": [condition, consequence] }`.
    IfThen(Box<Nested<TypeCondition>>, Box<Nested<TypeCondition>>),
    /// `{ "ifThenElse": [condition, consequence, alternative] }`.
    IfThenElse(
        Box<Nested<TypeCondition>>,
        Box<Nested<TypeCondition>>,
        Box<Nested<TypeCondition>>,
    ),
}
