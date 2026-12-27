//! Whether a value follows a schema, as the JSON Schema validator of protocol versions 1 to 14
//! decided it for a schema it had compiled as draft 2020-12.
//!
//! That validator checked a value in one of two ways, and a keyword holding schemas says which
//! it checks them in ([`Mode`]). The two agree on every keyword but `byteArray`, which holds a
//! value to a list of bytes in the first and admits any value in the second, and on what an
//! `allOf` beside `unevaluatedProperties` evaluates. So a `byteArray` under `anyOf`, `oneOf`,
//! `not`, `contains` or `if` constrains nothing.
//!
//! # How deep a check goes
//!
//! A schema holding schemas is checked through them, and a `$ref` through the schema it
//! names, so one check waits on the next. The checks waiting on one another are kept on the
//! heap ([`Run::drive`]), not on the call stack: one calls the next a few times over
//! ([`CALLED`]), and past that hands it over to be made in its place, so how deep they go
//! takes a stack no deeper than those few calls, on any platform, and is bounded by a count
//! alone ([`MAX_DEPTH`]). A schema that decides what one schema it holds decides keeps
//! nothing waiting ([`handed_over`]). A check that reaches itself again on the way, the same schema
//! against the same value in the same way, has no end, and its value is refused
//! ([`CutShort::WithoutEnd`]).
//!
//! # What a check remembers
//!
//! What a schema holding schemas decided of a value is kept while the value is checked, so a
//! schema several references lead to is checked against a value once ([`MEMO_CAP`]), and so
//! is what the keywords beside an `unevaluatedProperties` make of a property.

use super::compile::{
    base_of, compilation_base, of_unevaluated, stands_for_its_properties, Compile, View,
};
use super::patterns::Patterns;
use super::unique::unique_as_the_meta_schema_check_compared;
use crate::data_contract::document_type::schema::validation_schema::{
    equal_json, format_admits, is_multiple_of, num_gt, num_lt, validator_regex_within, Num,
    ValidatorFormat,
};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::future::Future;
use std::hash::{BuildHasherDefault, Hasher};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{PoisonError, RwLock};
use std::task::{Context, Poll, Waker};
use url::Url;

/// How many checks may wait on one another, the first on the second and so on, before the
/// value is refused: checks of a value against a schema holding schemas, and readings of what
/// the keywords of an object make of a property.
///
/// The validator of protocol versions 1 to 14 made each of those by a call, on the stack of
/// the thread it ran on: 8 MiB on a node, which gives the threads of `drive-abci` that much
/// (`thread_stack_size`), as a main thread has by default; nothing the node is built or
/// configured with gives a thread more. A call that keeps its own place on the stack while
/// the call it makes runs takes 16 bytes of stack at least on every 64-bit target (the
/// address it returns to, and the alignment of the stack). So that validator completed no
/// check with more than 8 MiB / 16 = 524,288 such calls one within another, whatever the
/// build, and every check counted here is at least one such call of it:
///
/// - a value it reported on (`validate`) against any schema: `SchemaNode::validate` boxes
///   what `SchemaNode::err_iter` returns, which wraps or collects what each keyword returns;
/// - a value it decided (`is_valid`) against a schema of several keywords:
///   `SchemaNode::is_valid` goes on to the next keyword after each;
/// - a value it decided against a schema of one keyword, which it called in the place of
///   the schema: that keyword's call of the schema it holds. `not` negates what that
///   returns; `anyOf`, `oneOf`, an `allOf` of several, `dependentSchemas` and `dependencies`
///   go on to the next schema; `$ref` holds the schema it compiled locked until that
///   returns; `properties`, `patternProperties`, `additionalProperties`, `items`,
///   `prefixItems`, `additionalItems`, `contains` and `propertyNames` go on to the next
///   member; an `if` goes on to its `then` or its `else`; `unevaluatedProperties` goes on to
///   the next property;
/// - a reading of what the keywords of an object make of a property
///   (`UnevaluatedPropertiesValidator::is_valid_property` and `validate_property`): it goes
///   on to what else may evaluate the property after every keyword but the last, and the
///   last, the schema of the unevaluated properties, wraps what the check of the property
///   returns.
///
/// What it made by a call that took the place of its own is not counted, and is not kept
/// waiting either ([`handed_over`]): where it decided a value against a schema whose one
/// keyword is an `allOf` of one schema, or an `if` whose `then` or `else` it had come to,
/// what the schema held decides is what that schema decides.
///
/// The tests record the stack measured for each of these (`CRATE_STACK`; a build of the
/// `release` profile, rustc 1.98.1, aarch64-apple-darwin): 48 bytes at the least for a check
/// counted here, 1,104 for a reference, and none for the three not counted.
///
/// Over every document type the two networks registered through protocol version 14, the
/// checks of a schema and of a document went 14 deep at most. A waiting check takes some 900
/// bytes of memory, and a waiting reading some 1,050, so at the bound they take 450 to 530
/// MiB, given back once the value is refused.
pub(super) const MAX_DEPTH: usize = 1 << 19;

/// How many checks call one another before the next is handed over to [`Run::drive`], which
/// makes it from where the call stack was when the first of them began. A check a few
/// schemas deep is made by calls alone, and the stack a check takes is that of this many
/// calls whatever its depth: under 256 KiB unoptimized.
const CALLED: usize = 8;

/// How many results the check of one value keeps by what they are of ([`Place`],
/// [`Annotation`]): what a schema holding schemas decided of a value, and what the keywords
/// beside an `unevaluatedProperties` made of a property. A schema holding no schema is
/// checked in a time its own size bounds, so what it decides is not kept. Over every document
/// type the two networks registered through protocol version 14, the check of a schema
/// against its document meta-schema and of a document against its type's schema kept 2,303
/// results at most.
///
/// Past this many, results are kept in a table two bits each ([`PastTheCap`]), so that a
/// check keeps every result however many it makes, within the sizes a schema and a value can
/// have.
pub(super) const MEMO_CAP: usize = 1 << 18;

/// How many results one chunk of [`PastTheCap`] holds for one row: those of 256 values, each
/// in the two ways a value is checked, two bits a result.
const CHUNK_VALUES: usize = 256;

/// The bytes of a chunk.
const CHUNK_BYTES: usize = CHUNK_VALUES / 2;

/// How many chunks [`PastTheCap`] holds: 117 million results in 59 MiB of chunks, 75 MiB with
/// what finds them.
///
/// That is every result of every check a schema and a value of protocol versions 1 to 14 can
/// lead to, where the schema names no base URI beneath its root's and its
/// `unevaluatedProperties` are `true` or `false`. A schema and a document each fit a state
/// transition of 20,480 bytes, a schema object taking 7 at least, a value 1 (a byte of a byte
/// array is a number of the value checked) and a property 5: so no more than 2,925 schemas
/// holding schemas are each held to no more than 20,480 values (80 chunks a schema), and the
/// keywords of no more than 2,925 objects are read for no more than 4,096 properties, with
/// the unevaluated ones admitted and with them refused (16 chunks each way), 327,600 chunks
/// in all. Each such check is then made once for a value, and each such reading once for a
/// property, whatever leads to it and however often: no more than 2 x 2,925 x 20,480 checks
/// of a value against a schema holding schemas and 4 x 2,925 x 4,096 readings of what
/// evaluates a property, each of them one pass over the keywords of its schema.
///
/// A base URI named beneath the root, and an `unevaluatedProperties` holding a schema, each
/// make a row of their own for every schema held under them, so a schema with enough of both
/// can lead to more results than the table holds; a check goes on without keeping the rest,
/// deciding the same, and what several references share is then made again for each.
const CHUNK_CAP: usize = 7 << 16;

/// The JSON types, in the order a violation of a `type` naming several lists them.
const JSON_TYPES: [&str; 7] = [
    "array", "boolean", "integer", "null", "number", "object", "string",
];

/// The way the validator checked a value against a schema: reporting what it breaks, as it
/// checked the value it was given, or only deciding whether it follows it, as `anyOf`,
/// `oneOf`, `not`, `contains` and an `if` check the schemas they hold.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Mode {
    Reporting,
    Deciding,
}

/// Why the check of a value stopped before it was decided. Either way the value is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CutShort {
    /// A check reached itself again: the same schema, under the same base URI, against the
    /// same value, in the same way, while it was still being made.
    WithoutEnd,
    /// More than [`MAX_DEPTH`] checks waited on one another.
    TooDeep,
}

/// The schemas a reference resolves to and compiles, by the reference's URL: a reference was
/// compiled when a value first reached it, and a value reaching one that does not compile
/// does not follow it.
pub(super) type References = RwLock<HashMap<String, bool>>;

/// What a value broke, for the error a client reads. None of it is what a block's results
/// hold of the refusal, which is that the value was refused.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Violation {
    /// The keyword broken.
    pub(crate) keyword: String,
    /// Where in the value, as a JSON pointer.
    pub(crate) instance_path: String,
    /// Where in the schema, as a JSON pointer through its keywords.
    pub(crate) schema_path: String,
    pub(crate) message: String,
    /// What the keyword allows or misses, where that names something.
    pub(crate) params: JsonMap<String, JsonValue>,
    /// The property a `required` misses.
    pub(crate) property_name: String,
    /// Whether it says why a schema a reference names does not compile, which a value
    /// reaching the reference breaks, rather than what the value breaks of a keyword.
    pub(crate) of_a_schema: bool,
}

impl Violation {
    pub(super) fn new(keyword: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            keyword: keyword.into(),
            instance_path: String::new(),
            schema_path: String::new(),
            message: message.into(),
            params: JsonMap::new(),
            property_name: String::new(),
            of_a_schema: false,
        }
    }

    /// The violation with `value` as what its keyword allows, under the name `param`.
    fn with(mut self, param: &str, value: JsonValue) -> Self {
        self.params.insert(param.to_string(), value);
        self
    }

    fn missing(name: &str) -> Self {
        let mut violation = Self::new("required", format!("\"{name}\" is a required property"))
            .with("missingProperty", JsonValue::from(name));
        violation.property_name = name.to_string();
        violation
    }
}

/// A step from a value to one it holds, or from a schema to one it holds.
#[derive(Clone)]
enum Step {
    Name(String),
    Index(usize),
}

/// Where a schema a keyword holds lies in the object holding the keyword.
#[derive(Clone, Copy)]
enum Held<'s> {
    /// The keyword's own value.
    By(&'static str),
    /// The schema of that name in the keyword's map.
    Named(&'static str, &'s str),
    /// The schema at that place in the keyword's list.
    Listed(&'static str, usize),
}

/// The value a schema is checked against: a value of the one given, or the name of one of
/// its properties, made a value for a `propertyNames`.
#[derive(Clone)]
enum Checked<'i> {
    Given(&'i JsonValue),
    Name {
        /// Which of the names made in this run it is.
        made: usize,
        name: Rc<JsonValue>,
    },
}

impl<'i> Checked<'i> {
    fn value(&self) -> &JsonValue {
        match self {
            Checked::Given(value) => value,
            Checked::Name { name, .. } => name,
        }
    }

    /// The value, where it is one of the value given, which alone holds members.
    fn given(&self) -> Option<&'i JsonValue> {
        match self {
            Checked::Given(value) => Some(value),
            Checked::Name { .. } => None,
        }
    }

    /// What tells this value from every other checked in the run.
    fn mark(&self) -> (bool, usize) {
        match self {
            Checked::Given(value) => (false, *value as *const JsonValue as usize),
            Checked::Name { made, .. } => (true, *made),
        }
    }
}

/// The check of a value against a schema holding schemas: the schema, the base URI it is held
/// under, the value, and the way it is checked.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    schema: usize,
    base: usize,
    value: (bool, usize),
    mode: Mode,
}

/// What stands for an `unevaluatedProperties` of `true`, and of `false`, in an
/// [`Annotation`] and in a row of [`PastTheCap`]: no schema lies at either address, and
/// neither is the zero a row of a [`Place`] holds there.
const UNEVALUATED_ADMITTED: usize = 1;
const UNEVALUATED_REFUSED: usize = 2;

/// The two bits [`PastTheCap`] keeps of a result: nothing kept; of what evaluates a property,
/// that nothing does; a refusal; an admission.
const NOTHING_EVALUATES: u8 = 1;
const DECIDED_AGAINST: u8 = 2;
const DECIDED_FOR: u8 = 3;

