//! Answers a query by looking at every document.

use dashvm::abi::host::{
    Condition, DocumentQuery, Group, HostResponse, Operator, Order, Select, Start, AVERAGE_SCALE,
    COUNT_ORDER,
};
use dashvm::abi::value::{Document, Value};
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::version::PlatformVersion;
use std::cmp::Ordering;

/// The documents or the groups a query asks for.
pub fn answer<'d>(
    documents: impl Iterator<Item = &'d Document>,
    query: &DocumentQuery,
) -> Result<HostResponse, ContractRequestRefusal> {
    let mut found: Vec<&Document> = documents
        .filter(|document| {
            query
                .conditions
                .iter()
                .all(|condition| holds(document, condition))
        })
        .collect();
    let most = PlatformVersion::latest()
        .system_limits
        .smart_contracts
        .as_ref()
        .expect("expected smart contracts to be active")
        .call
        .max_documents_per_query;
    let limit = usize::from(query.limit.unwrap_or(most));
    if limit == 0 || limit > usize::from(most) {
        return Err(ContractRequestRefusal::InvalidQuery);
    }

    if query.select == Select::Documents {
        found.sort_by(|a, b| {
            query
                .order_by
                .iter()
                .map(|order| {
                    let ordering =
                        compare(&property(a, &order.property), &property(b, &order.property));
                    match order.ascending {
                        true => ordering,
                        false => ordering.reverse(),
                    }
                })
                .find(|ordering| ordering.is_ne())
                .unwrap_or_else(|| a.id.cmp(&b.id))
        });
        let skipped = match query.start {
            None => 0,
            Some(Start::At(id)) => position(&found, id)?,
            Some(Start::After(id)) => position(&found, id)? + 1,
        };
        let page = found.into_iter().skip(skipped).take(limit).cloned();
        return Ok(HostResponse::Documents(page.collect()));
    }

    let mut groups: Vec<Group> = vec![];
    for document in found {
        for key in group_keys(document, &query.group_by) {
            let index = groups
                .iter()
                .position(|group| same(&group.key, &key))
                .unwrap_or_else(|| {
                    groups.push(empty(key, &query.select));
                    groups.len() - 1
                });
            let group = &mut groups[index];
            if let Some(count) = &mut group.count {
                *count += 1;
            }
            if let (
                Some(sum),
                Select::Sum(name) | Select::CountAndSum(name) | Select::Average(name),
            ) = (&mut group.sum, &query.select)
            {
                *sum += integer(&property(document, name)).unwrap_or(0);
            }
        }
    }
    if matches!(query.select, Select::Average(_)) {
        for group in &mut groups {
            if let (Some(count), Some(sum)) = (group.count.take(), group.sum.take()) {
                group.average = Some((sum * AVERAGE_SCALE).div_euclid(count.into()));
            }
        }
    }
    if query.group_by.is_empty() && groups.is_empty() {
        groups.push(empty(vec![], &query.select));
    }
    groups.sort_by(|a, b| {
        a.key
            .iter()
            .zip(&b.key)
            .map(|(a, b)| compare(a, b))
            .find(|ordering| ordering.is_ne())
            .unwrap_or(Ordering::Equal)
    });
    let ranking = ranking(query);
    if ranking.is_none() && query.having.is_none() {
        // Only an index that ranks averages them, and only a ranking has an offset.
        if matches!(query.select, Select::Average(_)) || query.offset.is_some() {
            return Err(ContractRequestRefusal::InvalidQuery);
        }
    } else {
        if query.group_by.len() != 1
            || query.limit.is_none()
            || matches!(query.select, Select::CountAndSum(_))
            || (query.having.is_some() && query.offset.is_some())
        {
            return Err(ContractRequestRefusal::InvalidQuery);
        }
        if let Some(having) = &query.having {
            groups.retain(|group| {
                let (aggregate, scale) = aggregate(group);
                compares(&aggregate, having.operator, &scaled(&having.value, scale))
            });
        }
        groups.sort_by_key(|group| match aggregate(group).0 {
            Value::I128(aggregate) => aggregate,
            _ => 0,
        });
        if ranking.is_some_and(|order| !order.ascending) {
            groups.reverse();
        }
        groups.drain(..groups.len().min(query.offset.unwrap_or(0) as usize));
    }
    groups.truncate(limit);
    Ok(HostResponse::Groups(groups))
}

/// The order by the aggregate itself, if the query asks for it.
fn ranking(query: &DocumentQuery) -> Option<&Order> {
    let ranked_by = match &query.select {
        Select::Documents => return None,
        Select::Count => COUNT_ORDER,
        Select::Sum(property) | Select::CountAndSum(property) | Select::Average(property) => {
            property
        }
    };
    query
        .order_by
        .iter()
        .find(|order| order.property == ranked_by)
}

/// What a group is ranked by, and what a bound on it is multiplied by.
fn aggregate(group: &Group) -> (Value, i128) {
    match group {
        Group {
            average: Some(average),
            ..
        } => (Value::I128(*average), AVERAGE_SCALE),
        Group { sum: Some(sum), .. } => (Value::I128(*sum), 1),
        group => (Value::I128(group.count.unwrap_or(0).into()), 1),
    }
}

