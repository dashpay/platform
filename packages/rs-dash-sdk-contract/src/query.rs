//! Queries over stored values. Platform answers them from its indexes; a contract computes no
//! index, count or sum of its own.

use crate::context::Context;
use crate::declare::{ObjectField, Type};
use crate::documents::Persistent;
use crate::error::{Error, Result};
use crate::host::ask;
use crate::identifier::{ContractId, DocumentId};
use crate::value::{object, put, take, ContractType};
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;
use dashvm_abi::host::{
    Condition, DocumentQuery, Having, HostRequest, HostResponse, Order, Start, Window,
};
pub use dashvm_abi::host::{
    Group, Operator, Select, WindowGrid, WindowSelection, AVERAGE_SCALE, COUNT_ORDER,
};
use dashvm_abi::value::{Properties, Value};

/// A search for stored values of one type.
#[derive(Clone)]
pub struct Query<'c, T> {
    query: DocumentQuery,
    call: PhantomData<&'c Context>,
    values: PhantomData<T>,
}

impl<T: Persistent> Query<'_, T> {
    pub(crate) fn new(contract: Option<ContractId>, collection: &str) -> Self {
        Self {
            query: DocumentQuery {
                contract_id: contract.map(Into::into),
                document_type: collection.into(),
                select: Select::Documents,
                conditions: Vec::new(),
                window: None,
                group_by: Vec::new(),
                having: None,
                order_by: Vec::new(),
                limit: None,
                offset: None,
                start: None,
            },
            call: PhantomData,
            values: PhantomData,
        }
    }

    /// Only values whose property equals this. System properties are named like `$ownerId`.
    pub fn equal(self, property: &str, value: impl ContractType) -> Self {
        self.condition(property, Operator::Equal, value)
    }

    /// Only values whose property compares like this. `In`, `ContainsAny` and the `Between`
    /// operators take a list.
    pub fn condition(
        mut self,
        property: &str,
        operator: Operator,
        value: impl ContractType,
    ) -> Self {
        self.query.conditions.push(Condition {
            property: property.into(),
            operator,
            value: value.into_value(),
        });
        self
    }

    /// Only values in one window of an index that keeps them in windows of a property. The grid
    /// names the windows when the property has several of them.
    pub fn window(
        mut self,
        property: &str,
        selection: WindowSelection,
        grid: Option<WindowGrid>,
    ) -> Self {
        self.query.window = Some(Window {
            property: property.into(),
            selection,
            grid,
        });
        self
    }

    /// Orders by a property, after the ones ordered by before.
    pub fn order_by(mut self, property: &str, ascending: bool) -> Self {
        self.query.order_by.push(Order {
            property: property.into(),
            ascending,
        });
        self
    }

    /// Groups a count or a sum by a property, within those grouped by before.
    pub fn group_by(mut self, property: &str) -> Self {
        self.query.group_by.push(property.into());
        self
    }

    /// Only groups whose count, sum or average compares like this. Needs an index that ranks by
    /// it, and a limit.
    pub fn having(mut self, operator: Operator, value: impl ContractType) -> Self {
        self.query.having = Some(Having {
            operator,
            value: value.into_value(),
        });
        self
    }

    /// Returns at most this many. The protocol caps it.
    pub fn limit(mut self, limit: u16) -> Self {
        self.query.limit = Some(limit);
        self
    }

    /// Leaves out this many groups of a ranking.
    pub fn offset(mut self, offset: u32) -> Self {
        self.query.offset = Some(offset);
        self
    }

    /// Starts at this value.
    pub fn start_at(mut self, id: DocumentId) -> Self {
        self.query.start = Some(Start::At(id.0));
        self
    }

    /// Starts after this value.
    pub fn start_after(mut self, id: DocumentId) -> Self {
        self.query.start = Some(Start::After(id.0));
        self
    }

    /// The values, in the order asked for.
    pub fn fetch(self) -> Result<Vec<T>> {
        match ask(&HostRequest::QueryDocuments(self.query)) {
            HostResponse::Documents(documents) => {
                documents.into_iter().map(T::from_document).collect()
            }
            _ => Err(Error::HOST),
        }
    }

    /// The first value.
    pub fn first(self) -> Result<Option<T>> {
        Ok(self.limit(1).fetch()?.pop())
    }

    /// How many values there are.
    pub fn count(self) -> Result<u64> {
        self.total(Select::Count)?.count.ok_or(Error::HOST)
    }

    /// The sum of a property.
    pub fn sum(self, property: &str) -> Result<i128> {
        self.total(Select::Sum(property.into()))?
            .sum
            .ok_or(Error::HOST)
    }

    /// How many values there are and the sum of a property, from one read.
    pub fn count_and_sum(self, property: &str) -> Result<CountAndSum> {
        let Group {
            count: Some(count),
            sum: Some(sum),
            ..
        } = self.total(Select::CountAndSum(property.into()))?
        else {
            return Err(Error::HOST);
        };
        Ok(CountAndSum { count, sum })
    }

    /// A count or a sum for every group, in the order of the keys. See [`Self::group_by`].
    pub fn groups(mut self, select: Select) -> Result<Vec<Group>> {
        self.query.select = select;
        match ask(&HostRequest::QueryDocuments(self.query)) {
            HostResponse::Groups(groups) => Ok(groups),
            _ => Err(Error::HOST),
        }
    }

    /// The groups by their count, their sum or their average, the greatest first unless
    /// `ascending`. Needs an index that ranks by it, and a limit.
    pub fn ranking(self, select: Select, ascending: bool) -> Result<Vec<Group>> {
        let ranked_by = match &select {
            Select::Documents | Select::Count => COUNT_ORDER,
            Select::Sum(property) | Select::CountAndSum(property) | Select::Average(property) => {
                property
            }
        };
        self.order_by(ranked_by, ascending).groups(select)
    }

    fn total(mut self, select: Select) -> Result<Group> {
        // A total has no order, and asking for one would be refused.
        self.query.order_by = Vec::new();
        self.query.limit = None;
        self.groups(select)?.pop().ok_or(Error::HOST)
    }
}