impl Place {
    /// The row and the value of this check in [`PastTheCap`].
    fn past_the_cap(&self) -> ((usize, usize, usize), Of) {
        ((self.schema, 0, self.base), Of::Value(self.value.1))
    }
}

/// What the keywords of an object make of a property of a value
/// ([`Run::evaluated_within`]): the object, the schema of its unevaluated properties, its
/// base URI, the value, the property, and the way the value is checked.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Annotation {
    parent: usize,
    unevaluated: usize,
    base: usize,
    instance: usize,
    member: usize,
    mode: Mode,
}

/// The hasher of the results a run keeps. Their keys are addresses and small numbers the run
/// makes itself, and nothing reads the maps in order, so each word is folded in with a
/// rotation and a multiplication.
#[derive(Default)]
struct WordHasher(u64);

impl WordHasher {
    fn word(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for WordHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.word(u64::from(*byte));
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.word(u64::from(value));
    }

    fn write_u32(&mut self, value: u32) {
        self.word(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.word(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.word(value as u64);
    }

    fn write_isize(&mut self, value: isize) {
        self.word(value as u64);
    }
}

type Kept<K, V> = HashMap<K, V, BuildHasherDefault<WordHasher>>;

/// What the references of a schema resolve to: by the reference and the base URI it is read
/// under, the base URI of the schema named and that schema.
type Targets<'a> = Kept<(usize, usize), Option<(usize, &'a JsonValue)>>;

/// The results a run keeps once it holds [`MEMO_CAP`] of them by what they are of: two bits a
/// result, in rows of one schema (or of the keywords of one object, read for what evaluates a
/// property) under one base URI, each row in chunks of [`CHUNK_VALUES`] values, made as a
/// value of them is reached. Rows and values are numbered as they are first kept, so a row
/// takes the chunks of the values it was held to and no others.
#[derive(Default)]
struct PastTheCap {
    /// The number of each row: a schema and its base URI ([`Place`]), or an object, the
    /// schema of its unevaluated properties and its base URI ([`Annotation`]).
    rows: Kept<(usize, usize, usize), u32>,
    /// The number of each value a schema was held to, and of each property read.
    values: Kept<usize, u32>,
    properties: Kept<usize, u32>,
    chunks: Kept<(u32, u32), Box<[u8; CHUNK_BYTES]>>,
    /// How many results are kept.
    kept: usize,
}

/// Which of the values of a run a result past the cap is of.
#[derive(Clone, Copy)]
enum Of {
    /// A value a schema was held to.
    Value(usize),
    /// A property the keywords of an object were read for.
    Property(usize),
}

impl PastTheCap {
    /// Where the result of `mode` for the value numbered `value` lies in its chunk: the byte,
    /// and how far into it.
    fn within(value: u32, mode: Mode) -> (usize, u32) {
        let place = value as usize % CHUNK_VALUES;
        let way = match mode {
            Mode::Reporting => 0,
            Mode::Deciding => 2,
        };
        (place / 2, (place as u32 % 2) * 4 + way)
    }

    /// The two bits kept for `of` in `row`, checked in `mode`: zero when none are.
    fn kept(&self, row: (usize, usize, usize), of: Of, mode: Mode) -> u8 {
        if self.chunks.is_empty() {
            return 0;
        }
        let value = match of {
            Of::Value(value) => self.values.get(&value),
            Of::Property(property) => self.properties.get(&property),
        };
        let (Some(row), Some(value)) = (self.rows.get(&row), value) else {
            return 0;
        };
        let (byte, shift) = Self::within(*value, mode);
        self.chunks
            .get(&(*row, *value / CHUNK_VALUES as u32))
            .and_then(|chunk| chunk.get(byte))
            .map_or(0, |bits| (bits >> shift) & 3)
    }

    /// Keeps the two bits `result`, not zero, for `of` in `row`, checked in `mode`, while
    /// there is room for the chunk they lie in. A row and a value are numbered when a result
    /// of theirs is first kept.
    fn keep(&mut self, row: (usize, usize, usize), of: Of, mode: Mode, result: u8) {
        let (values, value) = match of {
            Of::Value(value) => (&mut self.values, value),
            Of::Property(property) => (&mut self.properties, property),
        };
        let (Ok(next_row), Ok(next_value)) =
            (u32::try_from(self.rows.len()), u32::try_from(values.len()))
        else {
            return;
        };
        let row_number = self.rows.get(&row).copied().unwrap_or(next_row);
        let value_number = values.get(&value).copied().unwrap_or(next_value);
        let full = self.chunks.len() >= CHUNK_CAP;
        let chunk = match self
            .chunks
            .entry((row_number, value_number / CHUNK_VALUES as u32))
        {
            Entry::Occupied(found) => found.into_mut(),
            Entry::Vacant(_) if full => return,
            Entry::Vacant(vacant) => vacant.insert(Box::new([0; CHUNK_BYTES])),
        };
        self.rows.entry(row).or_insert(row_number);
        values.entry(value).or_insert(value_number);
        let (byte, shift) = Self::within(value_number, mode);
        if let Some(bits) = chunk.get_mut(byte) {
            if (*bits >> shift) & 3 == 0 {
                self.kept += 1;
            }
            *bits = (*bits & !(3 << shift)) | (result << shift);
        }
    }
}

/// A check one check waits on.
enum Asked<'a, 'i> {
    /// A value against a schema.
    Schema {
        schema: &'a JsonValue,
        base: usize,
        checked: Checked<'i>,
        mode: Mode,
    },
    /// A value against the keywords of a schema object holding schemas.
    Keywords {
        schema: &'a JsonValue,
        map: &'a JsonMap<String, JsonValue>,
        /// Whether the object holds an `$id`, which its base URI is read from.
        names_itself: bool,
        base: usize,
        checked: Checked<'i>,
        mode: Mode,
    },
    /// What the keywords of an object make of a property.
    Evaluated {
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        name: &'i str,
        member: &'i JsonValue,
        mode: Mode,
    },
}

/// A check under way, kept on the heap while it waits.
type Waiting<'r> = Pin<Box<dyn Future<Output = Option<bool>> + 'r>>;

/// What [`Run::enter`] finds of a check.
enum Entered {
    /// Made before: what it decided.
    Known(bool),
    /// Being made: the check has reached itself.
    Again,
    First,
}

/// What a run did, for the tests that hold it to its bounds.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Measures {
    /// The most checks that waited on one another.
    pub(crate) deepest: usize,
    /// The results kept by what they are of, and those kept past the cap of them.
    pub(crate) kept: usize,
    pub(crate) kept_past_the_cap: usize,
    /// The checks begun: of a value against a schema holding schemas, and of what the
    /// keywords of an object make of a property.
    pub(crate) made: usize,
    /// The bytes the largest waiting check takes.
    pub(crate) largest: usize,
    pub(crate) cut_short: Option<CutShort>,
}

/// The check of one value.
pub(super) struct Run<'v, 'a, 'i> {
    view: &'v View<'a>,
    patterns: &'v Patterns,
    references: &'v References,
    /// Whether to note what the value breaks, and where.
    noting: bool,
    /// The base URIs met, a schema's being named by its place here.
    bases: RefCell<Vec<Url>>,
    /// What each schema holding schemas decided of each value under each base URI, so that a
    /// schema reaching a value again the same way is not checked again; `None` while the
    /// check is being made, so that one reaching itself is known.
    known: RefCell<Kept<Place, Option<bool>>>,
    /// What the keywords of each object made of each property.
    annotated: RefCell<Kept<Annotation, Option<bool>>>,
    /// How many results `known` and `annotated` keep.
    kept: Cell<usize>,
    /// The results kept once those two hold [`MEMO_CAP`].
    past_the_cap: RefCell<PastTheCap>,
    /// What each reference of the schema resolves to under each base URI it is read under:
    /// the schema it names and the base URI that schema is held under, or nothing. The
    /// second holds it only where that schema compiles, which a value reaching the reference
    /// needs. There are no more of them than references times base URIs.
    targets: RefCell<Targets<'a>>,
    reached: RefCell<Targets<'a>>,
    /// How many names of properties were made values.
    names_made: Cell<usize>,
    cut_short: Cell<Option<CutShort>>,
    /// How many checks wait on one another, and how many of the last of them called one
    /// another.
    depth: Cell<usize>,
    called: Cell<usize>,
    /// Above zero while a keyword's failure is not the value's (within `unevaluatedProperties`).
    not_final: Cell<usize>,
    /// Where in the value the check is, and where in the schema, while noting.
    path: RefCell<Vec<Step>>,
    schema_path: RefCell<Vec<Step>>,
    /// How long `schema_path` was at each reference the check is within, the last innermost.
    within_references: RefCell<Vec<usize>>,
    violation: RefCell<Option<Violation>>,
    /// For the violation of the keyword that just failed: the properties an
    /// `unevaluatedProperties` found nothing to evaluate, the name a `propertyNames` refused,
    /// whether a `oneOf` failed for a second schema the value follows, and whether a
    /// `contains` failed for more items than its most.
    unexpected: RefCell<Vec<JsonValue>>,
    name_refused: RefCell<Option<JsonValue>>,
    followed_a_second: Cell<bool>,
    /// Set while what evaluates a property is read again to note what the property breaks
    /// of it ([`Self::unevaluated_properties`]).
    reporting_a_property: Cell<bool>,
    past_the_most: Cell<bool>,
    /// The check a waiting check asks for, and what the check it asked for decided.
    asked: RefCell<Option<Asked<'a, 'i>>>,
    answered: Cell<Option<Option<bool>>>,
    #[cfg(test)]
    measures: Cell<Measures>,
}

/// The wait of a check for one it asks for. While few checks have called one another
/// ([`CALLED`]), it makes the check itself, holding it; past that it hands the request to
/// [`Run::drive`], which makes that check and wakes this one with what it decided. Past
/// [`MAX_DEPTH`] checks waiting, the check asked for is not made, and the value is refused.
struct Call<'r, 'v, 'a, 'i> {
    run: &'r Run<'v, 'a, 'i>,
    asked: Option<Asked<'a, 'i>>,
    /// The check asked for, while this makes it.
    held: Option<Waiting<'r>>,
}

impl Future for Call<'_, '_, '_, '_> {
    type Output = Option<bool>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let run = self.run;
        if let Some(asked) = self.asked.take() {
            if run.depth.get() >= MAX_DEPTH {
                run.cut_short.set(Some(CutShort::TooDeep));
                return Poll::Ready(Some(false));
            }
            if run.called.get() >= CALLED {
                *run.asked.borrow_mut() = Some(asked);
                return Poll::Pending;
            }
            run.called.set(run.called.get() + 1);
            self.held = Some(run.begin(asked));
        }
        if let Some(check) = &mut self.held {
            return match check.as_mut().poll(context) {
                Poll::Ready(answer) => {
                    self.held = None;
                    run.called.set(run.called.get().saturating_sub(1));
                    run.depth.set(run.depth.get().saturating_sub(1));
                    Poll::Ready(answer)
                }
                // The check, or one it led to, was handed over: this waits with it
                Poll::Pending => Poll::Pending,
            };
        }
        match run.answered.take() {
            Some(answer) => Poll::Ready(answer),
            None => Poll::Pending,
        }
    }
}

impl<'v, 'a, 'i> Run<'v, 'a, 'i> {
    pub(super) fn new(
        view: &'v View<'a>,
        patterns: &'v Patterns,
        references: &'v References,
        noting: bool,
    ) -> Self {
        Self {
            view,
            patterns,
            references,
            noting,
            bases: RefCell::new(Vec::new()),
            known: RefCell::new(Kept::default()),
            annotated: RefCell::new(Kept::default()),
            kept: Cell::new(0),
            past_the_cap: RefCell::new(PastTheCap::default()),
            targets: RefCell::new(Kept::default()),
            reached: RefCell::new(Kept::default()),
            names_made: Cell::new(0),
            cut_short: Cell::new(None),
            depth: Cell::new(0),
            called: Cell::new(0),
            not_final: Cell::new(0),
            path: RefCell::new(Vec::new()),
            schema_path: RefCell::new(Vec::new()),
            within_references: RefCell::new(Vec::new()),
            violation: RefCell::new(None),
            unexpected: RefCell::new(Vec::new()),
            name_refused: RefCell::new(None),
            followed_a_second: Cell::new(false),
            reporting_a_property: Cell::new(false),
            past_the_most: Cell::new(false),
            asked: RefCell::new(None),
            answered: Cell::new(None),
            #[cfg(test)]
            measures: Cell::new(Measures::default()),
        }
    }

