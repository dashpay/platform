use prost_types::Timestamp;

/// Nanoseconds in a millisecond.
pub const MILLISECOND: i64 = 1_000_000;
/// Nanoseconds in a second.
pub const SECOND: i64 = 1_000 * MILLISECOND;

/// A point in time: nanoseconds since 1970, which can lie before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i128);

impl Time {
    /// The time after `nanos` nanoseconds, or before for a negative number.
    pub fn plus(self, nanos: i64) -> Self {
        Self(self.0 + i128::from(nanos))
    }

    /// The nanoseconds from `earlier` to this time, held to what 64 bits can express.
    pub fn since(self, earlier: Self) -> i64 {
        (self.0 - earlier.0).clamp(i64::MIN.into(), i64::MAX.into()) as i64
    }

    /// The time cut to a millisecond, the precision of the times validators sign.
    pub fn canonical(self) -> Self {
        Self(self.0 - self.0.rem_euclid(MILLISECOND.into()))
    }

    /// Whole milliseconds since 1970.
    pub fn millis(self) -> i64 {
        self.0.div_euclid(MILLISECOND.into()) as i64
    }
}

impl From<Timestamp> for Time {
    fn from(time: Timestamp) -> Self {
        Self(i128::from(time.seconds) * i128::from(SECOND) + i128::from(time.nanos))
    }
}

impl From<Time> for Timestamp {
    fn from(time: Time) -> Self {
        Self {
            seconds: time.0.div_euclid(SECOND.into()) as i64,
            nanos: time.0.rem_euclid(SECOND.into()) as i32,
        }
    }
}
