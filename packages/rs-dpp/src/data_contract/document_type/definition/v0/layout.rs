//! The order the grammar is encoded in, pinned.
//!
//! The bytes of a definition name a keyword, a name, a code or a variant by its position: the
//! bit a keyword has in the mask of its group, the place a name has among those of its type.
//! [`PINNED`] lists every one of them at its position, and the tests here hold the declarations
//! to the list. A keyword and a variant are listed with the types of the values they hold. One
//! that moves, goes, or holds another type is then a changed line of the list, whatever the
//! change to the declarations looks like.
//!
//! Until a protocol version that carries definitions has shipped (released as stable, or
//! activated on testnet or mainnet, whichever comes first), a line changes with the grammar. From
//! then on a line is only ever added, after the last line of its declaration: a keyword, a name,
//! a code or a variant put anywhere else moves the ones behind it, and a line changed or removed
//! leaves bytes already written saying something else.
//!
//! Two things the tests here do not do. The list names the type a value has and does not see
//! how that type is written when it is not a declaration of the grammar: a map of names, a
//! number, an id (`support`, whose tests hold their bytes). And a test compares the declarations
//! with the list of the same revision, so it does not stop a change that moves a keyword and
//! edits the list to match: what it does is make that change a changed or renumbered line, where
//! an added keyword is one added line. Once the grammar no longer changes in place, the list is
//! given the marker of an append-only structure, and the CI check of that marker ("Detect
//! immutable structure changes", which compares with the base branch) refuses a pull request
//! that changes or removes a line of it. The marker is not spelled out here: the check takes any
//! line that holds it for the start of a marked structure.

use super::abilities::{
    ActionFee, ActionFeePricing, ActionFees, CanBeDeleted, DeletionMode, GasFeesPaidBy, Immutable,
    ImmutableWhen, ModeratorAbilities, PrivateDocument, SettledDeletion, TokenCost, TokenCosts,
    TokenEffect,
};
use super::index::{
    ContestResolution, Contested, Countable, CountableMode, FieldMatch, Index, IntegerRange,
    Ranked, RankedAt, SkipIfAbsent, SortOrder, TimeRange,
};
use super::nested::Nested;
use super::permissions::{PermissionAction, PermissionRule};
use super::property::{
    EncryptedFor, EncryptionScheme, Format, GeneratedFrom, Literal, Property, SystemFunction,
    ValueType, ValueTypes,
};
use super::reference::{
    ChooseFirst, ChooseFirstOrder, ConditionList, ConditionSetting, ConditionSubject,
    ConditionValue, ContractId, ContractRequirements, Direction, DocumentTypeRequirements,
    KeyPurpose, KeyRequirements, LookupConstraints, LookupFunction, LookupFunctionName,
    LookupSource, Reference, ReferenceTarget, RequiredCombination, RequiredModeration,
    RequiredOwner, RequiredProperties, RequiredProperty, RequiredTerm, RequiredValueType,
    TypeCondition, WhereComparison, WhereCondition,
};
use super::rule::{
    AggregateBinding, CountOf, ElementsOf, Expression, Operation, ReferencedRead, Rule, RulePath,
    SumOf,
};
use super::support::{
    Constant, Finite, Integer, IntegerOrText, NameOrConstant, Negative, Number, OneOrMany,
    OrderedMap, Scalar, SortedMap, Whole,
};
use super::{
    BoundedKeys, CreationRestriction, DocumentTypeDefinitionV0, SecurityLevelRequirement,
    TradeMode, Transferable,
};
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use std::collections::BTreeSet;
use strum::VariantNames;

/// What a declaration of the grammar encodes, one line for each position. The macros that
/// declare the grammar implement it.
pub(super) trait EncodingOrder {
    /// The lines, in the order of the positions.
    fn encoding_order() -> Vec<String>;
}

/// The name of a type as it is written, without the spaces a compiler may print it with.
fn written(type_name: &str) -> String {
    type_name.split_whitespace().collect()
}

/// The lines of a group of keywords: those always present in the order they are written, then
/// each optional one at its bit of the mask.
pub(super) fn keywords_in_order(always: &[(&str, &str)], optional: &[(&str, &str)]) -> Vec<String> {
    let line = |kind: &str, (position, (keyword, value)): (usize, &(&str, &str))| {
        format!("{kind} {position} {keyword:?}: {}", written(value))
    };
    always
        .iter()
        .enumerate()
        .map(|entry| line("always", entry))
        .chain(optional.iter().enumerate().map(|entry| line("bit", entry)))
        .collect()
}

/// The lines of a type whose value is encoded as the position of one of its `entries`.
pub(super) fn in_order(entries: &[String]) -> Vec<String> {
    entries
        .iter()
        .enumerate()
        .map(|(position, entry)| format!("at {position} {entry}"))
        .collect()
}

/// The entry of a variant read from one shape of JSON, with the type of what it holds.
pub(super) fn shape_entry(shape: &str, variant: &str, held: &str) -> String {
    format!("{shape} {variant}({})", written(held))
}