    /// Whether `instance` follows the schema.
    pub(super) fn root(&self, instance: &'i JsonValue) -> bool {
        let Ok(base) = self.view.root_base() else {
            return false;
        };
        let base = self.base(base);
        let valid = self.drive(Asked::Schema {
            schema: self.view.root,
            base,
            checked: Checked::Given(instance),
            mode: Mode::Reporting,
        });
        valid == Some(true) && self.cut_short.get().is_none()
    }

    /// What the value broke, when the run noted it.
    pub(super) fn into_violation(self) -> Violation {
        match self.cut_short.get() {
            Some(CutShort::WithoutEnd) => Violation::new(
                "$ref",
                "the schema leads the value back to a check of it that is still being made",
            ),
            Some(CutShort::TooDeep) => Violation::new(
                "$ref",
                "the schema leads the value through more schemas than a check goes through",
            ),
            None => self
                .violation
                .into_inner()
                .unwrap_or_else(|| Violation::new("", "the value does not follow the schema")),
        }
    }

    #[cfg(test)]
    pub(super) fn measures(&self) -> Measures {
        Measures {
            kept: self.kept.get(),
            kept_past_the_cap: self.past_the_cap.borrow().kept,
            cut_short: self.cut_short.get(),
            ..self.measures.get()
        }
    }

    /// Makes the check `first`, and each check it comes to wait on, to the end. A check that
    /// asks for another makes it itself, by a call, while few have called one another
    /// ([`Call`]); the check asked for past that is handed over here, and made from here: the
    /// checks handed over are kept in a list on the heap, the last the one being made, each
    /// with the checks it called left waiting within it, and one that ends hands what it
    /// decided to the check that asked for it. So the call stack is never deeper than
    /// [`CALLED`] checks, however many wait on one another.
    fn drive(&self, first: Asked<'a, 'i>) -> Option<bool> {
        // Each with how many checks had called one another where it was handed over
        let mut handed_over: Vec<(Waiting<'_>, usize)> = vec![(self.begin(first), 0)];
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let (check, _) = handed_over.last_mut()?;
            match check.as_mut().poll(&mut context) {
                Poll::Ready(answer) => {
                    let (_, called) = handed_over.pop()?;
                    self.depth.set(self.depth.get().saturating_sub(1));
                    if handed_over.is_empty() {
                        return answer;
                    }
                    self.called.set(called);
                    self.answered.set(Some(answer));
                }
                Poll::Pending => {
                    // A check waits only for the one it asked for
                    let asked = self.asked.borrow_mut().take()?;
                    let called = self.called.replace(0);
                    handed_over.push((self.begin(asked), called));
                }
            }
        }
    }

