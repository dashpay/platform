//! Whether the depth, `$ref` cycle and reference walk accepts each document type of a contract,
//! answered with the contract's definitions read once for them all.
//!
//! The walk (`walk_written_v2`) judges one document type in the schema it is registered in: its
//! own, with the contract's definitions as `$defs`. It enters every map and list of that
//! schema, so it reads the definitions whole for each document type, and a contract costs it
//! the number of its document types times the size of its definitions. A reader of bytes
//! nothing vouches for yet runs the walk before it builds anything, on a contract anyone may
//! have written.
//!
//! [`SharedDefinitions`] answers the same question, accepted or not, from what the walk comes
//! to. The walk enters every map and list of the schema once where it stands. A `$ref` holding
//! a text must be a pointer that reaches a value; where that value is a map or a list the walk
//! notes its place, refuses a place it noted before, and enters the value again, one level
//! below the map holding the `$ref`. So the walk accepts a schema exactly when:
//!
//! 1. no map or list stands deeper than the maximum depth;
//! 2. every `$ref` holding a text is a pointer that reaches a value;
//! 3. no two of them reach the same map or list;
//! 4. none that reaches a map or a list stands within a map or list one of them reaches: the
//!    walk would come to it a second time there, and refuse the place it noted the first time;
//! 5. the map holding one of them, and the map or list it reaches with what that holds, are no
//!    deeper together than the maximum depth. By 4 nothing is entered from within a map or
//!    list entered again, so its own height is all it adds.
//!
//! Each condition is about places in the schema, and the places of the definitions are the same
//! for every document type: they are read once, and a document type adds its own. What a
//! definition's `$ref` reaches outside the definitions is the document type's own too, and is
//! looked up in each.
//!
//! A document type this does not accept is given to the walk, which is the rule and gives the
//! error. So the two can differ only on a document type this accepts and the walk refuses, and
//! the tests hold them to each other on every definition of the corpus and on generated schemas.
//!
//! What it costs: the definitions are read once and each document type once. A `$ref` is
//! followed as the walk follows one, a segment at a time through the names of the map it
//! stands in, and one into the definitions is followed once however many document types hold
//! it. What the definitions refer to outside them is looked up in each document type; an
//! accepted document type has a value for each, so that is no more than the document type
//! holds, and the first that lacks one ends the contract's walk.

use super::definitions::{follow_written_pointer, is_nested, REF};
use crate::data_contract::document_type::definition::v0::written::{Written, WrittenShape};
use crate::data_contract::document_type::schema::{json_pointer_of, unescape};
use crate::data_contract::serialized_version::property_names::DEFINITIONS;
use std::collections::{BTreeMap, BTreeSet};

/// The maps and lists of a written value, each known by the order the value is read in: one
/// comes before everything it holds, and what it holds comes before whatever follows it.
struct Containers<'a> {
    /// The map or list holding each, itself for the first.
    parent: Vec<usize>,
    /// How deep each stands in the schema, the schema itself at 1.
    level: Vec<usize>,
    /// How many maps and lists the longest way down from each passes, itself counted.
    height: Vec<usize>,
    /// The last map or list each holds, itself where it holds none.
    last_within: Vec<usize>,
    /// Each map or list held, by its holder and its place among the holder's entries.
    held: Vec<(usize, usize, usize)>,
    /// How many entries each has, those holding no other value counted.
    entries: Vec<usize>,
    /// Each `$ref` holding a text, with the map it is an entry of.
    references: Vec<(usize, &'a str)>,
}

/// A map or a list yet to be read.
struct ToRead<'a> {
    value: Written<'a>,
    /// The map or list holding it, and its place among that one's entries.
    holder: Option<(usize, usize)>,
    /// How deep it stands.
    level: usize,
}