/// Adds the lines of the declarations the grammar's macros make.
macro_rules! declared {
    ($lines:ident: $( $declared:ty ),+ $(,)?) => {
        $(
            for line in <$declared as EncodingOrder>::encoding_order() {
                $lines.push(format!("{} {line}", written(stringify!($declared))));
            }
        )+
    };
}

/// Adds the lines of the enums whose encoding is derived: a variant at its position, with the
/// types of what it holds. The variants are written out here, and held to the enum two ways:
/// their names are the ones the enum has, in its order, and a variant that holds values is taken
/// as the function of them it is, so a type written here that it does not hold does not compile.
/// A generic enum is listed as it is with names.
macro_rules! derived {
    ($lines:ident: $(
        $name:ident = $derived:ty {
            $( $variant:ident $( ( $( $held:ty ),+ $(,)? ) )? ),+ $(,)?
        }
    )+) => {
        $(
            assert_eq!(
                [$( stringify!($variant) ),+],
                <$derived as VariantNames>::VARIANTS,
                "the variants of {} listed here are not the ones it has, in its order",
                stringify!($name)
            );
            let entries = [$( derived!(@entry $derived, $variant $( ( $( $held ),+ ) )?) ),+];
            for line in in_order(&entries) {
                $lines.push(format!("{} {line}", stringify!($name)));
            }
        )+
    };
    (@entry $derived:ty, $variant:ident) => {{
        let _: $derived = <$derived>::$variant;
        stringify!($variant).to_string()
    }};
    (@entry $derived:ty, $variant:ident ( $( $held:ty ),+ )) => {{
        let _: fn($( $held ),+) -> $derived = <$derived>::$variant;
        format!(
            "{}({})",
            stringify!($variant),
            [$( written(stringify!($held)) ),+].join(", ")
        )
    }};
}

/// Every position of the grammar as it is declared, one line each.
fn declared_order() -> Vec<String> {
    let mut lines = Vec::new();
    derived!(lines:
        DocumentTypeDefinition = DocumentTypeDefinition {
            V0(DocumentTypeDefinitionV0),
        }
        SchemaDefinitions = SchemaDefinitions {
            V0(SortedMap<Property>),
        }
    );
    declared!(lines:
        DocumentTypeDefinitionV0,
        Transferable,
        TradeMode,
        CreationRestriction,
        SecurityLevelRequirement,
        BoundedKeys,
        Property,
        ValueTypes,
        ValueType,
        Format,
        GeneratedFrom,
        SystemFunction,
        EncryptedFor,
        EncryptionScheme,
    );
    derived!(lines:
        Literal = Literal {
            Null,
            Boolean(bool),
            Unsigned(u64),
            Signed(Negative),
            Float(Finite),
            Text(String),
            List(Vec<Nested<Literal>>),
            Map(OrderedMap<Nested<Literal>>),
        }
    );
    declared!(lines:
        Index,
        SortOrder,
        Contested,
        ContestResolution,
        FieldMatch,
        Countable,
        CountableMode,
        Ranked,
        RankedAt,
        TimeRange,
        IntegerRange,
        SkipIfAbsent,
        Reference,
        ReferenceTarget,
        ContractId,
        LookupSource,
        LookupFunction,
        LookupFunctionName,
        WhereCondition,
        LookupConstraints,
        ChooseFirst,
        ChooseFirstOrder,
        Direction,
        ContractRequirements,
        RequiredModeration,
        RequiredOwner,
        KeyRequirements,
        KeyPurpose,
        DocumentTypeRequirements,
        RequiredProperty,
        RequiredValueType,
        RequiredProperties,
        RequiredTerm,
        ConditionSubject,
        ConditionValue,
        ConditionList,
        ConditionSetting,
    );
    derived!(lines:
        WhereComparison = WhereComparison {
            Const(Scalar),
            NotEqual(NameOrConstant<Scalar>),
            In(Vec<Scalar>),
            GreaterThan(NameOrConstant<Integer>),
            GreaterThanOrEqual(NameOrConstant<Integer>),
            LessThan(NameOrConstant<Integer>),
            LessThanOrEqual(NameOrConstant<Integer>),
            Contains(String),
            ContainsAll(String),
        }
        RequiredCombination = RequiredCombination {
            AnyOf(Vec<RequiredTerm>),
            AllOf(Vec<RequiredTerm>),
        }
        TypeCondition = TypeCondition {
            Equal(ConditionValue, ConditionValue),
            NotEqual(ConditionValue, ConditionValue),
            In(ConditionSubject, Vec<String>),
            NotIn(ConditionSubject, Vec<String>),
            Contains(ConditionList, ConditionValue),
            Present(ConditionSetting),
            Absent(ConditionSetting),
            Not(Box<Nested<TypeCondition>>),
            AnyOf(Vec<Nested<TypeCondition>>),
            AllOf(Vec<Nested<TypeCondition>>),
            IfThen(Box<Nested<TypeCondition>>, Box<Nested<TypeCondition>>),
            IfThenElse(
                Box<Nested<TypeCondition>>,
                Box<Nested<TypeCondition>>,
                Box<Nested<TypeCondition>>,
            ),
        }
        Rule = Rule {
            Equal(Expression, Expression),
            NotEqual(Expression, Expression),
            LessThan(Expression, Expression),
            LessThanOrEqual(Expression, Expression),
            GreaterThan(Expression, Expression),
            GreaterThanOrEqual(Expression, Expression),
            In(Expression, Vec<IntegerOrText>),
            NotIn(Expression, Vec<IntegerOrText>),
            StartsWith(Expression, Expression),
            EndsWith(Expression, Expression),
            Contains(RulePath, Expression),
            Present(RulePath),
            Absent(RulePath),
            AnyOf(Vec<Nested<Rule>>),
            AllOf(Vec<Nested<Rule>>),
            Not(Box<Nested<Rule>>),
            IfThen(Box<Nested<Rule>>, Box<Nested<Rule>>),
            IfThenElse(Box<Nested<Rule>>, Box<Nested<Rule>>, Box<Nested<Rule>>),
        }
        Operation = Operation {
            Referenced(String, String),
            IfAbsent(RulePath, IntegerOrText),
            Add(Vec<Nested<Expression>>),
            Multiply(Vec<Nested<Expression>>),
            Subtract(Box<Nested<Expression>>, Box<Nested<Expression>>),
            Divide(Box<Nested<Expression>>, Box<Nested<Expression>>),
            Modulo(Box<Nested<Expression>>, Box<Nested<Expression>>),
            Power(Box<Nested<Expression>>, Box<Nested<Expression>>),
            Min(Vec<Nested<Expression>>),
            Max(Vec<Nested<Expression>>),
            Abs(Box<Nested<Expression>>),
            Length(RulePath),
            ByteLength(RulePath),
            Count(RulePath),
            CountPresent(Vec<RulePath>),
            ByteAt(RulePath, Integer),
            CountOf(CountOf),
            SumOf(SumOf),
            Const(String),
        }
        CountOf = CountOf {
            Every((String,)),
            Filtered(String, OrderedMap<AggregateBinding>),
        }
        SumOf = SumOf {
            Every(String, String),
            Filtered(String, String, OrderedMap<AggregateBinding>),
        }
        AggregateBinding = AggregateBinding {
            Integer(Integer),
            Property(String),
            Elements(ElementsOf),
            Constant(Constant<String>),
        }
    );
    declared!(lines:
        Expression,
        RulePath,
        ReferencedRead,
        ElementsOf,
        CanBeDeleted,
        DeletionMode,
        ModeratorAbilities,
        SettledDeletion,
        ActionFees,
        ActionFeePricing,
        ActionFee,
        TokenCosts,
        TokenCost,
        TokenEffect,
        GasFeesPaidBy,
        Immutable,
        ImmutableWhen,
        PrivateDocument,
        Scalar,
        IntegerOrText,
    );
    derived!(lines:
        OneOrMany = OneOrMany<String> {
            One(String),
            Many(Vec<String>),
        }
        NameOrConstant = NameOrConstant<String> {
            Name(String),
            Constant(Constant<String>),
        }
        Integer = Integer {
            Unsigned(u64),
            Signed(Negative),
            Whole(Whole),
        }
        Number = Number {
            Unsigned(u64),
            Signed(Negative),
            Float(Finite),
        }
    );
    declared!(lines:
        PermissionRule,
        PermissionAction,
    );
    lines
}