    /// The check `asked`, not yet begun, counted among those waiting on one another.
    fn begin<'r>(&'r self, asked: Asked<'a, 'i>) -> Waiting<'r> {
        self.depth.set(self.depth.get() + 1);
        #[cfg(test)]
        {
            let mut measures = self.measures.get();
            measures.deepest = measures.deepest.max(self.depth.get());
            measures.made += 1;
            self.measures.set(measures);
        }
        match asked {
            Asked::Schema {
                schema,
                base,
                checked,
                mode,
            } => self.waiting(async move { Some(self.node(schema, base, &checked, mode).await) }),
            Asked::Keywords {
                schema,
                map,
                names_itself,
                base,
                checked,
                mode,
            } => self.waiting(async move {
                Some(
                    self.keywords(schema, map, names_itself, base, &checked, mode)
                        .await,
                )
            }),
            Asked::Evaluated {
                parent,
                unevaluated,
                base,
                instance,
                name,
                member,
                mode,
            } => self.waiting(self.evaluated_within(
                parent,
                unevaluated,
                base,
                instance,
                name,
                member,
                mode,
            )),
        }
    }

    /// `check` on the heap.
    fn waiting<'r>(&self, check: impl Future<Output = Option<bool>> + 'r) -> Waiting<'r> {
        #[cfg(test)]
        {
            let mut measures = self.measures.get();
            measures.largest = measures.largest.max(std::mem::size_of_val(&check));
            self.measures.set(measures);
        }
        Box::pin(check)
    }

    /// Waits for the check `asked`.
    fn call(&self, asked: Asked<'a, 'i>) -> Call<'_, 'v, 'a, 'i> {
        Call {
            run: self,
            asked: Some(asked),
            held: None,
        }
    }

    /// The place of `url` among the base URIs met.
    fn base(&self, url: Url) -> usize {
        let mut bases = self.bases.borrow_mut();
        match bases.iter().position(|known| known == &url) {
            Some(place) => place,
            None => {
                bases.push(url);
                bases.len() - 1
            }
        }
    }

    /// The base URI of the schema `schema` held under `base`: `base`, or its `$id` joined to
    /// it; `None` when that makes no URL.
    fn base_within(&self, schema: &JsonValue, base: usize) -> Option<usize> {
        let joined = match self
            .bases
            .borrow()
            .get(base)
            .map(|url| base_of(schema, url))
        {
            Some(Ok(joined)) => joined,
            _ => return None,
        };
        Some(match joined {
            Some(joined) => self.base(joined),
            None => base,
        })
    }

    /// Begins the check at `place`, unless it was made or is being made.
    /// What a refusal kept broke was not noted when it was made: with `noting`, a check
    /// refused before is made again, to note what the value breaks first.
    fn enter(&self, place: Place, noting: bool) -> Entered {
        match self.known.borrow_mut().entry(place) {
            Entry::Occupied(mut found) => match *found.get() {
                Some(false) if noting => {
                    found.insert(None);
                    self.kept.set(self.kept.get().saturating_sub(1));
                    Entered::First
                }
                Some(valid) => Entered::Known(valid),
                None => Entered::Again,
            },
            Entry::Vacant(vacant) => {
                // Nothing is kept of a name made a value
                let (name, _) = place.value;
                let (row, of) = place.past_the_cap();
                match self.past_the_cap.borrow().kept(row, of, place.mode) {
                    DECIDED_FOR if !name => return Entered::Known(true),
                    DECIDED_AGAINST if !name && !noting => return Entered::Known(false),
                    _ => {}
                }
                vacant.insert(None);
                Entered::First
            }
        }
    }

    /// Ends the check at `place`, which decided `valid`: kept when `keep`, while there is
    /// room and the run was not cut short.
    fn leave(&self, place: Place, valid: bool, keep: bool) {
        let mut known = self.known.borrow_mut();
        let keep = keep && self.cut_short.get().is_none();
        if keep && self.kept.get() < MEMO_CAP {
            known.insert(place, Some(valid));
            self.kept.set(self.kept.get() + 1);
            return;
        }
        known.remove(&place);
        if keep {
            let (row, of) = place.past_the_cap();
            let result = if valid { DECIDED_FOR } else { DECIDED_AGAINST };
            self.past_the_cap
                .borrow_mut()
                .keep(row, of, place.mode, result);
        }
    }

    /// Whether `checked` follows `schema`, held under the base URI `base`.
    async fn node(
        &self,
        schema: &'a JsonValue,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
    ) -> bool {
        if self.cut_short.get().is_some() {
            return false;
        }
        let mut schema = schema;
        let map = loop {
            let map = match schema {
                JsonValue::Bool(admits) => {
                    if !admits {
                        self.note_false_schema(checked.value(), mode);
                    }
                    return *admits;
                }
                JsonValue::Object(map) => map,
                _ => return false,
            };
            // Where the value is decided, a schema that decides what one schema it holds
            // decides is left for that schema: nothing waits for it
            if mode == Mode::Reporting {
                break map;
            }
            schema = match handed_over(map) {
                HandedOver::Nothing => break map,
                HandedOver::To(held) => held,
                HandedOver::ByCondition {
                    condition,
                    then,
                    otherwise,
                } => {
                    let condition = Asked::Schema {
                        schema: condition,
                        base,
                        checked: checked.clone(),
                        mode,
                    };
                    let decided = self.call(condition).await == Some(true);
                    if self.cut_short.get().is_some() {
                        return false;
                    }
                    match if decided { then } else { otherwise } {
                        Some(held) => held,
                        None => return true,
                    }
                }
            };
        };
        // A schema holding no schema is decided at once, and nothing is kept of it
        let mut holds = false;
        let mut names_itself = false;
        for keyword in map.keys() {
            holds |= holds_schemas(keyword);
            names_itself |= keyword == "$id";
        }
        if !holds && !names_itself {
            if let Some(valid) = self.alone(map, base, checked.value(), mode) {
                return valid;
            }
        }
        let place = Place {
            schema: schema as *const JsonValue as usize,
            base,
            value: checked.mark(),
            mode,
        };
        // What a kept refusal broke is noted where it is the first thing the value breaks
        let noting = self.notes(mode) && self.violation.borrow().is_none();
        match self.enter(place, noting) {
            Entered::Known(valid) => return valid,
            Entered::Again => {
                self.cut_short.set(Some(CutShort::WithoutEnd));
                return false;
            }
            Entered::First => {}
        }
        let valid = self
            .call(Asked::Keywords {
                schema,
                map,
                names_itself,
                base,
                checked: checked.clone(),
                mode,
            })
            .await
            == Some(true);
        // Nothing is kept of a name made a value, which no later check can reach again
        self.leave(place, valid, checked.given().is_some());
        valid
    }

    /// Whether `instance` follows the schema object `map`, when every keyword of it is one
    /// decided without checking another schema; `None` when one is not.
    fn alone(
        &self,
        map: &'a JsonMap<String, JsonValue>,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        for (keyword, value) in map {
            if !self.keyword_alone(map, keyword, value, instance, mode)? {
                self.note(map, keyword, value, base, instance, mode);
                return Some(false);
            }
        }
        Some(true)
    }

    /// Whether `checked` follows every keyword of the schema object `map`.
    async fn keywords(
        &self,
        schema: &'a JsonValue,
        map: &'a JsonMap<String, JsonValue>,
        names_itself: bool,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
    ) -> bool {
        let base = if names_itself {
            match self.base_within(schema, base) {
                Some(base) => base,
                None => return false,
            }
        } else {
            base
        };
        for (keyword, value) in map {
            if !self.keyword(map, keyword, value, base, checked, mode).await {
                self.note(map, keyword, value, base, checked.value(), mode);
                return false;
            }
        }
        true
    }

    /// Whether what a keyword breaks is what the value breaks, to be noted.
    fn notes(&self, mode: Mode) -> bool {
        self.noting && mode == Mode::Reporting && self.not_final.get() == 0
    }

    /// Notes what `instance` breaks of `keyword`, when it is the first thing the value
    /// breaks.
    fn note(
        &self,
        map: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
        mode: Mode,
    ) {
        if !self.notes(mode) {
            return;
        }
        let noted = self.violation.borrow_mut().take();
        let violation = match noted {
            // What a property's name broke is what the object breaks of its `propertyNames`
            Some(within) if keyword == "propertyNames" => self.of_a_name(within),
            Some(noted) => noted,
            None => self.broken(map, keyword, value, base, instance),
        };
        *self.violation.borrow_mut() = Some(violation);
    }

    /// Notes that the schema `false` admits no value.
    fn note_false_schema(&self, instance: &JsonValue, mode: Mode) {
        if !self.notes(mode) || self.violation.borrow().is_some() {
            return;
        }
        let violation = Violation::new(
            "falseSchema",
            format!("False schema does not allow {instance}"),
        );
        *self.violation.borrow_mut() = Some(self.placed(violation, None));
    }

    /// `violation` with where the check is in the value and in the schema, the latter ending
    /// in `keyword` where one is given.
    fn placed(&self, mut violation: Violation, keyword: Option<&str>) -> Violation {
        violation.instance_path = pointer(&self.path.borrow());
        let mut schema_path = pointer(&self.schema_path.borrow());
        if let Some(keyword) = keyword {
            schema_path.push('/');
            schema_path.push_str(&escaped(keyword));
        }
        violation.schema_path = schema_path;
        violation
    }

    /// Where in the schema a violation is that is reported at the reference the check is
    /// within, or at the root of the schema within none: one of a reference that names no
    /// schema, and one of a `byteArray`.
    fn at_the_reference(&self) -> String {
        let reached = self.within_references.borrow().last().copied();
        let path = self.schema_path.borrow();
        pointer(path.get(..reached.unwrap_or(0)).unwrap_or_default())
    }

    /// What the name of a property broke, `within`, as what the object breaks of its
    /// `propertyNames`: reported where the name's violation is in the schema, and holding
    /// it, with its place in the schema as it lies in the schema the reference the check is
    /// within names.
    fn of_a_name(&self, within: Violation) -> Violation {
        let reference = self.at_the_reference();
        let within_the_reference = within
            .schema_path
            .strip_prefix(reference.as_str())
            .unwrap_or(within.schema_path.as_str())
            .to_string();
        let name = self
            .name_refused
            .borrow_mut()
            .take()
            // A reference that names no schema is not broken by a value
            .filter(|_| !matches!(within.keyword.as_str(), "invalidReference" | "resolver"))
            .unwrap_or(JsonValue::Null);
        let mut violation = Violation::new("propertyNames", within.message)
            .with(
                "instancePath",
                JsonValue::from(within.instance_path.clone()),
            )
            .with("schemaPath", JsonValue::from(within_the_reference))
            .with("instance", name)
            .with("params", JsonValue::Object(within.params))
            .with("keyword", JsonValue::from(within.keyword))
            .with("propertyName", JsonValue::from(within.property_name));
        violation.instance_path = pointer(&self.path.borrow());
        violation.schema_path = within.schema_path;
        violation.of_a_schema = within.of_a_schema;
        violation
    }

    /// Steps to the schema at `held` in the schema path, while noting: how many steps it
    /// took, for [`Self::ascend`].
    fn descend(&self, held: Held<'_>) -> usize {
        if !self.noting {
            return 0;
        }
        let mut path = self.schema_path.borrow_mut();
        match held {
            Held::By(keyword) => {
                path.push(Step::Name(keyword.to_string()));
                1
            }
            Held::Named(keyword, name) => {
                path.push(Step::Name(keyword.to_string()));
                path.push(Step::Name(name.to_string()));
                2
            }
            Held::Listed(keyword, index) => {
                path.push(Step::Name(keyword.to_string()));
                path.push(Step::Index(index));
                2
            }
        }
    }

    fn ascend(&self, steps: usize) {
        if steps != 0 {
            let mut path = self.schema_path.borrow_mut();
            let kept = path.len().saturating_sub(steps);
            path.truncate(kept);
        }
    }

    /// The value checked against `schema`, which the keyword of the schema being checked
    /// holds at `held`.
    async fn held(
        &self,
        held: Held<'_>,
        schema: &'a JsonValue,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
    ) -> bool {
        let steps = self.descend(held);
        let valid = self.node(schema, base, checked, mode).await;
        self.ascend(steps);
        valid
    }

    /// A member of the value checked, `step` from it, against `schema`, which the keyword of
    /// the schema being checked holds at `held`.
    async fn member(
        &self,
        held: Held<'_>,
        schema: &'a JsonValue,
        base: usize,
        step: impl FnOnce() -> Step,
        member: &'i JsonValue,
        mode: Mode,
    ) -> bool {
        if !self.noting {
            return self.node(schema, base, &Checked::Given(member), mode).await;
        }
        self.path.borrow_mut().push(step());
        let valid = self
            .held(held, schema, base, &Checked::Given(member), mode)
            .await;
        self.path.borrow_mut().pop();
        valid
    }

    /// Whether `instance` follows the keyword `keyword` of the object `parent`, where that
    /// is decided without checking another schema; `None` where it is not
    /// ([`Self::keyword`]). As the validator built each keyword of draft 2020-12; a keyword
    /// it built nothing for admits every value.
    fn keyword_alone(
        &self,
        parent: &JsonMap<String, JsonValue>,
        keyword: &str,
        value: &JsonValue,
        instance: &JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        Some(match keyword {
            // A list of bytes where the value is reported on; any value where it is decided
            "byteArray" => mode == Mode::Deciding || is_byte_array(instance),
            // Beside an `items` list: a schema for the items past it, or `false` for none
            // past it. Beside `items: false` no value is admitted, whatever it is.
            "additionalItems" => match parent.get("items") {
                Some(JsonValue::Array(listed)) => match (value, instance) {
                    (JsonValue::Object(_), JsonValue::Array(_)) => return None,
                    (JsonValue::Bool(false), JsonValue::Array(items)) => {
                        items.len() <= listed.len()
                    }
                    _ => true,
                },
                Some(JsonValue::Bool(false)) => false,
                _ => true,
            },
            "additionalProperties" => {
                if value == &JsonValue::Bool(true) || !instance.is_object() {
                    true
                } else {
                    return None;
                }
            }
            "allOf" | "anyOf" | "oneOf" => {
                if value.is_array() {
                    return None;
                }
                false
            }
            "const" => const_admits(value, instance),
            "contains" => {
                if instance.is_array() {
                    return None;
                }
                true
            }
            // A list is the properties the named one requires; anything else a schema
            "dependencies" | "dependentSchemas" => match (value, instance) {
                (JsonValue::Object(_), JsonValue::Object(_)) => return None,
                (JsonValue::Object(_), _) => true,
                _ => false,
            },
            "dependentRequired" => match (value, instance) {
                (JsonValue::Object(dependencies), JsonValue::Object(object)) => {
                    dependencies.iter().all(|(name, dependency)| {
                        !object.contains_key(name)
                            || (dependency.is_array() && required(dependency, instance))
                    })
                }
                (JsonValue::Object(_), _) => true,
                _ => false,
            },
            "enum" => value
                .as_array()
                .is_some_and(|allowed| allowed.iter().any(|allowed| equal_json(instance, allowed))),
            "exclusiveMaximum" => bound(value, instance, num_lt),
            "exclusiveMinimum" => bound(value, instance, num_gt),
            "maximum" => bound(value, instance, |item, limit| !num_gt(item, limit)),
            "minimum" => bound(value, instance, |item, limit| !num_lt(item, limit)),
            "format" => match (value.as_str(), instance) {
                (Some(format), JsonValue::String(text)) => {
                    format_admits_named(format, text, self.patterns.size_limit())
                }
                (Some(_), _) => true,
                (None, _) => false,
            },
            // Checked with a `then` or an `else` alone
            "if" => {
                if parent.contains_key("then") || parent.contains_key("else") {
                    return None;
                }
                true
            }
            "items" => match (value, instance) {
                (
                    JsonValue::Array(_) | JsonValue::Object(_) | JsonValue::Bool(false),
                    JsonValue::Array(_),
                ) => return None,
                _ => true,
            },
            "maxItems" => count(value, instance.as_array().map(Vec::len), |size, limit| {
                size <= limit
            }),
            "minItems" => count(value, instance.as_array().map(Vec::len), |size, limit| {
                size >= limit
            }),
            "maxProperties" => count(
                value,
                instance.as_object().map(JsonMap::len),
                |size, limit| size <= limit,
            ),
            "minProperties" => count(
                value,
                instance.as_object().map(JsonMap::len),
                |size, limit| size >= limit,
            ),
            "maxLength" => count(value, characters(instance), |size, limit| size <= limit),
            "minLength" => count(value, characters(instance), |size, limit| size >= limit),
            "multipleOf" => match (value.as_f64(), instance) {
                (Some(divisor), JsonValue::Number(item)) => item
                    .as_f64()
                    .is_some_and(|item| is_multiple_of(item, divisor)),
                (Some(_), _) => true,
                (None, _) => false,
            },
            "not" | "$ref" => return None,
            "pattern" => match (value.as_str(), instance) {
                (Some(pattern), JsonValue::String(text)) => self
                    .patterns
                    .converted(pattern)
                    .is_some_and(|regex| regex.is_match(text)),
                (Some(_), _) => true,
                (None, _) => false,
            },
            // Beside an `additionalProperties` that is `false` or a schema, that keyword
            // checks the properties and the pattern properties with its own
            "patternProperties" | "properties" => {
                if stands_for_its_properties(parent) {
                    true
                } else if value.is_object() && instance.is_object() {
                    return None;
                } else {
                    value.is_object()
                }
            }
            "prefixItems" => match (value, instance) {
                (JsonValue::Array(_), JsonValue::Array(_)) => return None,
                (JsonValue::Array(_), _) => true,
                _ => false,
            },
            // A schema for each name; `false` for no property at all; anything else nothing
            "propertyNames" => match (value, instance) {
                (JsonValue::Object(_), JsonValue::Object(_)) => return None,
                (JsonValue::Bool(false), JsonValue::Object(properties)) => properties.is_empty(),
                _ => true,
            },
            "required" => required(value, instance),
            "type" => match value {
                JsonValue::String(name) => is_of_type(name, instance),
                JsonValue::Array(names) => names
                    .iter()
                    .any(|name| name.as_str().is_some_and(|name| is_of_type(name, instance))),
                _ => false,
            },
            "unevaluatedProperties" => {
                if value == &JsonValue::Bool(true) || !instance.is_object() {
                    true
                } else {
                    return None;
                }
            }
            "uniqueItems" => match (value, instance) {
                (JsonValue::Bool(true), JsonValue::Array(items)) => {
                    unique_as_the_meta_schema_check_compared(items)
                }
                _ => true,
            },
            _ => true,
        })
    }

    /// Whether `checked` follows the keyword `keyword` of the object `parent`: decided at
    /// once where it can be ([`Self::keyword_alone`]), and otherwise through the schemas the
    /// keyword holds.
    async fn keyword(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
    ) -> bool {
        if let Some(valid) = self.keyword_alone(parent, keyword, value, checked.value(), mode) {
            return valid;
        }
        // What is left holds schemas, and the value is one they are checked against
        match keyword {
            "$ref" => self.reference(value, base, checked, mode).await,
            "additionalItems" => {
                let (Some(JsonValue::Array(listed)), Some(JsonValue::Array(items))) =
                    (parent.get("items"), checked.given())
                else {
                    return true;
                };
                for (index, item) in items.iter().enumerate().skip(listed.len()) {
                    let held = Held::By("additionalItems");
                    let step = || Step::Index(index);
                    if !self.member(held, value, base, step, item, mode).await {
                        return false;
                    }
                }
                true
            }
            "additionalProperties" => match checked.given().and_then(JsonValue::as_object) {
                Some(object) => {
                    self.additional_properties(parent, value, base, object, mode)
                        .await
                }
                None => true,
            },
            "allOf" => {
                for (index, schema) in value.as_array().into_iter().flatten().enumerate() {
                    let held = Held::Listed("allOf", index);
                    if !self.held(held, schema, base, checked, mode).await {
                        return false;
                    }
                }
                true
            }
            "anyOf" => {
                for schema in value.as_array().into_iter().flatten() {
                    if self.node(schema, base, checked, Mode::Deciding).await {
                        return true;
                    }
                }
                false
            }
            "oneOf" => {
                let mut rest = value.as_array().into_iter().flatten();
                let mut followed = false;
                for schema in rest.by_ref() {
                    if self.node(schema, base, checked, Mode::Deciding).await {
                        followed = true;
                        break;
                    }
                }
                self.followed_a_second.set(false);
                if !followed {
                    return false;
                }
                for schema in rest {
                    if self.node(schema, base, checked, Mode::Deciding).await {
                        self.followed_a_second.set(true);
                        return false;
                    }
                }
                true
            }
            "not" => !self.node(value, base, checked, Mode::Deciding).await,
            "contains" => match checked.given().and_then(JsonValue::as_array) {
                Some(items) => self.contains(parent, value, base, items).await,
                None => true,
            },
            "dependencies" => {
                self.dependent("dependencies", value, base, checked, mode, true)
                    .await
            }
            "dependentSchemas" => {
                self.dependent("dependentSchemas", value, base, checked, mode, false)
                    .await
            }
            "if" => {
                let branch = if self.node(value, base, checked, Mode::Deciding).await {
                    parent.get("then").map(|then| ("then", then))
                } else {
                    parent.get("else").map(|otherwise| ("else", otherwise))
                };
                match branch {
                    Some((branch, schema)) => {
                        self.held(Held::By(branch), schema, base, checked, mode)
                            .await
                    }
                    None => true,
                }
            }
            "items" => {
                let Some(JsonValue::Array(items)) = checked.given() else {
                    return true;
                };
                match value {
                    JsonValue::Array(schemas) => {
                        for (index, (item, schema)) in items.iter().zip(schemas).enumerate() {
                            let held = Held::Listed("items", index);
                            let step = || Step::Index(index);
                            if !self.member(held, schema, base, step, item, mode).await {
                                return false;
                            }
                        }
                        true
                    }
                    _ => {
                        let prefixed = match parent.get("prefixItems") {
                            Some(JsonValue::Array(prefix)) => prefix.len(),
                            _ => 0,
                        };
                        for (index, item) in items.iter().enumerate().skip(prefixed) {
                            let held = Held::By("items");
                            let step = || Step::Index(index);
                            if !self.member(held, value, base, step, item, mode).await {
                                return false;
                            }
                        }
                        true
                    }
                }
            }
            "patternProperties" => match checked.given().and_then(JsonValue::as_object) {
                Some(object) => self.pattern_properties(value, base, object, mode).await,
                None => true,
            },
            "properties" => match checked.given().and_then(JsonValue::as_object) {
                Some(object) => self.properties(value, base, object, mode).await,
                None => true,
            },
            "prefixItems" => {
                let (JsonValue::Array(schemas), Some(JsonValue::Array(items))) =
                    (value, checked.given())
                else {
                    return true;
                };
                for (index, (schema, item)) in schemas.iter().zip(items).enumerate() {
                    let held = Held::Listed("prefixItems", index);
                    let step = || Step::Index(index);
                    if !self.member(held, schema, base, step, item, mode).await {
                        return false;
                    }
                }
                true
            }
            "propertyNames" => {
                let Some(properties) = checked.given().and_then(JsonValue::as_object) else {
                    return true;
                };
                for name in properties.keys() {
                    let made = self.names_made.get();
                    self.names_made.set(made + 1);
                    let name = Checked::Name {
                        made,
                        name: Rc::new(JsonValue::String(name.clone())),
                    };
                    let held = Held::By("propertyNames");
                    if !self.held(held, value, base, &name, mode).await {
                        if self.noting {
                            *self.name_refused.borrow_mut() = Some(name.value().clone());
                        }
                        return false;
                    }
                }
                true
            }
            "unevaluatedProperties" => match checked.given() {
                Some(instance) => {
                    self.unevaluated_properties(parent, value, base, instance, mode)
                        .await
                }
                None => true,
            },
            _ => true,
        }
    }

    /// `$ref`: the value against the schema the reference resolves to, compiled when a value
    /// first reaches it. A reference that resolves to nothing, or to a schema that does not
    /// compile, admits no value.
    async fn reference(
        &self,
        value: &'a JsonValue,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
    ) -> bool {
        let place = (value as *const JsonValue as usize, base);
        let known = self.reached.borrow().get(&place).copied();
        let reached = match known {
            Some(reached) => reached,
            None => {
                let reached = self.reach(value, base);
                self.reached.borrow_mut().insert(place, reached);
                reached
            }
        };
        let Some((scope, target)) = reached else {
            return false;
        };
        // What the value breaks of the schema named is reported where the reference is
        if !self.noting {
            return self.node(target, scope, checked, mode).await;
        }
        let reached = self.schema_path.borrow().len();
        self.within_references.borrow_mut().push(reached);
        let valid = self.node(target, scope, checked, mode).await;
        self.within_references.borrow_mut().pop();
        valid
    }

    /// The schema the reference `value`, made under `base`, resolves to, where it compiles,
    /// with the base URI it is held under.
    fn reach(&self, value: &'a JsonValue, base: usize) -> Option<(usize, &'a JsonValue)> {
        let (url, scope, target) = self.resolved(value, base)?;
        let known = self
            .references
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url.as_str())
            .copied();
        let compiles = match known {
            Some(compiles) => compiles,
            None => {
                let compiles = Compile::new(self.view, self.patterns)
                    .schema(target, &scope)
                    .is_ok();
                self.references
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(url.into(), compiles);
                compiles
            }
        };
        compiles.then(|| (self.base(scope), target))
    }

    /// The schema the reference `value`, made under `base`, resolves to, whether or not it
    /// compiles, with the base URI it is held under: read once for each base URI.
    fn target(&self, value: &'a JsonValue, base: usize) -> Option<(usize, &'a JsonValue)> {
        let place = (value as *const JsonValue as usize, base);
        let known = self.targets.borrow().get(&place).copied();
        match known {
            Some(target) => target,
            None => {
                let target = self
                    .resolved(value, base)
                    .map(|(_, scope, target)| (self.base(scope), target));
                self.targets.borrow_mut().insert(place, target);
                target
            }
        }
    }

    /// The URL of the reference `value`, made under `base`, and the schema it resolves to,
    /// with the base URI that schema is compiled under.
    fn resolved(&self, value: &JsonValue, base: usize) -> Option<(Url, Url, &'a JsonValue)> {
        let reference = value.as_str()?;
        let url = self.bases.borrow().get(base)?.join(reference).ok()?;
        let (scope, target) = self.view.resolve(&url, reference).ok()?;
        Some((url, compilation_base(scope).ok()?, target))
    }

    /// `additionalProperties` other than `true`, with the `properties` and the
    /// `patternProperties` beside it: each property against the schema of its name and the
    /// schemas of the patterns its name matches, and, with neither, against `value`.
    async fn additional_properties(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        object: &'i JsonMap<String, JsonValue>,
        mode: Mode,
    ) -> bool {
        let properties = parent.get("properties").and_then(JsonValue::as_object);
        let patterns = parent
            .get("patternProperties")
            .and_then(JsonValue::as_object);
        // While noting, what a property breaks of its schema comes before a property no
        // schema is written for
        let mut unexpected = false;
        for (name, member) in object {
            let step = || Step::Name(name.clone());
            let mut evaluated = false;
            if let Some(schema) = properties.and_then(|properties| properties.get(name)) {
                evaluated = true;
                let held = Held::Named("properties", name);
                if !self.member(held, schema, base, step, member, mode).await {
                    return false;
                }
            }
            for (pattern, schema) in patterns.into_iter().flatten() {
                if self.names(pattern, name) {
                    evaluated = true;
                    let held = Held::Named("patternProperties", pattern);
                    if !self.member(held, schema, base, step, member, mode).await {
                        return false;
                    }
                }
            }
            if !evaluated {
                // `false` admits no property: it is the keyword the object breaks, not a
                // schema the property does
                if value == &JsonValue::Bool(false) {
                    if !self.notes(mode) {
                        return false;
                    }
                    unexpected = true;
                    continue;
                }
                let held = Held::By("additionalProperties");
                if !self.member(held, value, base, step, member, mode).await {
                    return false;
                }
            }
        }
        !unexpected
    }

    /// Whether the name `pattern` of a `patternProperties` matches the property name `name`.
    fn names(&self, pattern: &str, name: &str) -> bool {
        self.patterns
            .as_written(pattern)
            .is_some_and(|regex| regex.is_match(name))
    }

    async fn properties(
        &self,
        value: &'a JsonValue,
        base: usize,
        object: &'i JsonMap<String, JsonValue>,
        mode: Mode,
    ) -> bool {
        for (name, schema) in value.as_object().into_iter().flatten() {
            if let Some(member) = object.get(name) {
                let held = Held::Named("properties", name);
                let step = || Step::Name(name.clone());
                if !self.member(held, schema, base, step, member, mode).await {
                    return false;
                }
            }
        }
        true
    }

    async fn pattern_properties(
        &self,
        value: &'a JsonValue,
        base: usize,
        object: &'i JsonMap<String, JsonValue>,
        mode: Mode,
    ) -> bool {
        for (pattern, schema) in value.as_object().into_iter().flatten() {
            for (name, member) in object {
                if self.names(pattern, name) {
                    let held = Held::Named("patternProperties", pattern);
                    let step = || Step::Name(name.clone());
                    if !self.member(held, schema, base, step, member, mode).await {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// `contains`, with the `minContains` and `maxContains` beside it: how many items follow
    /// `value`. With neither, or `maxContains` alone, at least one must; `minContains` alone
    /// sets the least; both set the least and the most.
    async fn contains(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        items: &'i [JsonValue],
    ) -> bool {
        let least = parent.get("minContains").and_then(JsonValue::as_u64);
        let most = parent.get("maxContains").and_then(JsonValue::as_u64);
        let enough = least.unwrap_or(1);
        let mut matches = 0_u64;
        for item in items {
            let item = Checked::Given(item);
            if self.node(value, base, &item, Mode::Deciding).await {
                matches += 1;
                match most {
                    Some(most) if matches > most => {
                        self.past_the_most.set(true);
                        return false;
                    }
                    Some(_) => {}
                    // Without a most, enough is all that is counted
                    None if matches >= enough => return true,
                    None => {}
                }
            }
        }
        // Set once every item is checked: an item's own `contains` sets it too
        self.past_the_most.set(false);
        matches >= enough
    }

    /// `dependencies` and `dependentSchemas`: for each property named that the value has,
    /// the schema the value must follow, or, of a `dependencies` (`lists`), the properties a
    /// list requires.
    async fn dependent(
        &self,
        keyword: &'static str,
        value: &'a JsonValue,
        base: usize,
        checked: &Checked<'i>,
        mode: Mode,
        lists: bool,
    ) -> bool {
        let instance = checked.value();
        let Some(object) = instance.as_object() else {
            return true;
        };
        for (name, dependency) in value.as_object().into_iter().flatten() {
            if !object.contains_key(name) {
                continue;
            }
            let follows = match dependency {
                JsonValue::Array(_) if lists => required(dependency, instance),
                _ => {
                    let held = Held::Named(keyword, name);
                    self.held(held, dependency, base, checked, mode).await
                }
            };
            if !follows {
                return false;
            }
        }
        true
    }

    /// `unevaluatedProperties` other than `true`: every property must be evaluated by a
    /// keyword of `parent`, or by `value`, and follow what evaluates it.
    async fn unevaluated_properties(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        value: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        mode: Mode,
    ) -> bool {
        let Some(object) = instance.as_object() else {
            return true;
        };
        let noting = self.notes(mode);
        self.not_final.set(self.not_final.get() + 1);
        let mut valid = true;
        let mut unexpected = Vec::new();
        let mut refused = None;
        for (name, member) in object {
            let evaluated = self
                .evaluated(parent, value, base, instance, name, member, mode)
                .await;
            if evaluated != Some(true) {
                valid = false;
                if !noting {
                    break;
                }
                // For the violation: the first property that breaks what evaluates it, and
                // every property nothing evaluates
                match evaluated {
                    None => unexpected.push(JsonValue::from(name.as_str())),
                    Some(_) => {
                        refused.get_or_insert((name, member));
                    }
                }
            }
        }
        // What that property breaks is what the value breaks first, before the properties
        // nothing evaluates: what evaluates it is read again, to note it
        if let Some((name, member)) = refused.filter(|_| self.violation.borrow().is_none()) {
            let before = self.reporting_a_property.replace(true);
            self.evaluated(parent, value, base, instance, name, member, mode)
                .await;
            self.reporting_a_property.set(before);
        }
        self.not_final.set(self.not_final.get().saturating_sub(1));
        if !valid && noting {
            *self.unexpected.borrow_mut() = unexpected;
        }
        valid
    }

    /// Whether the property `name` of `instance`, holding `member`, follows what evaluates it
    /// in the object `parent`, whose unevaluated properties follow `unevaluated`; `None` when
    /// nothing evaluates it ([`Self::evaluated_within`]). Kept once made, so that the
    /// keywords of an object several others lead to are read for a property once.
    #[allow(clippy::too_many_arguments)]
    async fn evaluated(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        name: &'i str,
        member: &'i JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        if self.cut_short.get().is_some() {
            return Some(false);
        }
        let annotation = Annotation {
            parent: parent as *const JsonMap<String, JsonValue> as usize,
            // `true` and `false` are each one schema wherever they are written: what they
            // make of a property is theirs, not that of the keyword holding them
            unevaluated: match unevaluated {
                JsonValue::Bool(true) => UNEVALUATED_ADMITTED,
                JsonValue::Bool(false) => UNEVALUATED_REFUSED,
                schema => schema as *const JsonValue as usize,
            },
            base,
            instance: instance as *const JsonValue as usize,
            member: member as *const JsonValue as usize,
            mode,
        };
        let row = (annotation.parent, annotation.unevaluated, base);
        let of = Of::Property(annotation.member);
        if self.reporting_a_property.get() {
            return self
                .reported(parent, unevaluated, base, instance, name, member, mode)
                .await;
        }
        let known = self.annotated.borrow().get(&annotation).copied();
        if let Some(evaluated) = known {
            return evaluated;
        }
        match self.past_the_cap.borrow().kept(row, of, mode) {
            NOTHING_EVALUATES => return None,
            DECIDED_AGAINST => return Some(false),
            DECIDED_FOR => return Some(true),
            _ => {}
        }
        let evaluated = self
            .call(Asked::Evaluated {
                parent,
                unevaluated,
                base,
                instance,
                name,
                member,
                mode,
            })
            .await;
        if self.cut_short.get().is_none() {
            if self.kept.get() < MEMO_CAP {
                self.annotated.borrow_mut().insert(annotation, evaluated);
                self.kept.set(self.kept.get() + 1);
            } else {
                let result = match evaluated {
                    None => NOTHING_EVALUATES,
                    Some(false) => DECIDED_AGAINST,
                    Some(true) => DECIDED_FOR,
                };
                self.past_the_cap.borrow_mut().keep(row, of, mode, result);
            }
        }
        evaluated
    }

    /// What evaluates the property `name` of `instance` in the object `parent`, and whether
    /// the property follows it; `None` when nothing does. It is the first of: its schema in
    /// `properties`; the `patternProperties` its name matches; the `if`, then the `then` or
    /// the `else` the value takes; the `dependentSchemas` of the properties the value has, in
    /// the order the schema writes them; the schema a `$ref` resolves to; the `allOf`, then
    /// the `anyOf`, then the `oneOf` ([`Self::evaluated_among`]); `additionalProperties`;
    /// `unevaluated`. Each schema object among those is read the same way for what it
    /// evaluates, with its own `unevaluatedProperties` or else `unevaluated`, and under the
    /// base URI of `parent`.
    /// [`Self::evaluated`] while a property is reported on: read anew, whatever is kept of
    /// it, so that what the property breaks is noted. What it breaks of a schema that does
    /// not come to refuse it is not what the value breaks, and is dropped.
    #[allow(clippy::too_many_arguments)]
    async fn reported(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        name: &'i str,
        member: &'i JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        let noted = self.violation.borrow().is_some();
        let evaluated = self
            .call(Asked::Evaluated {
                parent,
                unevaluated,
                base,
                instance,
                name,
                member,
                mode,
            })
            .await;
        if !noted && evaluated != Some(false) {
            self.violation.borrow_mut().take();
        }
        evaluated
    }

    /// The property `name`, holding `member`, against `schema`, which evaluates it and lies
    /// at `held` in the object whose keywords are read. While the property is reported on,
    /// what it breaks of `schema` is noted as what the value breaks, where the property is.
    async fn evaluates(
        &self,
        held: Held<'_>,
        schema: &'a JsonValue,
        base: usize,
        name: &str,
        member: &'i JsonValue,
        mode: Mode,
    ) -> bool {
        let member = Checked::Given(member);
        if !self.reporting_a_property.replace(false) {
            return self.node(schema, base, &member, mode).await;
        }
        let not_final = self.not_final.replace(0);
        self.path.borrow_mut().push(Step::Name(name.to_string()));
        let valid = self.held(held, schema, base, &member, mode).await;
        self.path.borrow_mut().pop();
        self.not_final.set(not_final);
        self.reporting_a_property.set(true);
        valid
    }

    #[allow(clippy::too_many_arguments)]
    async fn evaluated_within(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        name: &'i str,
        member: &'i JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        let of_instance = Checked::Given(instance);
        if let Some(schema) = parent
            .get("properties")
            .and_then(JsonValue::as_object)
            .and_then(|properties| properties.get(name))
        {
            let held = Held::Named("properties", name);
            return Some(self.evaluates(held, schema, base, name, member, mode).await);
        }
        if let Some(patterns) = parent
            .get("patternProperties")
            .and_then(JsonValue::as_object)
        {
            let mut matched = false;
            let mut valid = true;
            for (pattern, schema) in patterns {
                if self.names(pattern, name) {
                    matched = true;
                    let held = Held::Named("patternProperties", pattern);
                    valid = self.evaluates(held, schema, base, name, member, mode).await && valid;
                }
            }
            if matched {
                return Some(valid);
            }
        }
        if let Some(condition) = parent.get("if") {
            let mut evaluated = match condition.as_object() {
                Some(schema) => {
                    let unevaluated = of_unevaluated(schema, unevaluated);
                    let steps = self.descend(Held::By("if"));
                    let evaluated = self
                        .evaluated(schema, unevaluated, base, instance, name, member, mode)
                        .await;
                    self.ascend(steps);
                    evaluated
                }
                None => None,
            };
            if evaluated.is_none() {
                let branch = if self.node(condition, base, &of_instance, mode).await {
                    "then"
                } else {
                    "else"
                };
                if let Some(schema) = parent.get(branch).and_then(JsonValue::as_object) {
                    let unevaluated = of_unevaluated(schema, unevaluated);
                    let steps = self.descend(Held::By(branch));
                    evaluated = self
                        .evaluated(schema, unevaluated, base, instance, name, member, mode)
                        .await;
                    self.ascend(steps);
                }
            }
            if evaluated.is_some() {
                return evaluated;
            }
        }
        if let Some(dependent) = parent
            .get("dependentSchemas")
            .and_then(JsonValue::as_object)
        {
            let object = instance.as_object();
            // In the order the schema writes them: the first that evaluates the property
            for (dependency, schema) in dependent {
                if !object.is_some_and(|object| object.contains_key(dependency)) {
                    continue;
                }
                if let Some(schema) = schema.as_object() {
                    let unevaluated = of_unevaluated(schema, unevaluated);
                    let steps = self.descend(Held::Named("dependentSchemas", dependency));
                    let evaluated = self
                        .evaluated(schema, unevaluated, base, instance, name, member, mode)
                        .await;
                    self.ascend(steps);
                    if evaluated.is_some() {
                        return evaluated;
                    }
                }
            }
        }
        if let Some(reference) = parent.get("$ref") {
            if let Some((scope, target)) = self.target(reference, base) {
                if let Some(schema) = target.as_object() {
                    let unevaluated = of_unevaluated(schema, unevaluated);
                    let steps = self.descend(Held::By("$ref"));
                    let evaluated = self
                        .evaluated(schema, unevaluated, scope, instance, name, member, mode)
                        .await;
                    self.ascend(steps);
                    if evaluated.is_some() {
                        return evaluated;
                    }
                }
            }
        }
        for combinator in [Combinator::All, Combinator::Any, Combinator::One] {
            if let Some(JsonValue::Array(schemas)) = parent.get(combinator.keyword()) {
                let noted = self.violation.borrow().is_some();
                let evaluated = self
                    .evaluated_among(
                        combinator,
                        schemas,
                        unevaluated,
                        base,
                        instance,
                        name,
                        member,
                        mode,
                    )
                    .await;
                // What the property broke of schemas that do not come to refuse it
                if !noted && evaluated != Some(false) && self.reporting_a_property.get() {
                    self.violation.borrow_mut().take();
                }
                if evaluated.is_some() {
                    return evaluated;
                }
            }
        }
        match parent.get("additionalProperties") {
            Some(JsonValue::Bool(true)) => return Some(true),
            Some(JsonValue::Bool(false)) | None => {}
            Some(schema) => {
                let held = Held::By("additionalProperties");
                return Some(self.evaluates(held, schema, base, name, member, mode).await);
            }
        }
        match unevaluated {
            JsonValue::Bool(true) => Some(true),
            JsonValue::Bool(false) => None,
            schema => {
                let held = Held::By("unevaluatedProperties");
                Some(self.evaluates(held, schema, base, name, member, mode).await)
            }
        }
    }

    /// What the schema objects of an `allOf`, `anyOf` or `oneOf` make of a property, each
    /// read for what it evaluates and for whether the whole value follows it:
    /// - `allOf`, when the value follows every one: where the value is decided, whether one
    ///   of them evaluates the property and it follows that; where it is reported on, whether
    ///   it follows all that evaluate it, or nothing when none does. Nothing when the value
    ///   breaks one.
    /// - `anyOf`: evaluated and followed when the value follows one that evaluates the
    ///   property and the property follows it.
    /// - `oneOf`: what the one the value follows makes of the property; nothing once the value
    ///   follows a second after one that evaluates it.
    #[allow(clippy::too_many_arguments)]
    async fn evaluated_among(
        &self,
        combinator: Combinator,
        schemas: &'a [JsonValue],
        unevaluated: &'a JsonValue,
        base: usize,
        instance: &'i JsonValue,
        name: &'i str,
        member: &'i JsonValue,
        mode: Mode,
    ) -> Option<bool> {
        let checked = Checked::Given(instance);
        // Of an `allOf`: what each makes of the property, and whether the value follows it
        let mut all: Vec<(Option<bool>, bool)> = Vec::new();
        // Of a `oneOf`: what the one the value follows makes of the property
        let mut one = None;
        // While a property is reported on, with nothing noted yet: what it broke of the
        // schema whose reading of it is the one these schemas make of it
        let reporting = self.reporting_a_property.get() && self.violation.borrow().is_none();
        let mut broken = None;
        for (index, schema) in schemas.iter().enumerate() {
            let Some(object) = schema.as_object() else {
                continue;
            };
            let unevaluated = of_unevaluated(object, unevaluated);
            let steps = self.descend(Held::Listed(combinator.keyword(), index));
            let property = self
                .evaluated(object, unevaluated, base, instance, name, member, mode)
                .await;
            self.ascend(steps);
            // What the property broke of this schema, should it be the one that counts
            let broken_here = match reporting {
                true => self.violation.borrow_mut().take(),
                false => None,
            };
            let follows = self.node(schema, base, &checked, mode).await;
            match combinator {
                Combinator::All => {
                    if property == Some(false) && broken.is_none() {
                        broken = broken_here;
                    }
                    all.push((property, follows));
                }
                Combinator::One => {
                    if follows {
                        if one.is_some() {
                            return None;
                        }
                        one = property;
                        broken = broken_here;
                    }
                }
                Combinator::Any => {
                    if (property, follows) == (Some(true), true) {
                        return Some(true);
                    }
                }
            }
        }
        let evaluated = match combinator {
            Combinator::All => {
                if !all.iter().all(|(_, follows)| *follows) {
                    return None;
                }
                match mode {
                    Mode::Deciding => Some(all.iter().any(|(property, _)| *property == Some(true))),
                    Mode::Reporting => all
                        .iter()
                        .filter_map(|(property, _)| *property)
                        .reduce(|all, property| all && property),
                }
            }
            Combinator::One => one,
            Combinator::Any => None,
        };
        if evaluated == Some(false) && broken.is_some() {
            *self.violation.borrow_mut() = broken;
        }
        evaluated
    }
}

#[derive(Clone, Copy)]
enum Combinator {
    All,
    Any,
    One,
}

impl Combinator {
    fn keyword(self) -> &'static str {
        match self {
            Combinator::All => "allOf",
            Combinator::Any => "anyOf",
            Combinator::One => "oneOf",
        }
    }
}

impl<'v, 'a, 'i> Run<'v, 'a, 'i> {
    /// What `instance` breaks of the keyword `keyword` of `parent`, which it does not follow:
    /// the keyword, what it allows and the words, as the validator reported each.
    fn broken(
        &self,
        parent: &'a JsonMap<String, JsonValue>,
        keyword: &str,
        value: &'a JsonValue,
        base: usize,
        instance: &JsonValue,
    ) -> Violation {
        let generic = || {
            Violation::new(
                keyword,
                format!("{instance} does not follow \"{keyword}\": {value}"),
            )
        };
        let limited = |more: bool, of: &str, one: &str, many: &str| match value.as_u64() {
            Some(limit) => Violation::new(
                keyword,
                format!(
                    "{instance} {} than {limit} {of}{}",
                    if more { "has more" } else { "has less" },
                    if limit == 1 { one } else { many }
                ),
            )
            .with(keyword, JsonValue::from(limit)),
            None => generic(),
        };
        let violation = match keyword {
            "required" => first_missing(value, instance)
                .map(Violation::missing)
                .unwrap_or_else(generic),
            "dependentRequired" | "dependencies" => value
                .as_object()
                .zip(instance.as_object())
                .and_then(|(dependencies, object)| {
                    dependencies
                        .iter()
                        .filter(|(name, _)| object.contains_key(name.as_str()))
                        .find_map(|(_, names)| first_missing(names, instance))
                })
                .map(Violation::missing)
                .unwrap_or_else(generic),
            // With no `properties` and no `patternProperties` beside it, `false` is a schema
            // the first property does not follow
            "additionalProperties"
                if value == &JsonValue::Bool(false)
                    && !parent.contains_key("properties")
                    && !parent.contains_key("patternProperties") =>
            {
                let first = instance
                    .as_object()
                    .and_then(|object| object.values().next())
                    .unwrap_or(instance);
                Violation::new(
                    "falseSchema",
                    format!("False schema does not allow {first}"),
                )
            }
            "additionalProperties" if value == &JsonValue::Bool(false) => {
                let properties = parent.get("properties").and_then(JsonValue::as_object);
                let patterns = parent
                    .get("patternProperties")
                    .and_then(JsonValue::as_object);
                let unexpected: Vec<JsonValue> = instance
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, _)| name)
                    .filter(|name| {
                        !properties.is_some_and(|properties| properties.contains_key(*name))
                            && !patterns
                                .into_iter()
                                .flatten()
                                .any(|(pattern, _)| self.names(pattern, name))
                    })
                    .map(|name| JsonValue::from(name.as_str()))
                    .collect();
                Violation::new(
                    keyword,
                    format!(
                        "Additional properties are not allowed ({})",
                        unexpected_listed(&unexpected)
                    ),
                )
                .with("additionalProperties", JsonValue::Array(unexpected))
            }
            "additionalItems" => match (parent.get("items"), instance.as_array()) {
                (Some(JsonValue::Array(listed)), Some(items)) => {
                    let extras: Vec<String> = items
                        .iter()
                        .skip(listed.len())
                        .map(ToString::to_string)
                        .collect();
                    Violation::new(
                        keyword,
                        format!(
                            "Additional items are not allowed ({} {} unexpected)",
                            extras.join(", "),
                            if extras.len() == 1 { "was" } else { "were" }
                        ),
                    )
                    .with("maxItems", JsonValue::from(listed.len()))
                }
                // Beside `items: false`, a schema no value follows
                _ => Violation::new(
                    "falseSchema",
                    format!("False schema does not allow {instance}"),
                ),
            },
            "anyOf" => Violation::new(
                keyword,
                format!(
                    "{instance} is not valid under any of the schemas listed in the 'anyOf' \
                     keyword"
                ),
            ),
            "oneOf" => {
                if self.followed_a_second.get() {
                    Violation::new(
                        "oneOfMultipleValid",
                        format!(
                            "{instance} is valid under more than one of the schemas listed in \
                             the 'oneOf' keyword"
                        ),
                    )
                } else {
                    Violation::new(
                        "oneOfNotValid",
                        format!(
                            "{instance} is not valid under any of the schemas listed in the \
                             'oneOf' keyword"
                        ),
                    )
                }
            }
            "not" => Violation::new(keyword, format!("{value} is not allowed for {instance}"))
                .with("not", value.clone()),
            "contains" => {
                let violation = Violation::new(
                    keyword,
                    format!("None of {instance} are valid under the given schema"),
                );
                // Reported at the bound beside it that is broken, where it has one
                let least = parent.get("minContains").and_then(JsonValue::as_u64);
                let most = parent.get("maxContains").and_then(JsonValue::as_u64);
                let bound = match (least, most) {
                    (None, None) => "contains",
                    (Some(_), None) => "minContains",
                    (None, Some(_)) => "maxContains",
                    (Some(_), Some(_)) if self.past_the_most.get() => "maxContains",
                    (Some(_), Some(_)) => "minContains",
                };
                return self.placed(violation, Some(bound));
            }
            "const" => Violation::new(keyword, format!("{value} was expected"))
                .with("allowedValue", value.clone()),
            "enum" => Violation::new(keyword, format!("{instance} is not one of {value}"))
                .with("enum", value.clone()),
            "maximum" => Violation::new(
                keyword,
                format!("{instance} is greater than the maximum of {value}"),
            )
            .with(keyword, value.clone()),
            "minimum" => Violation::new(
                keyword,
                format!("{instance} is less than the minimum of {value}"),
            )
            .with(keyword, value.clone()),
            "exclusiveMaximum" => Violation::new(
                keyword,
                format!("{instance} is greater than or equal to the maximum of {value}"),
            )
            .with(keyword, value.clone()),
            "exclusiveMinimum" => Violation::new(
                keyword,
                format!("{instance} is less than or equal to the minimum of {value}"),
            )
            .with(keyword, value.clone()),
            "multipleOf" => match value.as_f64() {
                Some(divisor) => Violation::new(
                    keyword,
                    format!("{instance} is not a multiple of {divisor}"),
                )
                .with(keyword, JsonValue::from(divisor)),
                None => generic(),
            },
            "maxLength" | "minLength" => match value.as_u64() {
                Some(limit) => Violation::new(
                    keyword,
                    format!(
                        "{instance} is {} than {limit} character{}",
                        if keyword == "maxLength" {
                            "longer"
                        } else {
                            "shorter"
                        },
                        if limit == 1 { "" } else { "s" }
                    ),
                )
                .with(keyword, JsonValue::from(limit)),
                None => generic(),
            },
            "maxItems" => limited(true, "item", "", "s"),
            "minItems" => limited(false, "item", "", "s"),
            "maxProperties" => limited(true, "propert", "y", "ies"),
            "minProperties" => limited(false, "propert", "y", "ies"),
            "pattern" => match value.as_str() {
                Some(pattern) => {
                    Violation::new(keyword, format!("{instance} does not match \"{pattern}\""))
                        .with(keyword, value.clone())
                }
                None => generic(),
            },
            "format" => match value.as_str() {
                Some(format) => {
                    Violation::new(keyword, format!("{instance} is not a \"{format}\""))
                        .with(keyword, value.clone())
                }
                None => generic(),
            },
            "type" => {
                let names: Vec<&str> = match value {
                    JsonValue::Array(names) => names.iter().filter_map(JsonValue::as_str).collect(),
                    name => name.as_str().into_iter().collect(),
                };
                match (value, names.as_slice()) {
                    // One type, named alone or alone in a list
                    (JsonValue::String(_), [name]) | (JsonValue::Array(_), [name])
                        if value.as_array().is_none_or(|listed| listed.len() == 1) =>
                    {
                        Violation::new(keyword, format!("{instance} is not of type \"{name}\""))
                            .with(keyword, JsonValue::from(*name))
                    }
                    _ => {
                        let listed: Vec<&str> = JSON_TYPES
                            .into_iter()
                            .filter(|known| names.contains(known))
                            .collect();
                        Violation::new(
                            keyword,
                            format!(
                                "{instance} is not of types {}",
                                listed
                                    .iter()
                                    .map(|name| format!("\"{name}\""))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        )
                        .with(keyword, JsonValue::from(listed))
                    }
                }
            }
            "uniqueItems" => Violation::new(keyword, format!("{instance} has non-unique elements")),
            "unevaluatedProperties" => {
                let unexpected = std::mem::take(&mut *self.unexpected.borrow_mut());
                let violation = Violation::new(
                    keyword,
                    format!(
                        "Unevaluated properties are not allowed ({})",
                        unexpected_listed(&unexpected)
                    ),
                )
                .with("unexpected", JsonValue::Array(unexpected));
                // Reported at the object holding the keyword
                return self.placed(violation, None);
            }
            // `false` for no property at all
            "propertyNames" => Violation::new(
                "falseSchema",
                format!("False schema does not allow {instance}"),
            ),
            // Reported where the value is, or the item, and nowhere in the schema
            "byteArray" => {
                let mut violation = match instance.as_array() {
                    None => Violation::new("type", format!("{instance} is not of type \"array\""))
                        .with("type", JsonValue::from("array")),
                    Some(items) => {
                        let broken = items
                            .iter()
                            .enumerate()
                            .find(|(_, item)| !item.as_u64().is_some_and(|byte| byte <= 255));
                        match broken {
                            Some((index, item)) => {
                                self.path.borrow_mut().push(Step::Index(index));
                                let violation = if item.is_u64() {
                                    Violation::new(
                                        "maximum",
                                        format!("{item} is greater than the maximum of 255"),
                                    )
                                    .with("maximum", JsonValue::from(255))
                                } else {
                                    Violation::new(
                                        "type",
                                        format!("{item} is not of type \"integer\""),
                                    )
                                    .with("type", JsonValue::from("integer"))
                                };
                                let mut violation = self.placed(violation, None);
                                self.path.borrow_mut().pop();
                                violation.schema_path = self.at_the_reference();
                                return violation;
                            }
                            None => generic(),
                        }
                    }
                };
                violation.instance_path = pointer(&self.path.borrow());
                violation.schema_path = self.at_the_reference();
                return violation;
            }
            // A reference that names no schema, or one that does not compile: reported
            // nowhere in the value, and in the schema at the reference the check is within
            "$ref" => {
                let url = value
                    .as_str()
                    .zip(self.bases.borrow().get(base).cloned())
                    .and_then(|(reference, base)| Some((reference, base.join(reference).ok()?)));
                let mut violation = match url {
                    None => generic(),
                    Some((reference, url)) => match self.view.resolve(&url, reference) {
                        Ok((scope, target)) => {
                            let compiled = compilation_base(scope).and_then(|scope| {
                                Compile::new(self.view, self.patterns).schema(target, &scope)
                            });
                            match compiled {
                                Err(refusal) => {
                                    let mut violation =
                                        Violation::new(refusal.keyword, refusal.message);
                                    violation.of_a_schema = true;
                                    violation
                                }
                                Ok(()) => generic(),
                            }
                        }
                        Err(refusal) if refusal.keyword == "invalidReference" => {
                            Violation::new(refusal.keyword, format!("Invalid reference: {url}"))
                                .with("invalidReference", JsonValue::from(url.as_str()))
                        }
                        Err(refusal) if refusal.keyword == "resolver" => {
                            let mut document = url;
                            document.set_fragment(None);
                            let cause = match document.scheme() {
                                "http" | "https" => {
                                    "`resolve-http` feature or a custom resolver is required to \
                                     resolve external schemas via HTTP"
                                        .to_string()
                                }
                                "file" => "`resolve-file` feature or a custom resolver is \
                                           required to resolve external schemas via files"
                                    .to_string(),
                                "json-schema" => "cannot resolve relative external schema \
                                                  without root schema ID"
                                    .to_string(),
                                scheme => format!("unknown scheme {scheme}"),
                            };
                            Violation::new(
                                refusal.keyword,
                                format!("failed to resolve {document}: {cause}"),
                            )
                            .with("url", JsonValue::from(document.as_str()))
                        }
                        Err(refusal) => {
                            let mut violation = Violation::new(refusal.keyword, refusal.message);
                            violation.of_a_schema = true;
                            violation
                        }
                    },
                };
                violation.schema_path = self.at_the_reference();
                return violation;
            }
            _ => generic(),
        };
        self.placed(violation, Some(keyword))
    }
}

/// The names `unexpected` as a violation lists them: each in quotes, and whether one or more.
fn unexpected_listed(unexpected: &[JsonValue]) -> String {
    format!(
        "{} {} unexpected",
        unexpected
            .iter()
            .filter_map(JsonValue::as_str)
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", "),
        if unexpected.len() == 1 { "was" } else { "were" }
    )
}