/// How many values there are, and the sum of one of their properties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CountAndSum {
    /// How many.
    pub count: u64,
    /// Their sum.
    pub sum: i128,
}

impl CountAndSum {
    /// The average, rounded towards zero. `None` if there are no values.
    pub fn average(&self) -> Option<i128> {
        self.sum.checked_div(i128::from(self.count))
    }
}

impl ContractType for CountAndSum {
    fn describe() -> Type {
        let field = |name: &str, ty| ObjectField {
            name: name.into(),
            ty,
            options: vec![],
        };
        Type::Object {
            name: "CountAndSum".into(),
            fields: vec![
                field("count", u64::describe()),
                field("sum", i128::describe()),
            ],
        }
    }

    fn into_value(self) -> Value {
        let mut properties = Properties::default();
        put(&mut properties, "count", self.count);
        put(&mut properties, "sum", self.sum);
        Value::Map(properties)
    }

    fn from_value(value: Value) -> Result<Self> {
        let mut properties = object(value)?;
        Ok(Self {
            count: take(&mut properties, "count")?,
            sum: take(&mut properties, "sum")?,
        })
    }
}

/// A property an index sorts by. The macros implement it.
pub trait IndexField {
    /// Its type.
    type Value: ContractType;
    /// Its name.
    const NAME: &'static str;
}

/// An index that counts its documents.
pub trait CountsDocuments {}

/// An index that sums a property of its documents.
pub trait SumsProperty {
    /// The property.
    const PROPERTY: &'static str;
}

/// A search along one index `I`, whose fields without a condition are still `Fields`.
///
/// The conditions go through the fields in order: any number of [`eq`](Self::eq), and then at
/// most one range.
#[derive(Clone)]
pub struct IndexQuery<'c, T, I, Fields> {
    query: Query<'c, T>,
    index: PhantomData<(I, Fields)>,
}

impl<'c, T, I, Fields> IndexQuery<'c, T, I, Fields> {
    #[doc(hidden)]
    pub fn new(query: Query<'c, T>) -> Self {
        Self {
            query,
            index: PhantomData,
        }
    }
}

