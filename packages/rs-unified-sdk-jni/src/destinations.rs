//! Typed Platform-address destinations across JNI: the row BLOBs the
//! Kotlin `*Typed` wrappers encode, and their views as the
//! `platform-wallet-ffi` destination structs.
//!
//! A destination is a `PlatformAddress`'s storage bytes (the type byte and
//! the hash, 21 bytes for a P2PKH or P2SH address and 33 for a P2PQKH or
//! P2PQSH one), carried with its length. This module only frames the rows:
//! it never reads the type byte or checks a length against it. The FFI
//! decodes each destination with `PlatformAddress::from_bytes_exact`, and the
//! wallet and the protocol decide which address types may be credited.

use jni::objects::JByteArray;
use jni::JNIEnv;
use platform_wallet_ffi::{
    PlatformAddressDestinationCreditFFI, PlatformAddressDestinationFFI,
    PlatformAddressDestinationFundingFFI,
};

use crate::support::throw_sdk_exception;

/// One destination row with its credits: the address's storage bytes and
/// the credits paid to it.
pub(crate) type DestinationCreditRow = (Vec<u8>, u64);

/// One funding row: the address's storage bytes and its explicit credits,
/// or `None` for the remainder recipient.
pub(crate) type DestinationFundingRow = (Vec<u8>, Option<u64>);

/// The fewest bytes a destination-credit row takes: its address-length byte
/// and its `u64` credits, around an address of any length (even none). A
/// framing bound only: which lengths form an address is the FFI's to judge.
const MIN_CREDIT_ROW_BYTES: usize = 1 + 8;

/// The fewest bytes a destination-funding row takes: a credit row's, and
/// its `hasCredits` byte.
const MIN_FUNDING_ROW_BYTES: usize = MIN_CREDIT_ROW_BYTES + 1;

/// Reads a big-endian BLOB front to back; every read names `field` and the
/// row in its error.
struct Cursor<'a> {
    bytes: &'a [u8],
    field: &'a str,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], String> {
        if self.bytes.len() < n {
            return Err(format!("{} truncated at {what}", self.field));
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }

    /// Read the row count, refusing one the remaining bytes cannot hold when
    /// every row takes at least `min_row_bytes`, so a malformed count never
    /// sizes an allocation past what the frame supports.
    fn row_count(&mut self, min_row_bytes: usize) -> Result<usize, String> {
        let count = self.take(4, "the row count")?;
        let count = u32::from_be_bytes([count[0], count[1], count[2], count[3]]) as usize;
        if count > self.bytes.len() / min_row_bytes {
            return Err(format!(
                "{} claims {count} rows but body is too short",
                self.field
            ));
        }
        Ok(count)
    }

    fn address(&mut self, row: usize) -> Result<Vec<u8>, String> {
        let len = self.take(1, &format!("row {row} address length"))?[0] as usize;
        Ok(self.take(len, &format!("row {row} address"))?.to_vec())
    }

    fn credits(&mut self, row: usize) -> Result<u64, String> {
        let bytes = self.take(8, &format!("row {row} credits"))?;
        let mut be = [0u8; 8];
        be.copy_from_slice(bytes);
        let credits = u64::from_be_bytes(be);
        // The Kotlin encoder writes this field from a signed long; a set
        // sign bit means a negative amount crossed the boundary.
        if credits & (1 << 63) != 0 {
            return Err(format!(
                "{} row {row} credits amount out of range",
                self.field
            ));
        }
        Ok(credits)
    }
}

/// Parse a destination-credit BLOB. Layout (big-endian): `u32 rowCount`
/// then per row `u8 addressLen, u8[addressLen] address, u64 credits`, the
/// address in storage form. Bytes after the last row are ignored. `field`
/// names the BLOB in errors, which never echo an address or an amount.
pub(crate) fn parse_destination_credit_rows(
    bytes: &[u8],
    field: &str,
) -> Result<Vec<DestinationCreditRow>, String> {
    let mut cursor = Cursor { bytes, field };
    let count = cursor.row_count(MIN_CREDIT_ROW_BYTES)?;
    let mut rows = Vec::with_capacity(count);
    for row in 0..count {
        let address = cursor.address(row)?;
        let credits = cursor.credits(row)?;
        rows.push((address, credits));
    }
    Ok(rows)
}