/// What a schema object hands the decision of a value over to.
enum HandedOver<'a> {
    Nothing,
    /// The one schema of its `allOf`.
    To(&'a JsonValue),
    /// Its `then` or its `else`, by what its `if` decides; a value it has neither for
    /// follows it.
    ByCondition {
        condition: &'a JsonValue,
        then: Option<&'a JsonValue>,
        otherwise: Option<&'a JsonValue>,
    },
}

/// What the schema object `map` hands the decision of a value over to: the validator of
/// protocol versions 1 to 14 decided a value against a schema of one keyword by that
/// keyword alone, and an `allOf` of one schema, and an `if` once it came to its `then` or
/// its `else`, by what the schema held decides, with nothing left to do after it. So where
/// those are the only keyword of `map` it built anything for, and `map` names no base URI,
/// the value is decided against the schema held in the place of `map`.
fn handed_over(map: &JsonMap<String, JsonValue>) -> HandedOver<'_> {
    if !map.contains_key("allOf") && !map.contains_key("if") {
        return HandedOver::Nothing;
    }
    let mut only = None;
    for (keyword, value) in map {
        if keyword == "$id" {
            return HandedOver::Nothing;
        }
        if builds_nothing(map, keyword, value) {
            continue;
        }
        if only.is_some() {
            return HandedOver::Nothing;
        }
        only = Some((keyword.as_str(), value));
    }
    match only {
        Some(("allOf", JsonValue::Array(schemas))) => match schemas.as_slice() {
            [held] => HandedOver::To(held),
            _ => HandedOver::Nothing,
        },
        Some(("if", condition)) => HandedOver::ByCondition {
            condition,
            then: map.get("then"),
            otherwise: map.get("else"),
        },
        _ => HandedOver::Nothing,
    }
}