impl<'c, T: Persistent, I, F: IndexField, Rest> IndexQuery<'c, T, I, (F, Rest)> {
    /// Only values whose next field equals this.
    pub fn eq(self, value: impl Into<F::Value>) -> IndexQuery<'c, T, I, Rest> {
        IndexQuery::new(self.query.equal(F::NAME, value.into()))
    }

    /// Only values whose next field is one of these.
    pub fn one_of(self, values: Vec<F::Value>) -> IndexQuery<'c, T, I, Rest> {
        IndexQuery::new(
            self.query
                .condition(F::NAME, Operator::In, values)
                .order_by(F::NAME, true),
        )
    }

    /// Only values whose next field is at least this.
    pub fn at_least(self, value: impl Into<F::Value>) -> IndexQuery<'c, T, I, Range<F>> {
        self.range(Operator::GreaterThanOrEqual, value.into())
    }

    /// Only values whose next field is greater than this.
    pub fn above(self, value: impl Into<F::Value>) -> IndexQuery<'c, T, I, Range<F>> {
        self.range(Operator::GreaterThan, value.into())
    }

    /// Only values whose next field is at most this.
    pub fn at_most(self, value: impl Into<F::Value>) -> IndexQuery<'c, T, I, Range<F>> {
        self.range(Operator::LessThanOrEqual, value.into())
    }

    /// Only values whose next field is less than this.
    pub fn below(self, value: impl Into<F::Value>) -> IndexQuery<'c, T, I, Range<F>> {
        self.range(Operator::LessThan, value.into())
    }

    /// Only values whose next field lies between these, both included.
    pub fn between(
        self,
        first: impl Into<F::Value>,
        last: impl Into<F::Value>,
    ) -> IndexQuery<'c, T, I, Range<F>> {
        self.range(Operator::Between, vec![first.into(), last.into()])
    }

    /// Every value of the next field, the smallest first.
    pub fn ascending(self) -> IndexQuery<'c, T, I, Range<F>> {
        IndexQuery::new(self.query).ordered(true)
    }

    /// Every value of the next field, the greatest first.
    pub fn descending(self) -> IndexQuery<'c, T, I, Range<F>> {
        IndexQuery::new(self.query).ordered(false)
    }

    fn range(self, operator: Operator, value: impl ContractType) -> IndexQuery<'c, T, I, Range<F>> {
        IndexQuery::new(self.query.condition(F::NAME, operator, value)).ordered(true)
    }
}

/// The fields of a search that ended with a range over `F`, whose order can still be turned.
#[derive(Clone)]
pub struct Range<F>(PhantomData<F>);

impl<T: Persistent, I, F: IndexField> IndexQuery<'_, T, I, Range<F>> {
    /// Returns the greatest first.
    pub fn descending(self) -> Self {
        self.ordered(false)
    }

    fn ordered(mut self, ascending: bool) -> Self {
        self.query
            .query
            .order_by
            .retain(|order| order.property != F::NAME);
        self.query = self.query.order_by(F::NAME, ascending);
        self
    }
}

impl<T: Persistent, I, Fields> IndexQuery<'_, T, I, Fields> {
    /// Returns at most this many. The protocol caps it.
    pub fn limit(mut self, limit: u16) -> Self {
        self.query = self.query.limit(limit);
        self
    }

    /// Starts after this value.
    pub fn start_after(mut self, id: DocumentId) -> Self {
        self.query = self.query.start_after(id);
        self
    }

    /// The values, in the order of the index.
    pub fn fetch(self) -> Result<Vec<T>> {
        self.query.fetch()
    }

    /// The first value.
    pub fn first(self) -> Result<Option<T>> {
        self.query.first()
    }

    /// How many values there are.
    pub fn count(self) -> Result<u64>
    where
        I: CountsDocuments,
    {
        self.query.count()
    }

    /// The sum of the property the index sums.
    pub fn sum(self) -> Result<i128>
    where
        I: SumsProperty,
    {
        self.query.sum(I::PROPERTY)
    }

    /// How many values there are and the sum of the property the index sums, from one read.
    pub fn count_and_sum(self) -> Result<CountAndSum>
    where
        I: CountsDocuments + SumsProperty,
    {
        self.query.count_and_sum(I::PROPERTY)
    }
}