/// The files that declare the grammar.
const SOURCES: [&str; 9] = [
    include_str!("../mod.rs"),
    include_str!("mod.rs"),
    include_str!("property.rs"),
    include_str!("index.rs"),
    include_str!("reference.rs"),
    include_str!("rule.rs"),
    include_str!("abilities.rs"),
    include_str!("support.rs"),
    include_str!("permissions.rs"),
];

/// The names of the enums and of the groups of keywords the grammar's files declare, their
/// tests left aside: every `pub enum`, and every `pub struct` a `keywords!` holds.
fn declarations_in_the_sources() -> BTreeSet<String> {
    SOURCES
        .iter()
        .flat_map(|source| {
            source
                .split("#[cfg(test)]")
                .next()
                .unwrap_or(source)
                .lines()
        })
        .filter_map(|line| {
            line.strip_prefix("pub enum ")
                .or_else(|| line.strip_prefix("    pub enum "))
                .or_else(|| line.strip_prefix("    pub struct "))
        })
        .map(|rest| {
            rest.chars()
                .take_while(|character| character.is_alphanumeric())
                .collect()
        })
        .collect()
}

#[test]
fn should_encode_every_keyword_name_code_and_variant_at_its_pinned_position() {
    let declared = declared_order();
    let pinned: Vec<&str> = PINNED.trim().lines().collect();
    for (number, (declared, pinned)) in declared.iter().zip(&pinned).enumerate() {
        assert_eq!(
            declared,
            pinned,
            "the grammar declares the first where line {} of `PINNED` has the second: once a \
             protocol version that carries definitions has shipped (released as stable, or \
             activated on testnet or mainnet, whichever comes first), a keyword, a name, a code \
             or a variant is only ever added after the last of its declaration",
            number + 1
        );
    }
    assert_eq!(
        declared.len(),
        pinned.len(),
        "the first declared and not pinned: {:?}; the first pinned and not declared: {:?}",
        declared.get(pinned.len()),
        pinned.get(declared.len())
    );
}