/// Whether the keyword `keyword` of the schema object `parent`, holding `value`, is one no
/// value can break: one that is no keyword of draft 2020-12 as that validator built it, or
/// one whose value, or the keywords beside it, leave it nothing to check
/// ([`Run::keyword_alone`] admits every value for it).
fn builds_nothing(parent: &JsonMap<String, JsonValue>, keyword: &str, value: &JsonValue) -> bool {
    match keyword {
        "if" => !parent.contains_key("then") && !parent.contains_key("else"),
        "additionalItems" => !matches!(
            parent.get("items"),
            Some(JsonValue::Array(_) | JsonValue::Bool(false))
        ),
        "additionalProperties" | "unevaluatedProperties" => value == &JsonValue::Bool(true),
        "uniqueItems" => value != &JsonValue::Bool(true),
        "items" => !matches!(
            value,
            JsonValue::Array(_) | JsonValue::Object(_) | JsonValue::Bool(false)
        ),
        "propertyNames" => !matches!(value, JsonValue::Object(_) | JsonValue::Bool(false)),
        "properties" | "patternProperties" => stands_for_its_properties(parent),
        "$ref" | "allOf" | "anyOf" | "byteArray" | "const" | "contains" | "dependencies"
        | "dependentRequired" | "dependentSchemas" | "enum" | "exclusiveMaximum"
        | "exclusiveMinimum" | "format" | "maxItems" | "maxLength" | "maxProperties"
        | "maximum" | "minItems" | "minLength" | "minProperties" | "minimum" | "multipleOf"
        | "not" | "oneOf" | "pattern" | "prefixItems" | "required" | "type" => false,
        _ => true,
    }
}

