//! The indexes of a document type.
//!
//! The grammar closes an index to its keywords, each to the kind of its value, a contest's
//! resolution to its codes and each property's order to ascending. What is checked here is
//! how many indexes and properties there are, the length of each name, and the keywords an
//! aggregate or a ranking needs beside it.

use super::{Checked, Place, MAX_INDEXES, MAX_INDEX_NAME_CHARS, MAX_LISTED};
use crate::data_contract::document_type::definition::v0::index::{
    Index, Ranked, SkipIfAbsent, MAX_INDEX_PROPERTIES,
};
use crate::data_contract::document_type::definition::v0::support::OneOrMany;

/// Checks a document type's `indices`: 1 to 10 of them, each an index of 1 to 10 properties.
pub(super) fn check(place: &Place<'_>, indices: &[Index]) -> Checked {
    place.count(indices.len(), 1, Some(MAX_INDEXES))?;
    for (position, index) in indices.iter().enumerate() {
        place.at(position, |place| check_index(place, index))?;
    }
    Ok(())
}

/// Refuses the first of a document type's `indices` that lists more properties than an index
/// may, as [`check`] refuses that index: the one rule of it a reader needs before it builds
/// the document type without validation, since the index structure of a document type is as
/// deep as its longest index. An index listing no property is left to [`check`].
pub(super) fn check_no_index_lists_too_many_properties(
    place: &Place<'_>,
    indices: &[Index],
) -> Checked {
    for (position, index) in indices.iter().enumerate() {
        if let Some(properties) = &index.properties {
            if properties.len() > MAX_INDEX_PROPERTIES {
                place.at(position, |place| {
                    place.at("properties", |place| {
                        check_properties_count(place, properties.len())
                    })
                })?;
            }
        }
    }
    Ok(())
}

/// An index lists 1 to 10 properties.
fn check_properties_count(place: &Place<'_>, count: usize) -> Checked {
    place.count(count, 1, Some(MAX_INDEX_PROPERTIES))
}

fn check_index(place: &Place<'_>, index: &Index) -> Checked {
    place.at("name", |place| {
        place.text_length(&index.name, 1, Some(MAX_INDEX_NAME_CHARS))
    })?;
    if let Some(properties) = &index.properties {
        place.at("properties", |place| {
            check_properties_count(place, properties.len())?;
            let maximum = place.max_index_property_name_bytes();
            for (position, property) in properties.iter().enumerate() {
                place.at(position, |place| {
                    place.ensure(property.name.len() <= maximum, || {
                        format!(
                            "the index property name \"{}\" is longer than {maximum} bytes",
                            property.name
                        )
                    })
                })?;
            }
            Ok(())
        })?;
    }
    if let Some(contested) = &index.contested {
        place.at("contested", |place| {
            if let Some(field_matches) = &contested.field_matches {
                place.at("fieldMatches", |place| {
                    place.count(field_matches.len(), 1, None)?;
                    for (position, field_match) in field_matches.iter().enumerate() {
                        place.at(position, |place| {
                            place.at("field", |place| place.short_text(&field_match.field))?;
                            place.at("regexPattern", |place| {
                                place.short_text(&field_match.regex_pattern)
                            })
                        })?;
                    }
                    Ok(())
                })?;
            }
            if let Some(description) = &contested.description {
                place.at("description", |place| place.short_text(description))?;
            }
            Ok(())
        })?;
    }
    for (keyword, property) in [
        ("summable", &index.summable),
        ("averageable", &index.averageable),
    ] {
        if let Some(property) = property {
            place.at(keyword, |place| place.word(property))?;
        }
    }
    for (keyword, ranked) in [
        ("rankedCountable", &index.ranked_countable),
        ("rankedSummable", &index.ranked_summable),
        ("rankedAverageable", &index.ranked_averageable),
    ] {
        if let Some(Ranked::At(at)) = ranked {
            place.at(keyword, |place| {
                place.at("at", |place| names_or_one(place, &at.at))
            })?;
        }
    }
    if let Some(range) = &index.time_range {
        place.at("timeRange", |place| {
            place.at("on", |place| place.short_text(&range.on))?;
            for (keyword, value) in [
                ("range", Some(range.range)),
                ("step", Some(range.step)),
                ("ttl", range.ttl),
            ] {
                if let Some(value) = value {
                    place.at(keyword, |place| at_least_one(place, value))?;
                }
            }
            Ok(())
        })?;
    }
    if let Some(range) = &index.integer_range {
        place.at("integerRange", |place| {
            place.at("on", |place| place.short_text(&range.on))?;
            place.at("range", |place| at_least_one(place, range.range))?;
            place.at("step", |place| at_least_one(place, range.step))
        })?;
    }
    if let Some(terminal) = &index.terminal {
        place.at("terminal", |place| names_or_one(place, terminal))?;
    }
    if let Some(SkipIfAbsent::Properties(names)) = &index.skip_if_absent {
        place.at("skipIfAbsent", |place| listed_names(place, names))?;
    }
    if let Some(name) = &index.summable_off_count_index {
        place.at("summableOffCountIndex", |place| {
            place.text_length(name, 1, Some(MAX_INDEX_NAME_CHARS))
        })?;
    }
    aggregate_dependencies(place, index)
}