fn scaled(value: &Value, scale: i128) -> Value {
    match value {
        Value::Array(values) => {
            Value::Array(values.iter().map(|value| scaled(value, scale)).collect())
        }
        Value::F64(value) => Value::I128((value * scale as f64) as i128),
        value => integer(value).map_or(Value::Null, |value| Value::I128(value * scale)),
    }
}

/// The groups a document is in: one for every element of a list it is grouped by.
fn group_keys(document: &Document, group_by: &[String]) -> Vec<Vec<Value>> {
    group_by.iter().fold(vec![vec![]], |keys, name| {
        let values = match property(document, name) {
            Value::Array(elements) => elements,
            value => vec![value],
        };
        keys.iter()
            .flat_map(|key| {
                values
                    .iter()
                    .map(|value| [key.as_slice(), std::slice::from_ref(value)].concat())
            })
            .collect()
    })
}

fn empty(key: Vec<Value>, select: &Select) -> Group {
    Group {
        key,
        count: (!matches!(select, Select::Sum(_))).then_some(0),
        sum: (!matches!(select, Select::Count)).then_some(0),
        average: None,
    }
}

fn position(documents: &[&Document], id: [u8; 32]) -> Result<usize, ContractRequestRefusal> {
    documents
        .iter()
        .position(|document| document.id == id)
        .ok_or(ContractRequestRefusal::UnknownDocument)
}

/// A property by its name, or by its path when it lies in an object.
pub fn property(document: &Document, name: &str) -> Value {
    let found = match name {
        "$id" => Some(Value::Identifier(document.id)),
        "$ownerId" => Some(Value::Identifier(document.owner_id)),
        "$createdAt" => document.created_at.map(Value::U64),
        "$updatedAt" => document.updated_at.map(Value::U64),
        "$revision" => document.revision.map(Value::U64),
        path => {
            let mut names = path.split('.');
            let first = names.next().and_then(|name| document.properties.get(name));
            first
                .and_then(|first| {
                    names.try_fold(first, |value, name| match value {
                        Value::Map(properties) => properties.get(name),
                        _ => None,
                    })
                })
                .cloned()
        }
    };
    found.unwrap_or(Value::Null)
}

/// Whether two keys are the same, whichever types their numbers have.
pub fn same(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| compare(a, b).is_eq())
}

/// The order of an index. Values of different kinds are not equal.
fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::F64(a), Value::F64(b)) => a.total_cmp(b),
        (Value::Text(a), Value::Text(b)) => a.cmp(b),
        (a, b) => match (integer(a), integer(b), bytes(a), bytes(b)) {
            (Some(a), Some(b), _, _) => a.cmp(&b),
            (_, _, Some(a), Some(b)) => a.cmp(b),
            _ => kind(a).cmp(&kind(b)),
        },
    }
}

fn kind(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::U64(_) | Value::I64(_) | Value::U128(_) | Value::I128(_) => 2,
        Value::F64(_) => 3,
        Value::Text(_) => 4,
        Value::Bytes(_) | Value::Identifier(_) => 5,
        Value::Array(_) => 6,
        Value::Map(_) => 7,
    }
}

fn integer(value: &Value) -> Option<i128> {
    match value {
        Value::U64(value) => Some((*value).into()),
        Value::I64(value) => Some((*value).into()),
        Value::U128(value) => i128::try_from(*value).ok(),
        Value::I128(value) => Some(*value),
        _ => None,
    }
}

fn bytes(value: &Value) -> Option<&[u8]> {
    match value {
        Value::Bytes(value) => Some(value),
        Value::Identifier(value) => Some(value),
        _ => None,
    }
}

fn holds(document: &Document, condition: &Condition) -> bool {
    let value = property(document, &condition.property);
    compares(&value, condition.operator, &condition.value)
}

fn compares(value: &Value, operator: Operator, expected: &Value) -> bool {
    let list = match expected {
        Value::Array(values) => values.as_slice(),
        value => std::slice::from_ref(value),
    };
    let is = |bound: usize, expected: &[Ordering]| {
        list.get(bound)
            .filter(|bound| kind(value) == kind(bound))
            .is_some_and(|bound| expected.contains(&compare(value, bound)))
    };
    use Ordering::{Equal, Greater, Less};
    match operator {
        Operator::Equal => is(0, &[Equal]),
        Operator::GreaterThan => is(0, &[Greater]),
        Operator::GreaterThanOrEqual => is(0, &[Greater, Equal]),
        Operator::LessThan => is(0, &[Less]),
        Operator::LessThanOrEqual => is(0, &[Less, Equal]),
        Operator::Between => is(0, &[Greater, Equal]) && is(1, &[Less, Equal]),
        Operator::BetweenExcludeBounds => is(0, &[Greater]) && is(1, &[Less]),
        Operator::BetweenExcludeLeft => is(0, &[Greater]) && is(1, &[Less, Equal]),
        Operator::BetweenExcludeRight => is(0, &[Greater, Equal]) && is(1, &[Less]),
        Operator::In => (0..list.len()).any(|index| is(index, &[Equal])),
        Operator::StartsWith => match (value, list.first()) {
            (Value::Text(value), Some(Value::Text(start))) => value.starts_with(start.as_str()),
            _ => false,
        },
        Operator::Contains | Operator::ContainsAny => match value {
            Value::Array(elements) => elements.iter().any(|element| {
                list.iter()
                    .any(|wanted| kind(element) == kind(wanted) && compare(element, wanted).is_eq())
            }),
            _ => false,
        },
    }
}