/// Whether a schema's keyword `keyword` can hold a schema a value is checked against: a
/// schema with none of these, and no `$id` to read its base URI from, is decided without
/// checking another ([`Run::keyword_alone`] decides each of its keywords).
fn holds_schemas(keyword: &str) -> bool {
    matches!(
        keyword,
        "$ref"
            | "additionalItems"
            | "additionalProperties"
            | "allOf"
            | "anyOf"
            | "contains"
            | "dependencies"
            | "dependentSchemas"
            | "if"
            | "items"
            | "not"
            | "oneOf"
            | "patternProperties"
            | "prefixItems"
            | "properties"
            | "propertyNames"
            | "unevaluatedProperties"
    )
}

/// The first name of the list `names` that `instance`, an object, has no property of.
fn first_missing<'n>(names: &'n JsonValue, instance: &JsonValue) -> Option<&'n str> {
    let object = instance.as_object()?;
    names
        .as_array()?
        .iter()
        .filter_map(JsonValue::as_str)
        .find(|name| !object.contains_key(*name))
}

/// A name as a segment of a JSON pointer.
fn escaped(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// The JSON pointer of the place `steps` lead to.
fn pointer(steps: &[Step]) -> String {
    let mut pointer = String::new();
    for step in steps {
        pointer.push('/');
        match step {
            Step::Name(name) => pointer.push_str(&escaped(name)),
            Step::Index(index) => pointer.push_str(&index.to_string()),
        }
    }
    pointer
}

/// `byteArray` where the value is reported on: a list of unsigned integers up to 255.
fn is_byte_array(instance: &JsonValue) -> bool {
    instance.as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| item.as_u64().is_some_and(|byte| byte <= u64::from(u8::MAX)))
    })
}