/// A declaration added to the grammar and left out of [`declared_order`] would be pinned by
/// nothing.
#[test]
fn should_pin_every_declaration_of_the_grammar() {
    let pinned: BTreeSet<String> = declared_order()
        .iter()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_string)
        .collect();
    assert_eq!(declarations_in_the_sources(), pinned);
    // The scan finds the declarations it is meant to: enums and groups, derived and declared
    for name in [
        "DocumentTypeDefinition",
        "Property",
        "Rule",
        "Format",
        "OneOrMany",
    ] {
        assert!(pinned.contains(name), "{name}");
    }
}

/// A type listed by a name that stands for another would hide a change to what the name stands
/// for: the lines name the types themselves.
#[test]
fn should_pin_no_type_by_an_alias() {
    let aliases: Vec<&str> = SOURCES
        .iter()
        .flat_map(|source| source.lines())
        .filter_map(|line| line.strip_prefix("pub type "))
        .filter_map(|rest| {
            rest.split(|character: char| !character.is_alphanumeric())
                .next()
        })
        .collect();
    // The scan finds the alias the grammar has
    assert!(aliases.contains(&"AggregateFilter"), "{aliases:?}");
    for line in declared_order() {
        for alias in &aliases {
            assert!(
                line.split(|character: char| !character.is_alphanumeric())
                    .all(|word| word != *alias),
                "`{line}` names `{alias}`, which stands for another type"
            );
        }
    }
}

