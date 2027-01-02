//! The keys of Tenderdash's databases. They are made of numbers and strings in an encoding that
//! keeps their order, that of the Go package `orderedcode`.

pub(crate) const BLOCK_META: i64 = 0;
pub(crate) const BLOCK_PART: i64 = 1;
pub(crate) const COMMIT: i64 = 2;
/// The commit of the last block, whatever its height is.
pub(crate) const SEEN_COMMIT: i64 = 3;
pub(crate) const BLOCK_HASH: i64 = 4;
pub(crate) const VALIDATORS: i64 = 5;
pub(crate) const PARAMS: i64 = 6;
pub(crate) const RESPONSE: i64 = 7;
pub(crate) const STATE: i64 = 8;
pub(crate) const COMMITTED_EVIDENCE: i64 = 9;
pub(crate) const PENDING_EVIDENCE: i64 = 10;
pub(crate) const SEEN_COMMIT_AT: i64 = 13;
pub(crate) const WITNESS_PART: i64 = 15;
pub(crate) const WITNESS_STATUS: i64 = 16;
pub(crate) const WITNESS_NOT_HELD: i64 = 17;
pub(crate) const WITNESS_NOT_VALIDATED: i64 = 18;
/// From which height on the chain has a consensus version, since Tenderdash 3.
pub(crate) const VERSION_ACTIVATION: i64 = 19;

/// Encodes a number that is not negative.
fn number(key: &mut Vec<u8>, number: i64) {
    let bytes = (number as u64).to_be_bytes();
    let bits = 64 - (number as u64).leading_zeros() as usize;
    // Each byte holds seven bits of the number, as one goes for the length. The first one also
    // loses a bit to the sign.
    let length = (bits + 7) / 7;
    let mut encoded = [0; 10];
    encoded[2..].copy_from_slice(&bytes);
    let start = 10 - length;
    for bit in 0..length {
        encoded[start + bit / 8] |= 0x80 >> (bit % 8);
    }
    key.extend(&encoded[start..]);
}

/// Reads a number that [`number`] encoded, if it takes no more than 48 bits.
fn read_number(key: &[u8]) -> Option<(i64, &[u8])> {
    let first = *key.first()?;
    let length = first.leading_ones() as usize;
    if !(1..8).contains(&length) {
        return None;
    }
    let (encoded, rest) = key.split_at_checked(length)?;
    let start = i64::from(first & (0x7f >> length));
    let number = encoded[1..]
        .iter()
        .fold(start, |number, byte| (number << 8) | i64::from(*byte));
    Some((number, rest))
}

/// A key of numbers that are not negative.
pub(crate) fn key(numbers: &[i64]) -> Vec<u8> {
    let mut key = Vec::with_capacity(12);
    for part in numbers {
        number(&mut key, *part);
    }
    key
}

/// The number after the kind in a key.
pub(crate) fn height_in(key: &[u8]) -> Option<i64> {
    let (_, rest) = read_number(key)?;
    read_number(rest).map(|(height, _)| height)
}

/// The key of a height with a string behind it.
pub(crate) fn text_key(kind: i64, height: Option<i64>, text: &[u8]) -> Vec<u8> {
    let mut key = key(&[kind]);
    if let Some(height) = height {
        number(&mut key, height);
    }
    for byte in text {
        match byte {
            0 => key.extend([0, 0xff]),
            0xff => key.extend([0xff, 0]),
            byte => key.push(*byte),
        }
    }
    key.extend([0, 1]);
    key
}

/// The height and the string in a key that [`text_key`] gave.
pub(crate) fn read_text_key(key: &[u8]) -> Option<(i64, Vec<u8>)> {
    let (_, rest) = read_number(key)?;
    let (height, rest) = read_number(rest)?;
    let mut text = Vec::new();
    let mut bytes = rest.iter();
    loop {
        match *bytes.next()? {
            0 => match bytes.next()? {
                1 => break,
                _ => text.push(0),
            },
            0xff => {
                bytes.next()?;
                text.push(0xff);
            }
            byte => text.push(byte),
        }
    }
    Some((height, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_encode_numbers_as_tenderdash_does() {
        for (value, encoded) in [
            (0, "80"),
            (1, "81"),
            (63, "bf"),
            (64, "c040"),
            (255, "c0ff"),
            (8191, "dfff"),
            (8192, "e02000"),
            (734_767, "eb362f"),
            (1 << 20, "f0100000"),
            ((1 << 48) - 1, "feffffffffffff"),
            (1 << 48, "ff01000000000000"),
            (i64::MAX, "ffc07fffffffffffffff"),
        ] {
            let mut key = Vec::new();
            number(&mut key, value);
            assert_eq!(hex::encode(&key), encoded, "{value}");
            if value < 1 << 48 {
                assert_eq!(read_number(&key), Some((value, [].as_slice())));
            }
        }
    }

    #[test]
    fn should_read_the_strings_it_wrote() {
        let text = [0, 1, 0xff, 7, 0, 0xff, 0xff, 1];
        let key = text_key(COMMITTED_EVIDENCE, Some(300), &text);
        assert_eq!(read_text_key(&key), Some((300, text.to_vec())));
        assert_eq!(height_in(&key), Some(300));
        assert_eq!(read_text_key(&key[..key.len() - 1]), None);
    }
}