/// Parse a destination-funding BLOB. Layout (big-endian): `u32 rowCount`
/// then per row `u8 addressLen, u8[addressLen] address, u8 hasCredits (0/1),
/// u64 credits`; a row with `hasCredits = 0` is the remainder recipient and
/// its credits are ignored. Bytes after the last row are ignored.
pub(crate) fn parse_destination_funding_rows(
    bytes: &[u8],
    field: &str,
) -> Result<Vec<DestinationFundingRow>, String> {
    let mut cursor = Cursor { bytes, field };
    let count = cursor.row_count(MIN_FUNDING_ROW_BYTES)?;
    let mut rows = Vec::with_capacity(count);
    for row in 0..count {
        let address = cursor.address(row)?;
        let has_credits = cursor.take(1, &format!("row {row} hasCredits"))?[0] != 0;
        let credits = cursor.credits(row)?;
        rows.push((address, has_credits.then_some(credits)));
    }
    Ok(rows)
}

/// Write `rows` as the destination-funding BLOB [`parse_destination_funding_rows`]
/// reads, in their order; the remainder is written with `hasCredits = 0`. The
/// addresses are ones the wallet hands out, 21 or 33 bytes, so each length
/// fits its byte.
pub(crate) fn encode_destination_funding_rows(rows: &[DestinationFundingRow]) -> Vec<u8> {
    let mut blob = (rows.len() as u32).to_be_bytes().to_vec();
    for (address, credits) in rows {
        blob.push(address.len() as u8);
        blob.extend_from_slice(address);
        blob.push(u8::from(credits.is_some()));
        blob.extend_from_slice(&credits.unwrap_or(0).to_be_bytes());
    }
    blob
}

/// Parse an address BLOB: the destination rows without credits. Layout
/// (big-endian): `u32 rowCount` then per row `u8 addressLen,
/// u8[addressLen] address`, the address in storage form. Bytes after the
/// last row are ignored.
pub(crate) fn parse_address_rows(bytes: &[u8], field: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut cursor = Cursor { bytes, field };
    // The fewest bytes an address row takes is its length byte.
    let count = cursor.row_count(1)?;
    (0..count).map(|row| cursor.address(row)).collect()
}

/// Read a Java `byte[]` and parse it with `parse`; throws and returns `None`
/// on a null array or a malformed BLOB.
pub(crate) fn decode_rows<T>(
    env: &mut JNIEnv,
    arr: &JByteArray,
    field: &str,
    parse: fn(&[u8], &str) -> Result<Vec<T>, String>,
) -> Option<Vec<T>> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} was null/invalid"));
            return None;
        }
    };
    match parse(&bytes, field) {
        Ok(rows) => Some(rows),
        Err(message) => {
            throw_sdk_exception(env, 1, &message);
            None
        }
    }
}

/// `address` as an FFI destination borrowing its bytes.
fn destination(address: &[u8]) -> PlatformAddressDestinationFFI {
    PlatformAddressDestinationFFI {
        bytes: address.as_ptr(),
        len: address.len(),
    }
}

/// `rows` as FFI credit destinations. They borrow the rows' bytes, so the
/// rows must outlive every use of the returned values.
pub(crate) fn credit_destinations(
    rows: &[DestinationCreditRow],
) -> Vec<PlatformAddressDestinationCreditFFI> {
    rows.iter()
        .map(|(address, credits)| PlatformAddressDestinationCreditFFI {
            destination: destination(address),
            credits: *credits,
        })
        .collect()
}