/// What an aggregate or a ranking of `index` needs beside it.
fn aggregate_dependencies(place: &Place<'_>, index: &Index) -> Checked {
    if index.range_averageable.is_some() {
        place.at("rangeAverageable", |place| {
            place.requires(index.averageable.is_some(), "averageable")
        })?;
    }
    if index.range_summable.is_some()
        && index.averageable.is_none()
        && index.summable_off_count_index.is_none()
    {
        place.at("rangeSummable", |place| {
            place.requires(index.summable.is_some(), "summable")
        })?;
    }
    if ranks(&index.ranked_countable)
        && index.range_averageable.is_none()
        && index.summable_off_count_index.is_none()
    {
        place.at("rankedCountable", |place| {
            place.requires(index.range_countable.is_some(), "rangeCountable")
        })?;
    }
    if ranks(&index.ranked_summable) && index.range_averageable.is_none() {
        place.at("rankedSummable", |place| {
            place.requires(index.range_summable.is_some(), "rangeSummable")
        })?;
    }
    if ranks(&index.ranked_averageable)
        && !(index.range_countable.is_some() && index.range_summable.is_some())
    {
        place.at("rankedAverageable", |place| {
            place.requires(index.range_averageable.is_some(), "rangeAverageable")
        })?;
    }
    for (keyword, ranked) in [
        ("rankedSummable", &index.ranked_summable),
        ("rankedAverageable", &index.ranked_averageable),
    ] {
        if matches!(ranked, Some(Ranked::At(_))) {
            place.at(keyword, |place| {
                place.requires(
                    index.summable_off_count_index.is_some(),
                    "summableOffCountIndex",
                )
            })?;
        }
    }
    if index.summable_off_count_index.is_some() {
        place.at("summableOffCountIndex", |place| {
            place.ensure(index.range_summable == Some(true), || {
                "requires `rangeSummable` to be `true` beside it".to_string()
            })?;
            place.excludes(index.terminal.is_some(), "terminal")?;
            place.excludes(index.summable.is_some(), "summable")?;
            place.excludes(index.averageable.is_some(), "averageable")
        })?;
    }
    Ok(())
}

/// Whether a ranking keyword ranks: `true`, or the levels it names.
fn ranks(ranked: &Option<Ranked>) -> bool {
    matches!(ranked, Some(Ranked::Flag(true) | Ranked::At(_)))
}

/// A count of at least one.
#[track_caller]
fn at_least_one(place: &Place<'_>, value: u64) -> Checked {
    place.ensure(value >= 1, || "is at least 1".to_string())
}

/// A name of 1 to 256 characters, or a list of 1 to 10 of them, none twice.
fn names_or_one(place: &Place<'_>, names: &OneOrMany<String>) -> Checked {
    match names {
        OneOrMany::One(name) => place.short_text(name),
        OneOrMany::Many(names) => listed_names(place, names),
    }
}

/// A list of 1 to 10 names of 1 to 256 characters, none twice.
fn listed_names(place: &Place<'_>, names: &[String]) -> Checked {
    for (position, name) in names.iter().enumerate() {
        place.at(position, |place| place.short_text(name))?;
    }
    place.count(names.len(), 1, Some(MAX_LISTED))?;
    place.distinct_texts(names)
}