impl<'a> Containers<'a> {
    /// The maps and lists of `top`, which stands at `top_level`. `None` where `top` is neither,
    /// or one of them stands deeper than `max_level`.
    fn read(top: Written<'a>, top_level: usize, max_level: usize) -> Option<Self> {
        let mut containers = Containers {
            parent: Vec::new(),
            level: Vec::new(),
            height: Vec::new(),
            last_within: Vec::new(),
            held: Vec::new(),
            entries: Vec::new(),
            references: Vec::new(),
        };
        let top = top.read();
        if !is_nested(&top) {
            return None;
        }
        let mut to_read = vec![ToRead {
            value: top,
            holder: None,
            level: top_level,
        }];
        while let Some(ToRead {
            value,
            holder,
            level,
        }) = to_read.pop()
        {
            if level > max_level {
                return None;
            }
            let container = containers.parent.len();
            containers
                .parent
                .push(holder.map_or(container, |(holder, _)| holder));
            containers.level.push(level);
            if let Some((holder, place)) = holder {
                containers.held.push((holder, place, container));
            }
            match value {
                Written::Map(entries) => {
                    containers.entries.push(entries.len());
                    for (place, (key, value)) in entries.into_iter().enumerate() {
                        let value = value.read();
                        if key == REF {
                            if let Written::Scalar(Some(uri)) = value {
                                containers.references.push((container, uri));
                                continue;
                            }
                        }
                        if is_nested(&value) {
                            to_read.push(ToRead {
                                value,
                                holder: Some((container, place)),
                                level: level + 1,
                            });
                        }
                    }
                }
                Written::Array(elements) => {
                    containers.entries.push(elements.len());
                    for (place, element) in elements.into_iter().enumerate() {
                        let element = element.read();
                        if is_nested(&element) {
                            to_read.push(ToRead {
                                value: element,
                                holder: Some((container, place)),
                                level: level + 1,
                            });
                        }
                    }
                }
                Written::Scalar(_) | Written::Of(_) => containers.entries.push(0),
            }
        }
        containers.held.sort_unstable();
        let count = containers.parent.len();
        containers.height = vec![1; count];
        containers.last_within = (0..count).collect();
        // What a map or list holds comes after it, so each is done before its holder
        for container in (1..count).rev() {
            let parent = containers.parent[container];
            containers.height[parent] =
                containers.height[parent].max(containers.height[container] + 1);
            containers.last_within[parent] =
                containers.last_within[parent].max(containers.last_within[container]);
        }
        Some(containers)
    }

    fn len(&self) -> usize {
        self.parent.len()
    }

    /// The map or list held at `position` among the entries of `container`.
    fn held_at(&self, container: usize, position: usize) -> Option<usize> {
        let held = self
            .held
            .binary_search_by(|(holder, place, _)| (*holder, *place).cmp(&(container, position)))
            .ok()?;
        Some(self.held[held].2)
    }

    /// The map or list at `place`, the place of each value on the way among the entries of the
    /// one holding it. `None` where the value there is neither.
    fn at(&self, place: &[usize]) -> Option<usize> {
        place
            .iter()
            .try_fold(0, |container, position| self.held_at(container, *position))
    }

    /// What stands at `place`, told from the maps and lists read and not from the value
    /// there, which may be as wide as the whole: a map or a list, or a value holding no other,
    /// which is an entry of the map or list holding it that is neither. `None` where no value
    /// stands there.
    fn standing_at(&self, place: &[usize]) -> Option<Reached> {
        let Some((last, way)) = place.split_last() else {
            return Some(Reached::Container(0));
        };
        let holder = self.at(way)?;
        match self.held_at(holder, *last) {
            Some(container) => Some(Reached::Container(container)),
            None => (*last < self.entries[holder]).then_some(Reached::Scalar),
        }
    }

    /// For each map or list, whether it is one of `reached` or stands within one.
    fn within(&self, reached: &[bool]) -> Vec<bool> {
        let mut within = vec![false; self.len()];
        // A holder comes before what it holds
        for container in 0..self.len() {
            within[container] =
                reached[container] || (container != 0 && within[self.parent[container]]);
        }
        within
    }
}

/// What a `$ref` points at, by where it leads from the schema of a document type.
enum Pointed<'u> {
    /// The schema itself.
    Schema,
    /// Into the contract's definitions: the pointer from there, without its first `/`. `None`
    /// for the definitions themselves.
    Definitions(Option<&'u str>),
    /// Anywhere else: the pointer.
    Elsewhere(&'u str),
}

/// Where the `$ref` `uri` leads. `None` where it is no pointer the walk follows.
fn pointed(uri: &str) -> Option<Pointed<'_>> {
    let pointer = json_pointer_of(uri)?;
    let Some(segments) = pointer.strip_prefix('/') else {
        return Some(Pointed::Schema);
    };
    let (first, rest) = match segments.split_once('/') {
        Some((first, rest)) => (first, Some(rest)),
        None => (segments, None),
    };
    Some(if *unescape(first) == *DEFINITIONS {
        Pointed::Definitions(rest)
    } else {
        Pointed::Elsewhere(pointer)
    })
}

