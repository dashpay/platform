//! The module that knows how points are counted.
//!
//! It holds no state and offers no method to the outside. A version that changes the rules
//! replaces this module and keeps the bytes of the other one.

#![no_std]

use dash_sdk_contract::prelude::*;

/// The points would leave the range the contract allows.
pub const OUT_OF_RANGE: Error = Error::new(1, "the points are out of range");

#[entry(internal)]
pub fn add_points(current: i64, delta: i64, limit: i64) -> Result<i64> {
    let points = current.checked_add(delta).ok_or(Error::ARITHMETIC)?;
    ensure!((0..=limit).contains(&points), OUT_OF_RANGE);
    Ok(points)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_keep_points_in_range() {
        assert_eq!(add_points(1, 2, 3), Ok(3));
        assert_eq!(add_points(1, 3, 3), Err(OUT_OF_RANGE));
        assert_eq!(add_points(1, -2, 3), Err(OUT_OF_RANGE));
        assert_eq!(add_points(i64::MAX, 1, 3), Err(Error::ARITHMETIC));
    }
}