/// `rows` as FFI funding recipients. They borrow the rows' bytes, so the
/// rows must outlive every use of the returned values.
pub(crate) fn funding_destinations(
    rows: &[DestinationFundingRow],
) -> Vec<PlatformAddressDestinationFundingFFI> {
    rows.iter()
        .map(|(address, credits)| PlatformAddressDestinationFundingFFI {
            destination: destination(address),
            has_credits: credits.is_some(),
            credits: credits.unwrap_or(0),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;
    use platform_wallet_ffi::{parse_destination_credits, parse_destination_fundings};

    fn credit_row(address: &[u8], credits: u64) -> Vec<u8> {
        let mut row = vec![address.len() as u8];
        row.extend_from_slice(address);
        row.extend_from_slice(&credits.to_be_bytes());
        row
    }

    fn blob(rows: &[Vec<u8>]) -> Vec<u8> {
        let mut blob = (rows.len() as u32).to_be_bytes().to_vec();
        for row in rows {
            blob.extend_from_slice(row);
        }
        blob
    }

    /// A 21-byte P2PKH row and a 33-byte P2PQKH row cross the BLOB and the
    /// FFI view unchanged and decode to the addresses they name: the frame
    /// carries each length, so neither form is cut or padded.
    #[test]
    fn should_carry_21_and_33_byte_destinations_to_the_addresses_they_name() {
        let p2pkh = PlatformAddress::P2pkh([0x11; 20]);
        let p2pqkh = PlatformAddress::P2pqkh([0x22; 32]);
        let bytes = blob(&[
            credit_row(&p2pkh.to_bytes(), 5),
            credit_row(&p2pqkh.to_bytes(), 7),
        ]);

        let rows = parse_destination_credit_rows(&bytes, "outputsBlob").expect("parse");
        assert_eq!(
            rows,
            vec![(p2pkh.to_bytes(), 5), (p2pqkh.to_bytes(), 7)],
            "rows keep each address's bytes and credits"
        );

        let ffi = credit_destinations(&rows);
        let decoded =
            unsafe { parse_destination_credits(ffi.as_ptr(), ffi.len()) }.expect("decode");
        assert_eq!(decoded.get(&p2pkh), Some(&5));
        assert_eq!(decoded.get(&p2pqkh), Some(&7));
    }

    /// The frame does not read the type byte: a row whose bytes are no
    /// address passes the JNI layer and is refused by the FFI's decode.
    #[test]
    fn should_pass_a_malformed_address_through_to_the_ffi_that_refuses_it() {
        let bytes = blob(&[credit_row(&[0x02; 21], 5)]);
        let rows = parse_destination_credit_rows(&bytes, "outputsBlob").expect("frame is fine");
        let ffi = credit_destinations(&rows);
        let error = unsafe { parse_destination_credits(ffi.as_ptr(), ffi.len()) }
            .expect_err("a type byte 0x02 with a 20-byte hash is no address");
        assert!(error.contains("invalid platform address"), "{error}");
    }

    #[test]
    fn should_mark_the_remainder_by_its_has_credits_byte() {
        let remainder = PlatformAddress::P2pqkh([0x33; 32]);
        let payee = PlatformAddress::P2pqsh([0x44; 32]);
        let mut remainder_row = vec![33];
        remainder_row.extend_from_slice(&remainder.to_bytes());
        remainder_row.push(0);
        remainder_row.extend_from_slice(&99u64.to_be_bytes());
        let mut payee_row = vec![33];
        payee_row.extend_from_slice(&payee.to_bytes());
        payee_row.push(1);
        payee_row.extend_from_slice(&700u64.to_be_bytes());

        let rows =
            parse_destination_funding_rows(&blob(&[remainder_row, payee_row]), "r").expect("parse");
        assert_eq!(rows[0], (remainder.to_bytes(), None));
        assert_eq!(rows[1], (payee.to_bytes(), Some(700)));

        let ffi = funding_destinations(&rows);
        let decoded =
            unsafe { parse_destination_fundings(ffi.as_ptr(), ffi.len()) }.expect("decode");
        assert_eq!(decoded.get(&remainder), Some(&None));
        assert_eq!(decoded.get(&payee), Some(&Some(700)));
    }

    /// Rows written for Kotlin read back unchanged through the frame Kotlin
    /// writes: a 21- and a 33-byte address, explicit credits and the
    /// remainder.
    #[test]
    fn should_write_funding_rows_the_parser_reads_back() {
        let rows = vec![
            (PlatformAddress::P2pkh([0x11; 20]).to_bytes(), Some(700)),
            (PlatformAddress::P2pqkh([0x22; 32]).to_bytes(), Some(5)),
            (PlatformAddress::P2pqkh([0x33; 32]).to_bytes(), None),
        ];
        let encoded = encode_destination_funding_rows(&rows);
        assert_eq!(encoded.len(), 4 + (1 + 21 + 9) + 2 * (1 + 33 + 9));
        assert_eq!(
            parse_destination_funding_rows(&encoded, "recipients"),
            Ok(rows)
        );
    }

    #[test]
    fn should_refuse_a_truncated_or_oversized_blob() {
        let full = blob(&[credit_row(&PlatformAddress::P2pqkh([1; 32]).to_bytes(), 5)]);
        for cut in [0, 3, 4, 5, 20, full.len() - 1] {
            assert!(
                parse_destination_credit_rows(&full[..cut], "outputsBlob").is_err(),
                "cut at {cut}"
            );
        }
        let mut claims_too_many = u32::MAX.to_be_bytes().to_vec();
        claims_too_many.extend_from_slice(&[0; 8]);
        let error = parse_destination_credit_rows(&claims_too_many, "outputsBlob")
            .expect_err("count over the body");
        assert!(error.contains("too short"), "{error}");
    }

    /// A row count the body could hold at one byte per row, but not at the
    /// fewest bytes a row takes (9 for a credit row, 10 for a funding row),
    /// is refused before any row is reserved; a count the body can hold at
    /// that width is framed, row by row.
    #[test]
    fn should_bound_the_row_count_by_the_smallest_row() {
        let claims = |count: u32, body: usize| {
            let mut blob = count.to_be_bytes().to_vec();
            blob.extend(std::iter::repeat_n(0u8, body));
            blob
        };

        // 20 body bytes hold at most two 9-byte credit rows.
        let error = parse_destination_credit_rows(&claims(3, 20), "outputsBlob")
            .expect_err("three rows cannot fit 20 bytes");
        assert!(error.contains("too short"), "{error}");
        // Two empty-address credit rows fit 18 bytes exactly.
        let rows =
            parse_destination_credit_rows(&claims(2, 18), "outputsBlob").expect("two minimal rows");
        assert_eq!(rows, vec![(Vec::new(), 0), (Vec::new(), 0)]);

        // 19 body bytes hold one 10-byte funding row, not two.
        let error = parse_destination_funding_rows(&claims(2, 19), "recipientsBlob")
            .expect_err("two funding rows cannot fit 19 bytes");
        assert!(error.contains("too short"), "{error}");
        let rows = parse_destination_funding_rows(&claims(1, 10), "recipientsBlob")
            .expect("one minimal row");
        assert_eq!(rows, vec![(Vec::new(), None)]);

        // No rows frame as an empty list, which goes on to Rust's payment
        // API to judge.
        assert_eq!(
            parse_destination_credit_rows(&claims(0, 0), "outputsBlob"),
            Ok(Vec::new())
        );
    }

    #[test]
    fn should_refuse_a_negative_credit_amount() {
        let bytes = blob(&[credit_row(&[0; 21], 1 << 63)]);
        let error = parse_destination_credit_rows(&bytes, "outputsBlob").expect_err("negative");
        assert!(error.contains("out of range"), "{error}");
    }
}