/// `pointer`, which starts with `/`, with each segment written one way: two pointers that name
/// the same entries are then the same text. A segment reads `~0` and a `~` nothing follows
/// alike, so one entry has many pointers as written.
fn written_one_way(pointer: &str) -> String {
    pointer
        .split('/')
        .map(|segment| unescape(segment).replace('~', "~0").replace('/', "~1"))
        .collect::<Vec<_>>()
        .join("/")
}

/// What a pointer into the definitions reaches there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reached {
    /// Nothing, or a value this can not place.
    Nothing,
    /// A value holding no other.
    Scalar,
    /// A map or a list.
    Container(usize),
}

/// A contract's definitions, read once, to answer for each of its document types whether the
/// depth, `$ref` cycle and reference walk accepts it (the module documentation says why the
/// answer is the walk's).
pub(super) struct SharedDefinitions<'a> {
    definitions: &'a dyn WrittenShape,
    max_level: usize,
    containers: Containers<'a>,
    /// For each map or list of the definitions, whether a `$ref` of the definitions reaches it.
    reached: Vec<bool>,
    /// For each, whether it is one of those or stands within one.
    within_reached: Vec<bool>,
    /// For each, how many `$ref`s of the definitions that reach a map or a list of them are
    /// entries of the maps before it. One more entry for the count of them all.
    reaching_before: Vec<usize>,
    /// The `$ref`s of the definitions that lead outside them, by their pointer written one
    /// way: the map holding the first, and how many there are.
    leaving: BTreeMap<String, (usize, usize)>,
    /// What each `$ref` into the definitions asked about so far reaches, so that the document
    /// types that refer to one definition look for it once.
    asked: BTreeMap<String, Reached>,
}

impl<'a> SharedDefinitions<'a> {
    /// `definitions` read for the document types of their contract, the walk refusing what
    /// stands deeper than `max_level`. `None` where the definitions alone make the walk refuse
    /// every document type.
    pub(super) fn read(definitions: &'a dyn WrittenShape, max_level: usize) -> Option<Self> {
        // The schema stands at 1 and holds the definitions
        let containers = Containers::read(Written::Of(definitions), 2, max_level)?;
        let mut shared = SharedDefinitions {
            definitions,
            max_level,
            reached: vec![false; containers.len()],
            within_reached: Vec::new(),
            reaching_before: vec![0; containers.len() + 1],
            leaving: BTreeMap::new(),
            asked: BTreeMap::new(),
            containers,
        };
        let mut reaching = Vec::new();
        for reference in 0..shared.containers.references.len() {
            let (holder, uri) = shared.containers.references[reference];
            match pointed(uri)? {
                // The schema holds this `$ref`, and is entered again through it
                Pointed::Schema => return None,
                Pointed::Definitions(rest) => match shared.reached_by(uri, rest) {
                    Reached::Nothing => return None,
                    Reached::Scalar => {}
                    Reached::Container(target) => {
                        if std::mem::replace(&mut shared.reached[target], true) {
                            return None;
                        }
                        if shared.containers.level[holder] + shared.containers.height[target]
                            > max_level
                        {
                            return None;
                        }
                        reaching.push(holder);
                    }
                },
                Pointed::Elsewhere(pointer) => {
                    let leaving = shared
                        .leaving
                        .entry(written_one_way(pointer))
                        .or_insert((holder, 0));
                    leaving.1 += 1;
                }
            }
        }
        shared.within_reached = shared.containers.within(&shared.reached);
        for holder in reaching {
            if shared.within_reached[holder] {
                return None;
            }
            shared.reaching_before[holder + 1] += 1;
        }
        for container in 0..shared.containers.len() {
            shared.reaching_before[container + 1] += shared.reaching_before[container];
        }
        Some(shared)
    }

    /// What the pointer of `uri` into the definitions, `rest` from there, reaches.
    fn reached_by(&mut self, uri: &str, rest: Option<&str>) -> Reached {
        if let Some(reached) = self.asked.get(uri) {
            return *reached;
        }
        let reached = self.follow(rest);
        self.asked.insert(uri.to_string(), reached);
        reached
    }

    /// What the pointer `rest` reaches from the definitions, a segment at a time as the walk
    /// follows one, each segment through the names of the map it stands in.
    fn follow(&self, rest: Option<&str>) -> Reached {
        let mut target = Written::Of(self.definitions);
        let mut place = Vec::new();
        for segment in rest.into_iter().flat_map(|rest| rest.split('/')) {
            let Some((position, value)) = target.child(segment) else {
                return Reached::Nothing;
            };
            place.push(position);
            target = value;
        }
        // The value reached is not read: it may be as wide as the definitions, and every
        // spelling of a pointer to it comes here once
        self.containers
            .standing_at(&place)
            .unwrap_or(Reached::Nothing)
    }

