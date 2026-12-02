//! `refersTo`, `ownerRefersTo` and `creatorRefersTo`: what a value, a document's owner or its
//! creator names, and the conditions what it names must meet.

use super::keywords::keywords;
use super::nested::Nested;
use super::shapes::{names, shapes};
use super::support::{
    Always, Bytes32, Constant, Integer, NameOrConstant, OneOrMany, OrderedMap, Scalar, Single,
};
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
        /// The typed array of identifiers, on the document `findBy` names by its `$id`, that
        /// the value must be one of.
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

names! {
    /// What a reference refers to.
    pub enum ReferenceTarget {
        /// An identity.
        "identity" => Identity,
        /// A contract.
        "contract" => Contract,
        /// A token.
        "token" => Token,
        /// A document of a type whose documents are never deleted.
        "permanentDocument" => PermanentDocument,
        /// A key of an identity.
        "identityPublicKey" => IdentityPublicKey,
        /// A document of a type whose documents can leave state without a record: deleted by
        /// their owner, consumed, removed by a moderator who keeps no record, or expired.
        "deletableDocument" => DeletableDocument,
        /// A document of a type whose documents leave state only when its contract's
        /// moderators remove them, each removal leaving a record.
        "moderatedDocument" => ModeratedDocument,
    }
}

shapes! {
    /// The id of a contract, as a reference writes it.
    "a contract id as a string or as its bytes"
    pub enum ContractId {
        /// The id in base58, or `$self.<property>`.
        str => Text(String),
        /// The id's 32 bytes.
        seq => Bytes(Bytes32),
    }
}

shapes! {
    /// Where the value of a `findBy` property comes from.
    "a property or a function"
    pub enum LookupSource {
        /// A property of the referring document, `.` for the referring value itself,
        /// `$ownerId`, or `$actorId`, the identity that signs the transition, where the
        /// protocol version reads it.
        str => Property(String),
        /// A function of them.
        map => Function(LookupFunction),
    }
}

keywords! {
    /// A function a lookup key is computed with.
    pub struct LookupFunction {
        always {
            /// The function.
            "function" => function: LookupFunctionName,
            /// What it reads: properties of the referring document, `.`, `$ownerId`,
            /// `$actorId` where the protocol version reads it, or literals.
            "params" => params: Vec<NameOrConstant<String>>,
        }
    }
}

names! {
    /// The functions a lookup key is computed with.
    pub enum LookupFunctionName {
        /// SHA-256 applied twice.
        "sys.hash.sha256d" => Sha256d,
    }
}

shapes! {
    /// A condition on a property of the document referred to.
    "a property or a comparison"
    pub enum WhereCondition {
        /// It equals a property of the referring document, `$ownerId`, or `$actorId` where
        /// the protocol version reads it.
        str => Property(String),
        /// A comparison, written as an object of one key.
        map => Comparison(WhereComparison),
    }
}

/// A comparison of a `where`. The order of the variants is their encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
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
        /// The document found must be the first valid one among those holding the same
        /// value: a create is refused while another comes before it.
        "chooseFirst" => choose_first: ChooseFirst,
    }
}