/// Every position of the grammar. See the module documentation for what may change here.
const PINNED: &str = r#"
DocumentTypeDefinition at 0 V0(DocumentTypeDefinitionV0)
SchemaDefinitions at 0 V0(SortedMap<Property>)
DocumentTypeDefinitionV0 always 0 "type": ObjectType
DocumentTypeDefinitionV0 always 1 "properties": OrderedMap<Property>
DocumentTypeDefinitionV0 always 2 "additionalProperties": Never
DocumentTypeDefinitionV0 bit 0 "required": Vec<String>
DocumentTypeDefinitionV0 bit 1 "indices": Vec<Index>
DocumentTypeDefinitionV0 bit 2 "documentsMutable": bool
DocumentTypeDefinitionV0 bit 3 "canBeDeleted": CanBeDeleted
DocumentTypeDefinitionV0 bit 4 "documentsKeepHistory": bool
DocumentTypeDefinitionV0 bit 5 "transferable": Transferable
DocumentTypeDefinitionV0 bit 6 "tradeMode": TradeMode
DocumentTypeDefinitionV0 bit 7 "creationRestrictionMode": CreationRestriction
DocumentTypeDefinitionV0 bit 8 "signatureSecurityLevelRequirement": SecurityLevelRequirement
DocumentTypeDefinitionV0 bit 9 "description": String
DocumentTypeDefinitionV0 bit 10 "transient": Vec<String>
DocumentTypeDefinitionV0 bit 11 "requiresIdentityEncryptionBoundedKey": BoundedKeys
DocumentTypeDefinitionV0 bit 12 "requiresIdentityDecryptionBoundedKey": BoundedKeys
DocumentTypeDefinitionV0 bit 13 "tokenCost": TokenCosts
DocumentTypeDefinitionV0 bit 14 "documentsCountable": bool
DocumentTypeDefinitionV0 bit 15 "rangeCountable": bool
DocumentTypeDefinitionV0 bit 16 "documentsSummable": String
DocumentTypeDefinitionV0 bit 17 "rangeSummable": bool
DocumentTypeDefinitionV0 bit 18 "documentsAverageable": String
DocumentTypeDefinitionV0 bit 19 "rangeAverageable": bool
DocumentTypeDefinitionV0 bit 20 "keepsTransferHistory": bool
DocumentTypeDefinitionV0 bit 21 "keepsPurchaseHistory": bool
DocumentTypeDefinitionV0 bit 22 "keepsPricingHistory": bool
DocumentTypeDefinitionV0 bit 23 "canBeErased": bool
DocumentTypeDefinitionV0 bit 24 "immutable": Vec<Immutable>
DocumentTypeDefinitionV0 bit 25 "propertyConstraints": OrderedMap<Rule>
DocumentTypeDefinitionV0 bit 26 "deleteConstraints": OrderedMap<Rule>
DocumentTypeDefinitionV0 bit 27 "retractedWhen": Rule
DocumentTypeDefinitionV0 bit 28 "ownerRefersTo": Reference
DocumentTypeDefinitionV0 bit 29 "creatorRefersTo": Reference
DocumentTypeDefinitionV0 bit 30 "moderatorAbilities": ModeratorAbilities
DocumentTypeDefinitionV0 bit 31 "actionFees": ActionFees
DocumentTypeDefinitionV0 bit 32 "ttl": u32
DocumentTypeDefinitionV0 bit 33 "indexOnly": bool
DocumentTypeDefinitionV0 bit 34 "entryPayload": Vec<String>
DocumentTypeDefinitionV0 bit 35 "private": PrivateDocument
DocumentTypeDefinitionV0 bit 36 "minProperties": u64
DocumentTypeDefinitionV0 bit 37 "maxProperties": u64
DocumentTypeDefinitionV0 bit 38 "dependentRequired": OrderedMap<Vec<String>>
DocumentTypeDefinitionV0 bit 39 "$comment": String
DocumentTypeDefinitionV0 bit 40 "permissions": OrderedMap<PermissionRule>
Transferable at 0 code 0
Transferable at 1 code 1
TradeMode at 0 code 0
TradeMode at 1 code 1
CreationRestriction at 0 code 0
CreationRestriction at 1 code 1
CreationRestriction at 2 code 2
SecurityLevelRequirement at 0 code 1
SecurityLevelRequirement at 1 code 2
SecurityLevelRequirement at 2 code 3
BoundedKeys at 0 code 0
BoundedKeys at 1 code 1
BoundedKeys at 2 code 2
Property bit 0 "type": ValueTypes
Property bit 1 "position": u64
Property bit 2 "maxLength": u64
Property bit 3 "minLength": u64
Property bit 4 "byteArray": Always
Property bit 5 "minItems": u64
Property bit 6 "maxItems": u64
Property bit 7 "contentMediaType": String
Property bit 8 "properties": OrderedMap<Nested<Property>>
Property bit 9 "required": Vec<String>
Property bit 10 "additionalProperties": bool
Property bit 11 "pattern": String
Property bit 12 "format": Format
Property bit 13 "minimum": Number
Property bit 14 "maximum": Number
Property bit 15 "enum": Vec<Literal>
Property bit 16 "items": Box<Nested<Property>>
Property bit 17 "$ref": String
Property bit 18 "description": String
Property bit 19 "maxBytes": u16
Property bit 20 "refersTo": Box<Nested<Reference>>
Property bit 21 "distinctFrom": String
Property bit 22 "requiredSince": u32
Property bit 23 "generatedFrom": GeneratedFrom
Property bit 24 "encryptedFor": EncryptedFor
Property bit 25 "uniqueItems": bool
Property bit 26 "contains": Box<Nested<Property>>
Property bit 27 "const": Literal
Property bit 28 "exclusiveMaximum": Number
Property bit 29 "exclusiveMinimum": Number
Property bit 30 "multipleOf": Number
Property bit 31 "maxProperties": u64
Property bit 32 "minProperties": u64
Property bit 33 "dependentRequired": OrderedMap<Vec<String>>
Property bit 34 "examples": Vec<Literal>
Property bit 35 "$comment": String
Property bit 36 "$id": String
ValueTypes at 0 str One(ValueType)
ValueTypes at 1 seq AnyOf(Vec<ValueType>)
ValueType at 0 "string"
ValueType at 1 "integer"
ValueType at 2 "number"
ValueType at 3 "boolean"
ValueType at 4 "array"
ValueType at 5 "object"
ValueType at 6 "null"
ValueType at 7 "u8"
ValueType at 8 "u16"
ValueType at 9 "u32"
ValueType at 10 "u64"
ValueType at 11 "i8"
ValueType at 12 "i16"
ValueType at 13 "i32"
ValueType at 14 "i64"
Format at 0 "date"
Format at 1 "date-time"
Format at 2 "email"
Format at 3 "hostname"
Format at 4 "idn-email"
Format at 5 "ipv4"
Format at 6 "ipv6"
Format at 7 "regex"
Format at 8 "time"
Format at 9 "uri"
GeneratedFrom always 0 "function": SystemFunction
GeneratedFrom always 1 "params": Vec<String>
SystemFunction at 0 "sys.stringTransformations.camelCase"
SystemFunction at 1 "sys.stringTransformations.capitalize"
SystemFunction at 2 "sys.stringTransformations.homographSafeASCII"
SystemFunction at 3 "sys.stringTransformations.lowercase"
SystemFunction at 4 "sys.stringTransformations.snakeCase"
SystemFunction at 5 "sys.stringTransformations.uppercase"
SystemFunction at 6 "sys.tokens.decimals"
SystemFunction at 7 "sys.random.uniform"
EncryptedFor always 0 "recipient": String
EncryptedFor always 1 "recipientKey": String
EncryptedFor always 2 "senderKey": String
EncryptedFor always 3 "scheme": EncryptionScheme
EncryptionScheme at 0 "ecdh-secp256k1-aes256-cbc"
Literal at 0 Null
Literal at 1 Boolean(bool)
Literal at 2 Unsigned(u64)
Literal at 3 Signed(Negative)
Literal at 4 Float(Finite)
Literal at 5 Text(String)
Literal at 6 List(Vec<Nested<Literal>>)
Literal at 7 Map(OrderedMap<Nested<Literal>>)
Index always 0 "name": String
Index bit 0 "properties": Vec<Single<SortOrder>>
Index bit 1 "unique": bool
Index bit 2 "nullSearchable": bool
Index bit 3 "contested": Contested
Index bit 4 "countable": Countable
Index bit 5 "rangeCountable": bool
Index bit 6 "summable": String
Index bit 7 "rangeSummable": bool
Index bit 8 "averageable": String
Index bit 9 "rangeAverageable": bool
Index bit 10 "rankedCountable": Ranked
Index bit 11 "rankedSummable": Ranked
Index bit 12 "rankedAverageable": Ranked
Index bit 13 "timeRange": TimeRange
Index bit 14 "integerRange": IntegerRange
Index bit 15 "terminal": OneOrMany<String>
Index bit 16 "preallocated": bool
Index bit 17 "outlivesDelete": bool
Index bit 18 "skipIfAbsent": SkipIfAbsent
Index bit 19 "summableOffCountIndex": String
SortOrder at 0 "asc"
Contested always 0 "resolution": ContestResolution
Contested bit 0 "fieldMatches": Vec<FieldMatch>
Contested bit 1 "description": String
ContestResolution at 0 code 0
ContestResolution at 1 code 1
ContestResolution at 2 code 2
FieldMatch always 0 "field": String
FieldMatch always 1 "regexPattern": String
Countable at 0 bool Flag(bool)
Countable at 1 str Mode(CountableMode)
CountableMode at 0 "notCountable"
CountableMode at 1 "countable"
CountableMode at 2 "countableAllowingOffset"
Ranked at 0 bool Flag(bool)
Ranked at 1 map At(RankedAt)
RankedAt always 0 "at": OneOrMany<String>
TimeRange always 0 "on": String
TimeRange always 1 "range": u64
TimeRange always 2 "step": u64
TimeRange bit 0 "phase": u64
TimeRange bit 1 "ttl": u64
IntegerRange always 0 "on": String
IntegerRange always 1 "range": u64
IntegerRange always 2 "step": u64
IntegerRange bit 0 "phase": u64
SkipIfAbsent at 0 bool Flag(bool)
SkipIfAbsent at 1 seq Properties(Vec<String>)
Reference bit 0 "type": OneOrMany<ReferenceTarget>
Reference bit 1 "contractId": ContractId
Reference bit 2 "documentType": String
Reference bit 3 "findBy": OrderedMap<LookupSource>
Reference bit 4 "where": OrderedMap<WhereCondition>
Reference bit 5 "inList": String
Reference bit 6 "consume": Always
Reference bit 7 "constraints": LookupConstraints
Reference bit 8 "contractRequirements": ContractRequirements
Reference bit 9 "keyIdProperty": String
Reference bit 10 "identityProperty": String
Reference bit 11 "keyRequirements": KeyRequirements
Reference bit 12 "documentTypeRequirements": DocumentTypeRequirements
Reference bit 13 "anyOf": Vec<Nested<Reference>>
Reference bit 14 "allOf": Vec<Nested<Reference>>
ReferenceTarget at 0 "identity"
ReferenceTarget at 1 "contract"
ReferenceTarget at 2 "token"
ReferenceTarget at 3 "permanentDocument"
ReferenceTarget at 4 "identityPublicKey"
ReferenceTarget at 5 "deletableDocument"
ReferenceTarget at 6 "moderatedDocument"
ContractId at 0 str Text(String)
ContractId at 1 seq Bytes(Bytes32)
LookupSource at 0 str Property(String)
LookupSource at 1 map Function(LookupFunction)
LookupFunction always 0 "function": LookupFunctionName
LookupFunction always 1 "params": Vec<NameOrConstant<String>>
LookupFunctionName at 0 "sys.hash.sha256d"
WhereCondition at 0 str Property(String)
WhereCondition at 1 map Comparison(WhereComparison)
LookupConstraints bit 0 "minimumAgeBlocks": u32
LookupConstraints bit 1 "chooseFirst": ChooseFirst
ChooseFirst always 0 "among": String
ChooseFirst always 1 "validWhen": Single<LookupFunction>
ChooseFirst always 2 "by": Vec<ChooseFirstOrder>
ChooseFirstOrder at 0 str Property(String)
ChooseFirstOrder at 1 map Directed(Single<Direction>)
Direction at 0 "asc"
Direction at 1 "desc"
ContractRequirements bit 0 "moderation": RequiredModeration
ContractRequirements bit 1 "minimumAgeSeconds": u32
ContractRequirements bit 2 "minimumSecondsSinceUpdate": u32
ContractRequirements bit 3 "owner": RequiredOwner
ContractRequirements bit 4 "readonly": Always
ContractRequirements bit 5 "keepsHistory": Always
ContractRequirements bit 6 "ownerProtected": bool
RequiredModeration at 0 "elected"
RequiredModeration at 1 "electionOpen"
RequiredOwner at 0 "self"
RequiredOwner at 1 "other"
KeyRequirements bit 0 "purpose": KeyPurpose
KeyRequirements bit 1 "boundTo": String
KeyPurpose at 0 "authentication"
KeyPurpose at 1 "encryption"
KeyPurpose at 2 "decryption"
KeyPurpose at 3 "transfer"
KeyPurpose at 4 "voting"
KeyPurpose at 5 "owner"
DocumentTypeRequirements always 0 "properties": OrderedMap<RequiredProperty>
DocumentTypeRequirements bit 0 "require": RequiredProperties
DocumentTypeRequirements bit 1 "when": TypeCondition
RequiredProperty always 0 "name": String
RequiredProperty always 1 "type": RequiredValueType
RequiredProperty bit 0 "byteArray": Always
RequiredProperty bit 1 "maxBytes": u32
RequiredProperty bit 2 "distinctFrom": OneOrMany<String>
RequiredProperty bit 3 "when": TypeCondition
RequiredValueType at 0 "string"
RequiredValueType at 1 "identifier"
RequiredValueType at 2 "integer"
RequiredValueType at 3 "boolean"
RequiredValueType at 4 "array"
RequiredProperties at 0 str One(String)
RequiredProperties at 1 map Combination(RequiredCombination)
RequiredTerm at 0 str Property(String)
RequiredTerm at 1 map Combination(Nested<RequiredCombination>)
ConditionSubject at 0 "$kind"
ConditionSubject at 1 "$property"
ConditionValue at 0 str Subject(ConditionSubject)
ConditionValue at 1 map Constant(Constant<String>)
ConditionList at 0 "$moderatorAbilities.deleteKeepsFields"
ConditionList at 1 "$moderatorAbilities.changeFields"
ConditionList at 2 "$electedAbilities"
ConditionSetting at 0 "$moderatorAbilities.deleteWithin"
ConditionSetting at 1 "$moderatorAbilities.deleteSettled"
ConditionSetting at 2 "$moderatorAbilities.deleteSettled.approversPredateDocument"
WhereComparison at 0 Const(Scalar)
WhereComparison at 1 NotEqual(NameOrConstant<Scalar>)
WhereComparison at 2 In(Vec<Scalar>)
WhereComparison at 3 GreaterThan(NameOrConstant<Integer>)
WhereComparison at 4 GreaterThanOrEqual(NameOrConstant<Integer>)
WhereComparison at 5 LessThan(NameOrConstant<Integer>)
WhereComparison at 6 LessThanOrEqual(NameOrConstant<Integer>)
WhereComparison at 7 Contains(String)
WhereComparison at 8 ContainsAll(String)
RequiredCombination at 0 AnyOf(Vec<RequiredTerm>)
RequiredCombination at 1 AllOf(Vec<RequiredTerm>)
TypeCondition at 0 Equal(ConditionValue, ConditionValue)
TypeCondition at 1 NotEqual(ConditionValue, ConditionValue)
TypeCondition at 2 In(ConditionSubject, Vec<String>)
TypeCondition at 3 NotIn(ConditionSubject, Vec<String>)
TypeCondition at 4 Contains(ConditionList, ConditionValue)
TypeCondition at 5 Present(ConditionSetting)
TypeCondition at 6 Absent(ConditionSetting)
TypeCondition at 7 Not(Box<Nested<TypeCondition>>)
TypeCondition at 8 AnyOf(Vec<Nested<TypeCondition>>)
TypeCondition at 9 AllOf(Vec<Nested<TypeCondition>>)
TypeCondition at 10 IfThen(Box<Nested<TypeCondition>>, Box<Nested<TypeCondition>>)
TypeCondition at 11 IfThenElse(Box<Nested<TypeCondition>>, Box<Nested<TypeCondition>>, Box<Nested<TypeCondition>>)
Rule at 0 Equal(Expression, Expression)
Rule at 1 NotEqual(Expression, Expression)
Rule at 2 LessThan(Expression, Expression)
Rule at 3 LessThanOrEqual(Expression, Expression)
Rule at 4 GreaterThan(Expression, Expression)
Rule at 5 GreaterThanOrEqual(Expression, Expression)
Rule at 6 In(Expression, Vec<IntegerOrText>)
Rule at 7 NotIn(Expression, Vec<IntegerOrText>)
Rule at 8 StartsWith(Expression, Expression)
Rule at 9 EndsWith(Expression, Expression)
Rule at 10 Contains(RulePath, Expression)
Rule at 11 Present(RulePath)
Rule at 12 Absent(RulePath)
Rule at 13 AnyOf(Vec<Nested<Rule>>)
Rule at 14 AllOf(Vec<Nested<Rule>>)
Rule at 15 Not(Box<Nested<Rule>>)
Rule at 16 IfThen(Box<Nested<Rule>>, Box<Nested<Rule>>)
Rule at 17 IfThenElse(Box<Nested<Rule>>, Box<Nested<Rule>>, Box<Nested<Rule>>)
Operation at 0 Referenced(String, String)
Operation at 1 IfAbsent(RulePath, IntegerOrText)
Operation at 2 Add(Vec<Nested<Expression>>)
Operation at 3 Multiply(Vec<Nested<Expression>>)
Operation at 4 Subtract(Box<Nested<Expression>>, Box<Nested<Expression>>)
Operation at 5 Divide(Box<Nested<Expression>>, Box<Nested<Expression>>)
Operation at 6 Modulo(Box<Nested<Expression>>, Box<Nested<Expression>>)
Operation at 7 Power(Box<Nested<Expression>>, Box<Nested<Expression>>)
Operation at 8 Min(Vec<Nested<Expression>>)
Operation at 9 Max(Vec<Nested<Expression>>)
Operation at 10 Abs(Box<Nested<Expression>>)
Operation at 11 Length(RulePath)
Operation at 12 ByteLength(RulePath)
Operation at 13 Count(RulePath)
Operation at 14 CountPresent(Vec<RulePath>)
Operation at 15 ByteAt(RulePath, Integer)
Operation at 16 CountOf(CountOf)
Operation at 17 SumOf(SumOf)
Operation at 18 Const(String)
CountOf at 0 Every((String,))
CountOf at 1 Filtered(String, OrderedMap<AggregateBinding>)
SumOf at 0 Every(String, String)
SumOf at 1 Filtered(String, String, OrderedMap<AggregateBinding>)
AggregateBinding at 0 Integer(Integer)
AggregateBinding at 1 Property(String)
AggregateBinding at 2 Elements(ElementsOf)
AggregateBinding at 3 Constant(Constant<String>)
Expression at 0 number Integer(Integer)
Expression at 1 str Property(String)
Expression at 2 map Operation(Operation)
RulePath at 0 str Property(String)
RulePath at 1 map Referenced(ReferencedRead)
ReferencedRead always 0 "referenced": (String,String)
ElementsOf always 0 "in": String
CanBeDeleted at 0 bool Flag(bool)
CanBeDeleted at 1 str Mode(DeletionMode)
DeletionMode at 0 "onlyWhenConsumed"
ModeratorAbilities bit 0 "delete": bool
ModeratorAbilities bit 1 "deleteWithin": u32
ModeratorAbilities bit 2 "deleteKeepsRecord": bool
ModeratorAbilities bit 3 "deleteRefundsOwner": bool
ModeratorAbilities bit 4 "deleteSettled": SettledDeletion
ModeratorAbilities bit 5 "deleteKeepsFields": Vec<String>
ModeratorAbilities bit 6 "changeFields": Vec<String>
SettledDeletion bit 0 "leader": bool
SettledDeletion bit 1 "approvals": u8
SettledDeletion bit 2 "approversPredateDocument": bool
ActionFees bit 0 "pricing": ActionFeePricing
ActionFees bit 1 "create": ActionFee
ActionFees bit 2 "replace": ActionFee
ActionFees bit 3 "delete": ActionFee
ActionFees bit 4 "transfer": ActionFee
ActionFees bit 5 "update_price": ActionFee
ActionFees bit 6 "purchase": ActionFee
ActionFeePricing at 0 "feeMultiplier"
ActionFeePricing at 1 "fixed"
ActionFee bit 0 "owner": u64
ActionFee bit 1 "moderators": u64
TokenCosts bit 0 "create": TokenCost
TokenCosts bit 1 "replace": TokenCost
TokenCosts bit 2 "delete": TokenCost
TokenCosts bit 3 "transfer": TokenCost
TokenCosts bit 4 "update_price": TokenCost
TokenCosts bit 5 "purchase": TokenCost
TokenCost always 0 "tokenPosition": u64
TokenCost always 1 "amount": u64
TokenCost bit 0 "contractId": Bytes32
TokenCost bit 1 "effect": TokenEffect
TokenCost bit 2 "gasFeesPaidBy": GasFeesPaidBy
TokenCost bit 3 "optional": bool
TokenEffect at 0 code 0
TokenEffect at 1 code 1
GasFeesPaidBy at 0 code 0
GasFeesPaidBy at 1 code 1
GasFeesPaidBy at 2 code 2
Immutable at 0 str Property(String)
Immutable at 1 map When(ImmutableWhen)
ImmutableWhen always 0 "property": String
ImmutableWhen always 1 "when": Rule
PrivateDocument always 0 "entrySize": u32
PrivateDocument bit 0 "buckets": u16
Scalar at 0 bool Boolean(bool)
Scalar at 1 number Integer(Integer)
Scalar at 2 str Text(String)
IntegerOrText at 0 number Integer(Integer)
IntegerOrText at 1 str Text(String)
OneOrMany at 0 One(String)
OneOrMany at 1 Many(Vec<String>)
NameOrConstant at 0 Name(String)
NameOrConstant at 1 Constant(Constant<String>)
Integer at 0 Unsigned(u64)
Integer at 1 Signed(Negative)
Integer at 2 Whole(Whole)
Number at 0 Unsigned(u64)
Number at 1 Signed(Negative)
Number at 2 Float(Finite)
PermissionRule always 0 "roles": OneOrMany<String>
PermissionRule always 1 "actions": Vec<PermissionAction>
PermissionRule bit 0 "fields": Vec<String>
PermissionRule bit 1 "when": Rule
PermissionAction at 0 "create"
PermissionAction at 1 "replace"
PermissionAction at 2 "delete"
PermissionAction at 3 "erase"
PermissionAction at 4 "transfer"
PermissionAction at 5 "update_price"
PermissionAction at 6 "purchase"
"#;