    /// How many `$ref`s of the definitions that reach a map or a list of them stand within
    /// `container`.
    fn reaching_within(&self, container: usize) -> usize {
        self.reaching_before[self.containers.last_within[container] + 1]
            - self.reaching_before[container]
    }

    /// Whether the walk accepts `schema`: a document type's own schema, written as a map whose
    /// last entry is `$defs` holding these definitions. `false` is no answer: the walk gives it.
    pub(super) fn accepts(&mut self, schema: &dyn WrittenShape) -> bool {
        self.accepted(schema).is_some()
    }

    fn accepted(&mut self, schema: &dyn WrittenShape) -> Option<()> {
        let Written::Map(mut own) = schema.written() else {
            return None;
        };
        let (DEFINITIONS, Written::Of(definitions)) = own.pop()? else {
            return None;
        };
        if !std::ptr::addr_eq(definitions, self.definitions) {
            return None;
        }
        let max_level = self.max_level;
        let own = Containers::read(Written::Map(own), 1, max_level)?;
        // No `$ref` of its own, and none of the definitions leading to it: the definitions
        // were judged when they were read, and its own maps and lists as they were just now
        if own.references.is_empty() && self.leaving.is_empty() {
            return Some(());
        }
        let mut own_reached = vec![false; own.len()];
        // The maps of the document type holding a `$ref` that reaches a map or a list
        let mut own_reaching = Vec::new();
        // The maps and lists of the definitions the document type's own `$ref`s reach, in
        // their order
        let mut definitions_reached = BTreeSet::new();
        for &(holder, uri) in &own.references {
            match pointed(uri)? {
                Pointed::Schema => return None,
                Pointed::Definitions(rest) => match self.reached_by(uri, rest) {
                    Reached::Nothing => return None,
                    Reached::Scalar => continue,
                    Reached::Container(target) => {
                        // A second `$ref` to one place ends it here, as it ends the walk:
                        // however many more there are, each spelled its own way, none is
                        // followed
                        if self.reached[target]
                            || self.reaching_within(target) != 0
                            || own.level[holder] + self.containers.height[target] > max_level
                            || !definitions_reached.insert(target)
                        {
                            return None;
                        }
                    }
                },
                Pointed::Elsewhere(pointer) => {
                    let (target, place) = follow_written_pointer(schema, pointer)?;
                    if !is_nested(&target) {
                        continue;
                    }
                    let target = own.at(&place)?;
                    if std::mem::replace(&mut own_reached[target], true)
                        || own.level[holder] + own.height[target] > max_level
                    {
                        return None;
                    }
                }
            }
            own_reaching.push(holder);
        }
        // What the definitions' `$ref`s leading outside them reach in this document type
        let mut leaving_reaching = Vec::new();
        for (pointer, &(holder, count)) in &self.leaving {
            let (target, place) = follow_written_pointer(schema, pointer)?;
            if !is_nested(&target) {
                continue;
            }
            // As many `$ref`s reach that one map or list
            if count != 1 {
                return None;
            }
            let target = own.at(&place)?;
            if std::mem::replace(&mut own_reached[target], true)
                || self.containers.level[holder] + own.height[target] > max_level
                || self.within_reached[holder]
            {
                return None;
            }
            leaving_reaching.push(holder);
        }
        let own_within_reached = own.within(&own_reached);
        if own_reaching
            .iter()
            .any(|holder| own_within_reached[*holder])
        {
            return None;
        }
        // The outermost of the maps and lists reached: one stands within another or apart from
        // it, and comes after the one it stands within
        let mut outermost: Vec<(usize, usize)> = Vec::new();
        for target in definitions_reached {
            if outermost.last().is_none_or(|(_, last)| target > *last) {
                outermost.push((target, self.containers.last_within[target]));
            }
        }
        for holder in leaving_reaching {
            let after = outermost.partition_point(|(first, _)| *first <= holder);
            if after != 0 && holder <= outermost[after - 1].1 {
                return None;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::definitions::walk_written_v2;
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeMap;

    thread_local! {
        /// How many maps and lists of a [`Tree`] were written on this thread.
        static WRITTEN: Cell<usize> = const { Cell::new(0) };
    }

    fn written() -> usize {
        WRITTEN.with(|written| written.get())
    }

    /// A value of a schema, for a walk to read.
    #[derive(Debug, Clone)]
    enum Tree {
        Text(String),
        Other,
        Map(Vec<(String, Tree)>),
        List(Vec<Tree>),
    }

    impl WrittenShape for Tree {
        fn written(&self) -> Written<'_> {
            match self {
                Tree::Text(text) => Written::Scalar(Some(text)),
                Tree::Other => Written::Scalar(None),
                Tree::Map(entries) => {
                    WRITTEN.with(|written| written.set(written.get() + 1));
                    Written::Map(
                        entries
                            .iter()
                            .map(|(key, value)| (key.as_str(), Written::Of(value)))
                            .collect(),
                    )
                }
                Tree::List(elements) => {
                    WRITTEN.with(|written| written.set(written.get() + 1));
                    Written::Array(
                        elements
                            .iter()
                            .map(|element| Written::Of(element as &dyn WrittenShape))
                            .collect(),
                    )
                }
            }
        }
    }

    /// The schema a document type is walked in: its own entries, then `$defs`.
    struct Schema<'t> {
        own: &'t [(String, Tree)],
        definitions: &'t Tree,
    }

    impl WrittenShape for Schema<'_> {
        fn written(&self) -> Written<'_> {
            let mut entries: Vec<_> = self
                .own
                .iter()
                .map(|(key, value)| (key.as_str(), Written::Of(value as &dyn WrittenShape)))
                .collect();
            entries.push((DEFINITIONS, Written::Of(self.definitions)));
            Written::Map(entries)
        }
    }

    /// Numbers that repeat from a seed.
    struct Numbers(u64);

    impl Numbers {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }

        fn one_in(&mut self, of: u64) -> bool {
            self.below(of) == 0
        }

        fn pick<'t>(&mut self, of: &[&'t str]) -> &'t str {
            of[self.below(of.len() as u64) as usize]
        }
    }

    /// A `$ref`: mostly a pointer of a few short segments, into the definitions or not, so
    /// that it often reaches a value of a small schema; at times one no walk follows.
    fn uri(numbers: &mut Numbers) -> String {
        match numbers.below(20) {
            0 => "#".to_string(),
            1 => numbers.pick(&["a", "#a", "#/a b", "#/%61", ""]).to_string(),
            kind => {
                let mut uri = "#".to_string();
                if kind < 12 {
                    uri.push_str(numbers.pick(&["/$defs", "/$defs", "/$defs", "/~0defs"]));
                }
                for _ in 0..numbers.below(4) {
                    uri.push('/');
                    uri.push_str(numbers.pick(&[
                        "a", "a", "a", "b", "b", "0", "0", "1", "~", "~0", "$ref", "c", "",
                    ]));
                }
                uri
            }
        }
    }

    fn tree(numbers: &mut Numbers, levels: u64) -> Tree {
        if levels == 0 || numbers.one_in(5) {
            return match numbers.below(3) {
                0 => Tree::Other,
                1 => Tree::Text("text".to_string()),
                _ => Tree::Text(uri(numbers)),
            };
        }
        if numbers.one_in(4) {
            return Tree::List(
                (0..numbers.below(3))
                    .map(|_| tree(numbers, levels - 1))
                    .collect(),
            );
        }
        Tree::Map(entries(numbers, levels))
    }

    fn entries(numbers: &mut Numbers, levels: u64) -> Vec<(String, Tree)> {
        let mut entries = Vec::new();
        for key in ["a", "b", "~", "a"] {
            if numbers.below(10) < if key == "~" { 1 } else { 5 } {
                entries.push((key.to_string(), tree(numbers, levels - 1)));
            }
        }
        if numbers.one_in(3) {
            let value = if numbers.one_in(8) {
                tree(numbers, levels - 1)
            } else {
                Tree::Text(uri(numbers))
            };
            let at = numbers.below(entries.len() as u64 + 1) as usize;
            entries.insert(at, ("$ref".to_string(), value));
        }
        entries
    }

    /// How the walk refused, by its error.
    fn refusal(error: &str) -> &'static str {
        if error.contains("contains cycles") {
            "a cycle"
        } else if error.contains("does not resolve") {
            "unresolved"
        } else if error.contains("is not a JSON pointer") {
            "no pointer"
        } else {
            "too deep"
        }
    }

    /// The definitions read once accept a document type exactly where the walk does, on
    /// generated schemas: definitions and document types holding `$ref`s to each other, to
    /// themselves, to values holding no other, to nothing and to no pointer, a map with one name
    /// twice, names a pointer escapes, and maps and lists as deep as the maximum and deeper.
    /// Where the definitions alone are refused, the walk refuses every document type.
    #[test]
    fn should_accept_a_document_type_exactly_where_the_walk_does() {
        let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15);
        let mut verdicts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut accepted_with: BTreeMap<&str, usize> = BTreeMap::new();
        for case in 0..150_000 {
            let max_level = 3 + numbers.below(4) as usize;
            let levels = 2 + numbers.below(3);
            let definitions = Tree::Map(entries(&mut numbers, levels));
            let document_types: Vec<_> = (0..1 + numbers.below(3))
                .map(|_| entries(&mut numbers, levels))
                .collect();
            let mut shared = SharedDefinitions::read(&definitions, max_level);
            if shared.is_none() {
                *verdicts.entry("refused by the definitions").or_default() += 1;
            }
            for own in &document_types {
                let schema = Schema {
                    own,
                    definitions: &definitions,
                };
                let walked = walk_written_v2(&schema, max_level);
                let accepted = shared.as_mut().map(|shared| shared.accepts(&schema));
                let context = || {
                    format!(
                        "case {case}, maximum {max_level}: {own:?} with {definitions:?} walks to \
                         {:?}",
                        walked.errors
                    )
                };
                match accepted {
                    // The definitions alone are refused: so is every document type
                    None => assert!(!walked.is_valid(), "{}", context()),
                    Some(accepted) => assert_eq!(accepted, walked.is_valid(), "{}", context()),
                }
                let verdict = match walked.errors.first() {
                    None => "accepted",
                    Some(error) => refusal(&error.to_string()),
                };
                *verdicts.entry(verdict).or_default() += 1;
                if let (true, Some(shared)) = (walked.is_valid(), &shared) {
                    let shown = format!("{own:?}");
                    if shown.contains("\"$ref\", Text(\"#/$defs") {
                        *accepted_with
                            .entry("a `$ref` into the definitions")
                            .or_default() += 1;
                    }
                    if shown.contains("\"$ref\", Text(\"#/a") {
                        *accepted_with.entry("a `$ref` of its own").or_default() += 1;
                    }
                    if !shared.leaving.is_empty() {
                        *accepted_with
                            .entry("definitions referring outside them")
                            .or_default() += 1;
                    }
                    if shared.reached.contains(&true) {
                        *accepted_with
                            .entry("definitions referring to one another")
                            .or_default() += 1;
                    }
                }
            }
        }
        for verdict in [
            "accepted",
            "a cycle",
            "unresolved",
            "no pointer",
            "too deep",
            "refused by the definitions",
        ] {
            assert!(
                verdicts.get(verdict).copied().unwrap_or_default() > 2_000,
                "{verdict}: {verdicts:?}"
            );
        }
        for with in [
            "a `$ref` into the definitions",
            "a `$ref` of its own",
            "definitions referring outside them",
            "definitions referring to one another",
        ] {
            assert!(
                accepted_with.get(with).copied().unwrap_or_default() > 300,
                "{with}: {accepted_with:?}"
            );
        }
    }

    fn text(text: &str) -> Tree {
        Tree::Text(text.to_string())
    }

    fn map(entries: Vec<(&str, Tree)>) -> Tree {
        Tree::Map(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    }

    /// Definitions of `count` objects of a few properties each.
    fn many_definitions(count: usize) -> Tree {
        Tree::Map(
            (0..count)
                .map(|definition| {
                    (
                        format!("d{definition}"),
                        map(vec![
                            ("type", text("object")),
                            (
                                "properties",
                                map(vec![
                                    ("a", map(vec![("type", text("integer"))])),
                                    ("b", map(vec![("type", text("string"))])),
                                ]),
                            ),
                        ]),
                    )
                })
                .collect(),
        )
    }

    /// The maps and lists of `definitions` written to answer for `document_types`, each of
    /// which must be accepted.
    fn written_for(definitions: &Tree, document_types: &[Vec<(String, Tree)>]) -> usize {
        let before = written();
        let mut shared =
            SharedDefinitions::read(definitions, 256).expect("expected the definitions to read");
        for own in document_types {
            let schema = Schema { own, definitions };
            assert!(shared.accepts(&schema));
            assert!(walk_written_v2(&schema, 256).is_valid());
        }
        // The walk above writes too: count what the answers alone wrote
        let walked: usize = document_types
            .iter()
            .map(|own| {
                let before = written();
                walk_written_v2(&Schema { own, definitions }, 256);
                written() - before
            })
            .sum();
        written() - before - 2 * walked
    }

    /// The issue this answers: the walk enters the definitions whole for each document type,
    /// whether or not the document type refers to any. Read once, the definitions are written
    /// once however many document types there are, and a document type that refers to one adds
    /// the maps on the way to it, the first time it is referred to.
    #[test]
    fn should_read_the_definitions_once_however_many_document_types_there_are() {
        let definitions = many_definitions(40);
        // A document type's own values hold no other here, so only the definitions are counted
        let plain = vec![("type".to_string(), text("object"))];
        let referring = |definition: usize| {
            vec![
                ("type".to_string(), text("object")),
                (
                    "$ref".to_string(),
                    text(&format!("#/$defs/d{definition}/properties")),
                ),
            ]
        };

        let for_one = written_for(&definitions, std::slice::from_ref(&plain));
        // Each definition is a map holding a map of two maps
        assert_eq!(for_one, 1 + 40 * 4);
        assert_eq!(
            written_for(&definitions, &vec![plain.clone(); 300]),
            for_one
        );

        // One definition referred to by every document type is looked for once: the
        // definitions and the definition, on the way to its properties, which are not
        // written to learn that they are a map
        assert_eq!(
            written_for(&definitions, &vec![referring(7); 300]),
            for_one + 2
        );
        // And each of the definitions referred to, once
        let each: Vec<_> = (0..40).map(referring).collect();
        assert_eq!(written_for(&definitions, &each), for_one + 40 * 2);

        // The walk itself enters them for each document type
        let before = written();
        for own in &vec![plain; 300] {
            walk_written_v2(
                &Schema {
                    own,
                    definitions: &definitions,
                },
                256,
            );
        }
        assert_eq!(written() - before, 300 * for_one);
    }

    /// One place has as many pointers as its names have `~`: sixteen here, to one wide
    /// definition. A document type holding them all is refused at the second, as the walk
    /// refuses it, with none of the others followed. Sixteen document types holding one each
    /// are accepted, and the definition they all reach is never written to learn what it is.
    #[test]
    fn should_follow_no_ref_past_the_second_to_one_place_however_each_is_spelled() {
        let wide = Tree::Map(
            (0..300)
                .map(|entry| (format!("e{entry}"), Tree::Other))
                .collect(),
        );
        let definitions = map(vec![("~~~~", wide)]);
        let spellings: Vec<String> = (0..16)
            .map(|spelling| {
                let name: String = (0..4)
                    .map(|tilde| {
                        if spelling >> tilde & 1 == 1 {
                            "~0"
                        } else {
                            "~"
                        }
                    })
                    .collect();
                format!("#/$defs/{name}")
            })
            .collect();
        let holding = |spelling: &String| (spelling.clone(), map(vec![("$ref", text(spelling))]));
        let mut shared =
            SharedDefinitions::read(&definitions, 256).expect("expected the definitions to read");

        // All sixteen in one document type: its sixteen maps are read, then the definitions
        // are written once for each of the two `$ref`s followed
        let all: Vec<_> = spellings.iter().map(holding).collect();
        let schema = Schema {
            own: &all,
            definitions: &definitions,
        };
        let before = written();
        assert!(!shared.accepts(&schema));
        assert_eq!(written() - before, 16 + 2);
        let walked = walk_written_v2(&schema, 256);
        assert!(walked.errors[0].to_string().contains("contains cycles"));

        // One in each of sixteen document types: each reads its one map and writes the
        // definitions once on the way; the wide definition is not written
        let mut shared =
            SharedDefinitions::read(&definitions, 256).expect("expected the definitions to read");
        let before = written();
        for spelling in &spellings {
            let own = vec![holding(spelling)];
            assert!(shared.accepts(&Schema {
                own: &own,
                definitions: &definitions,
            }));
        }
        assert_eq!(written() - before, 16 * 2);
    }

    /// A document type with no `$ref` of its own, of definitions none of whose `$ref`s leads
    /// outside them, is accepted as soon as its own maps and lists are read; one whose own are
    /// too deep is not.
    #[test]
    fn should_accept_a_document_type_with_no_ref_from_its_own_depth_alone() {
        let definitions = map(vec![("d", map(vec![("type", text("object"))]))]);
        let mut shared =
            SharedDefinitions::read(&definitions, 4).expect("expected the definitions to read");
        let nested =
            |levels: usize| (0..levels).fold(text("leaf"), |inner, _| map(vec![("a", inner)]));
        for (levels, accepted) in [(0, true), (3, true), (4, false)] {
            let own = vec![("a".to_string(), nested(levels))];
            let schema = Schema {
                own: &own,
                definitions: &definitions,
            };
            assert_eq!(walk_written_v2(&schema, 4).is_valid(), accepted, "{levels}");
            assert_eq!(shared.accepts(&schema), accepted, "{levels}");
        }
    }

    /// What stands at a place is told from the maps and lists read: a map or a list, a value
    /// holding no other, or nothing where the map or list there has no such entry.
    #[test]
    fn should_tell_what_stands_at_a_place_without_reading_it() {
        let value = map(vec![
            ("a", text("scalar")),
            ("b", Tree::List(vec![Tree::Other, map(vec![])])),
        ]);
        let containers =
            Containers::read(Written::Of(&value), 1, 256).expect("expected the value to read");
        assert_eq!(containers.standing_at(&[]), Some(Reached::Container(0)));
        assert_eq!(containers.standing_at(&[0]), Some(Reached::Scalar));
        assert_eq!(containers.standing_at(&[1]), Some(Reached::Container(1)));
        assert_eq!(containers.standing_at(&[1, 0]), Some(Reached::Scalar));
        assert_eq!(containers.standing_at(&[1, 1]), Some(Reached::Container(2)));
        assert_eq!(containers.standing_at(&[2]), None);
        assert_eq!(containers.standing_at(&[1, 2]), None);
        assert_eq!(containers.standing_at(&[0, 0]), None);
        assert_eq!(containers.standing_at(&[1, 1, 0]), None);
    }

    /// What the definitions refer to outside them is the document type's own: the same
    /// definitions are accepted with a document type that has a value there the walk may enter
    /// again, and refused with one that has none, or has one a `$ref` of its own reaches too.
    #[test]
    fn should_look_up_in_each_document_type_what_the_definitions_refer_to_outside_them() {
        let definitions = map(vec![(
            "d",
            map(vec![
                ("$ref", text("#/properties/a")),
                ("type", text("object")),
            ]),
        )]);
        let mut shared =
            SharedDefinitions::read(&definitions, 256).expect("expected the definitions to read");
        let property = || map(vec![("type", text("integer"))]);
        let cases = [
            (
                "a value to enter again",
                vec![("properties", map(vec![("a", property())]))],
                true,
            ),
            (
                "a value holding no other",
                vec![("properties", map(vec![("a", text("integer"))]))],
                true,
            ),
            (
                "no value",
                vec![("properties", map(vec![("b", property())]))],
                false,
            ),
            (
                "a value its own `$ref` reaches too",
                vec![
                    ("properties", map(vec![("a", property())])),
                    ("$ref", text("#/properties/a")),
                ],
                false,
            ),
            (
                "a value holding a `$ref` that reaches a map",
                vec![(
                    "properties",
                    map(vec![
                        ("a", map(vec![("$ref", text("#/properties/b"))])),
                        ("b", property()),
                    ]),
                )],
                false,
            ),
        ];
        for (case, own, accepted) in cases {
            let own: Vec<_> = own
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect();
            let schema = Schema {
                own: &own,
                definitions: &definitions,
            };
            assert_eq!(walk_written_v2(&schema, 256).is_valid(), accepted, "{case}");
            assert_eq!(shared.accepts(&schema), accepted, "{case}");
        }
    }

    /// One entry has many pointers as written: `~0` and a `~` nothing follows name the same
    /// `~`. Two `$ref`s of the definitions that reach one map of the document type through two
    /// of them are refused as two that reach it through one are.
    #[test]
    fn should_know_one_place_by_every_pointer_written_to_it() {
        assert_eq!(written_one_way("/~/a~1b/~0~/~01"), "/~0/a~1b/~0~0/~01");
        let own = vec![("~".to_string(), map(vec![("type", text("integer"))]))];
        for (first, second, accepted) in [
            ("#/~", "#/type", true),
            ("#/~", "#/~", false),
            ("#/~", "#/~0", false),
        ] {
            let definitions = map(vec![
                ("d", map(vec![("$ref", text(first))])),
                ("e", map(vec![("$ref", text(second))])),
            ]);
            let mut own = own.clone();
            own.push(("type".to_string(), text("object")));
            let schema = Schema {
                own: &own,
                definitions: &definitions,
            };
            let mut shared = SharedDefinitions::read(&definitions, 256)
                .expect("expected the definitions to read");
            assert_eq!(
                walk_written_v2(&schema, 256).is_valid(),
                accepted,
                "{first} {second}"
            );
            assert_eq!(shared.accepts(&schema), accepted, "{first} {second}");
        }
    }
}