keywords! {
    /// `chooseFirst`: the document found must be the first valid one of its group.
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

shapes! {
    /// One step of a `chooseFirst` ordering.
    "a property or a property with its direction"
    pub enum ChooseFirstOrder {
        /// A property, ascending.
        str => Property(String),
        /// A property with its direction.
        map => Directed(Single<Direction>),
    }
}

names! {
    /// The direction of a step of a `chooseFirst` ordering.
    pub enum Direction {
        /// Ascending.
        "asc" => Asc,
        /// Descending.
        "desc" => Desc,
    }
}

keywords! {
    /// `contractRequirements`: what the contract referred to must be.
    pub struct ContractRequirements {
        /// The moderation it must declare.
        "moderation" => moderation: RequiredModeration,
        /// How long ago it must have been registered.
        "minimumAgeSeconds" => minimum_age_seconds: u32,
        /// How long ago it must last have been updated.
        "minimumSecondsSinceUpdate" => minimum_seconds_since_update: u32,
        /// Whose it must be.
        "owner" => owner: RequiredOwner,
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
        "purpose" => purpose: KeyPurpose,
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
            "type" => value_type: RequiredValueType,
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

shapes! {
    /// `require`: which of a requirement's properties a document type must declare.
    "a property or a combination"
    pub enum RequiredProperties {
        /// The one named.
        str => One(String),
        /// A combination of them.
        map => Combination(RequiredCombination),
    }
}

/// A combination of a requirement's properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(rename_all = "camelCase")]
pub enum RequiredCombination {
    /// Any of them.
    AnyOf(Vec<RequiredTerm>),
    /// All of them.
    AllOf(Vec<RequiredTerm>),
}

shapes! {
    /// A term of a combination: a property, or a combination inside it.
    "a property or a combination"
    pub enum RequiredTerm {
        /// A property of the requirement.
        str => Property(String),
        /// A combination.
        map => Combination(Nested<RequiredCombination>),
    }
}

names! {
    /// `contractRequirements.moderation`, as
    /// [`ContractReferenceModeration`](crate::data_contract::document_type::ContractReferenceModeration)
    /// names it.
    pub enum RequiredModeration {
        /// The contract declares an elected moderation team.
        "elected" => Elected,
        /// It declares one whose election delay has passed, or which declares none.
        "electionOpen" => ElectionOpen,
    }
}

names! {
    /// `contractRequirements.owner`, as
    /// [`ContractReferenceOwner`](crate::data_contract::document_type::ContractReferenceOwner)
    /// names it.
    pub enum RequiredOwner {
        /// The referring document's owner, `$ownerId`: on a type without permissions, the
        /// writer.
        "self" => Writer,
        /// Anyone but the referring document's owner.
        "other" => Other,
    }
}

names! {
    /// `keyRequirements.purpose`: the purposes of a key a reference may require.
    pub enum KeyPurpose {
        /// `authentication`.
        "authentication" => Authentication,
        /// `encryption`.
        "encryption" => Encryption,
        /// `decryption`.
        "decryption" => Decryption,
        /// `transfer`.
        "transfer" => Transfer,
        /// `voting`.
        "voting" => Voting,
        /// `owner`.
        "owner" => Owner,
    }
}

names! {
    /// The `type` a requirement asks of a property. A byte array is an `array` asked beside
    /// `"byteArray": true`.
    pub enum RequiredValueType {
        /// `string`.
        "string" => String,
        /// `identifier`.
        "identifier" => Identifier,
        /// `integer`.
        "integer" => Integer,
        /// `boolean`.
        "boolean" => Boolean,
        /// `array`.
        "array" => Array,
    }
}

names! {
    /// A string of the document type a condition compares, as
    /// [`SlotConditionValue`](crate::data_contract::document_type::SlotConditionValue) names
    /// it.
    pub enum ConditionSubject {
        /// How the type's documents leave state: `permanentDocument`, `moderatedDocument` or
        /// `deletableDocument`.
        "$kind" => Kind,
        /// The name of the property tried for the requirement.
        "$property" => PropertyName,
    }
}

shapes! {
    /// A string a condition compares: one of the document type's, or a literal.
    "`$kind`, `$property` or a literal written as an object"
    pub enum ConditionValue {
        /// A string of the document type.
        str => Subject(ConditionSubject),
        /// `{ "const": text }`.
        map => Constant(Constant<String>),
    }
}

names! {
    /// A list of the document type a condition looks into, as
    /// [`SlotConditionList`](crate::data_contract::document_type::SlotConditionList) names it.
    pub enum ConditionList {
        /// What a moderator's removal keeps public.
        "$moderatorAbilities.deleteKeepsFields" => DeletionKeptFields,
        /// What only moderators write.
        "$moderatorAbilities.changeFields" => ModeratorChangeableFields,
        /// The abilities the type's contract gives its elected moderation team on the type.
        "$electedAbilities" => ElectedAbilities,
    }
}

names! {
    /// A setting of the document type a `present` or an `absent` tests, as
    /// [`SlotConditionSetting`](crate::data_contract::document_type::SlotConditionSetting)
    /// names it.
    pub enum ConditionSetting {
        /// The type gives moderators a window after a document's last change to delete it in.
        "$moderatorAbilities.deleteWithin" => DeleteWithin,
        /// The type says who of a seated team may delete a document past that window.
        "$moderatorAbilities.deleteSettled" => DeleteSettled,
        /// That rule counts a member the team's leader added only for documents created after
        /// its addition.
        "$moderatorAbilities.deleteSettled.approversPredateDocument" =>
            SettledApproversPredateDocument,
    }
}

/// A condition on a document type, or on a property of it, that a reference reads from the
/// referring document. The order of the variants is their encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(rename_all = "camelCase")]
pub enum TypeCondition {
    /// `{ "equal": [a, b] }`.
    Equal(ConditionValue, ConditionValue),
    /// `{ "notEqual": [a, b] }`.
    NotEqual(ConditionValue, ConditionValue),
    /// `{ "in": [a, [texts]] }`.
    In(ConditionSubject, Vec<String>),
    /// `{ "notIn": [a, [texts]] }`.
    NotIn(ConditionSubject, Vec<String>),
    /// `{ "contains": [list, a] }`.
    Contains(ConditionList, ConditionValue),
    /// `{ "present": setting }`.
    Present(ConditionSetting),
    /// `{ "absent": setting }`.
    Absent(ConditionSetting),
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