/// `const`: a number within `f64::EPSILON` of a number, as floats; any other value equal to
/// its like ([`equal_json`]).
fn const_admits(constant: &JsonValue, instance: &JsonValue) -> bool {
    match (constant, instance) {
        (JsonValue::Number(constant), JsonValue::Number(item)) => {
            match (constant.as_f64(), item.as_f64()) {
                (Some(constant), Some(item)) => (constant - item).abs() < f64::EPSILON,
                _ => false,
            }
        }
        (JsonValue::Number(_), _) => false,
        _ => equal_json(constant, instance),
    }
}

/// A numeric bound: a number is held to `limit` by `holds`; any other value passes.
fn bound(limit: &JsonValue, instance: &JsonValue, holds: impl Fn(Num, Num) -> bool) -> bool {
    match (limit, instance) {
        (JsonValue::Number(limit), JsonValue::Number(item)) => {
            holds(Num::of_json(item), Num::of_json(limit))
        }
        (JsonValue::Number(_), _) => true,
        _ => false,
    }
}

/// A count keyword: the size of a value that has one is held to the unsigned `limit` by
/// `holds`; a value without one passes.
fn count(limit: &JsonValue, size: Option<usize>, holds: impl Fn(u64, u64) -> bool) -> bool {
    match (limit.as_u64(), size) {
        (Some(limit), Some(size)) => holds(size as u64, limit),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The number of characters of a string.
fn characters(instance: &JsonValue) -> Option<usize> {
    instance.as_str().map(|text| text.chars().count())
}

/// `required`, or a list of a `dependencies` or a `dependentRequired`: an object has each
/// property named; any other value passes.
fn required(names: &JsonValue, instance: &JsonValue) -> bool {
    let Some(names) = names.as_array() else {
        return false;
    };
    let Some(object) = instance.as_object() else {
        return true;
    };
    names
        .iter()
        .all(|name| name.as_str().is_some_and(|name| object.contains_key(name)))
}

/// Whether `instance` is of the JSON type `name`: a number is an integer when it reads as
/// one or as a float with no fractional part.
fn is_of_type(name: &str, instance: &JsonValue) -> bool {
    match (name, instance) {
        ("array", JsonValue::Array(_))
        | ("boolean", JsonValue::Bool(_))
        | ("null", JsonValue::Null)
        | ("number", JsonValue::Number(_))
        | ("object", JsonValue::Object(_))
        | ("string", JsonValue::String(_)) => true,
        ("integer", JsonValue::Number(number)) => {
            number.is_u64()
                || number.is_i64()
                || number.as_f64().is_some_and(|number| number.fract() == 0.)
        }
        _ => false,
    }
}

/// Whether `text` follows the format `format`, one of those a schema may name. A `regex` is a
/// pattern that compiles under `size_limit`, as the validator compiled one.
fn format_admits_named(format: &str, text: &str, size_limit: Option<usize>) -> bool {
    let format = match format {
        "date" => ValidatorFormat::Date,
        "date-time" => ValidatorFormat::DateTime,
        "email" => ValidatorFormat::Email,
        "hostname" => ValidatorFormat::Hostname,
        "idn-email" => ValidatorFormat::IdnEmail,
        "ipv4" => ValidatorFormat::Ipv4,
        "ipv6" => ValidatorFormat::Ipv6,
        "regex" => return validator_regex_within(text, size_limit).is_some(),
        "time" => ValidatorFormat::Time,
        "uri" => ValidatorFormat::Uri,
        // No other format compiles
        _ => return false,
    };
    format_admits(format, text)
}

#[cfg(test)]
mod past_the_cap {
    use super::{Mode, Of, PastTheCap, CHUNK_CAP, CHUNK_VALUES};

    /// What a test keeps for a row, a value and a way: one of the three results.
    fn result(row: usize, value: usize, mode: Mode) -> u8 {
        let way = usize::from(mode == Mode::Deciding);
        ((row * 7 + value * 3 + way) % 3) as u8 + 1
    }

    #[test]
    fn should_keep_each_result_apart_by_row_value_kind_and_way() {
        let mut table = PastTheCap::default();
        let rows = [(8, 0, 0), (8, 0, 1), (8, 1, 0), (16, 0, 0)];
        let values = 3 * CHUNK_VALUES + 5;
        let kinds = [Of::Value as fn(usize) -> Of, Of::Property];
        // Nothing is kept before it is
        assert_eq!(table.kept(rows[0], Of::Value(0), Mode::Reporting), 0);
        for (number, row) in rows.iter().enumerate() {
            // A row holds values, or properties
            let kind = kinds[number % 2];
            for value in (0..values).rev() {
                for mode in [Mode::Reporting, Mode::Deciding] {
                    table.keep(*row, kind(value * 8), mode, result(number, value, mode));
                }
            }
        }
        assert_eq!(table.kept, rows.len() * values * 2);
        for (number, row) in rows.iter().enumerate() {
            let (kind, other) = (kinds[number % 2], kinds[(number + 1) % 2]);
            for value in 0..values {
                for mode in [Mode::Reporting, Mode::Deciding] {
                    assert_eq!(
                        table.kept(*row, kind(value * 8), mode),
                        result(number, value, mode)
                    );
                }
            }
            // A value never held to the row, and a number of the other kind
            assert_eq!(table.kept(*row, kind(values * 8), Mode::Reporting), 0);
            assert_eq!(table.kept(*row, other(usize::MAX), Mode::Deciding), 0);
        }
        // A result kept again takes the place of the first
        table.keep(rows[0], Of::Value(0), Mode::Reporting, 3);
        table.keep(rows[0], Of::Value(0), Mode::Reporting, 2);
        assert_eq!(table.kept(rows[0], Of::Value(0), Mode::Reporting), 2);
        assert_eq!(table.kept, rows.len() * values * 2);
    }

    #[test]
    fn should_keep_no_more_chunks_than_the_cap_and_go_on_reading_those_kept() {
        let mut table = PastTheCap::default();
        for row in 0..CHUNK_CAP + 100 {
            table.keep((row, 0, 0), Of::Value(8), Mode::Deciding, 3);
        }
        assert_eq!(table.chunks.len(), CHUNK_CAP);
        assert_eq!(table.rows.len(), CHUNK_CAP);
        assert_eq!(table.kept((0, 0, 0), Of::Value(8), Mode::Deciding), 3);
        assert_eq!(
            table.kept((CHUNK_CAP + 1, 0, 0), Of::Value(8), Mode::Deciding),
            0
        );
        // A row with a chunk keeps what lies in it, and nothing past it
        table.keep((0, 0, 0), Of::Value(16), Mode::Reporting, 2);
        assert_eq!(table.kept((0, 0, 0), Of::Value(16), Mode::Reporting), 2);
        for value in 0..2 * CHUNK_VALUES {
            table.keep((1, 0, 0), Of::Value(1_000 + value * 8), Mode::Reporting, 3);
        }
        assert_eq!(table.chunks.len(), CHUNK_CAP);
        assert_eq!(table.kept((1, 0, 0), Of::Value(1_000), Mode::Reporting), 3);
        let past = 1_000 + (2 * CHUNK_VALUES - 1) * 8;
        assert_eq!(table.kept((1, 0, 0), Of::Value(past), Mode::Reporting), 0);
    }
}
