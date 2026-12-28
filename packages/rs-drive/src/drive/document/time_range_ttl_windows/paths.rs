use crate::drive::RootTree;
use dpp::data_contract::document_type::DocumentPropertyType;
use dpp::prelude::TimestampMillis;
use dpp::version::PlatformVersion;

/// The key of the queue of windows under `Misc`. Protocol version 16.
pub const TIME_RANGE_TTL_WINDOWS_KEY: &[u8; 1] = b"W";

/// The trees on the path from the root of the state to an entry of the queue of windows:
/// `Misc` and the queue, the length of [`time_range_ttl_windows_path`]. What the removal of
/// an entry costs depends on it, so the write that prepays it and the cost a client is
/// quoted both read it here.
pub const TIME_RANGE_TTL_WINDOWS_PATH_LEVELS: u64 = 2;

/// The byte between the document type name and the grid level key in a queue key. Neither
/// holds it: a document type name is letters, digits, `-` and `_`, and a grid level key is a
/// property name, `#` and digits.
const GRID_SEPARATOR: u8 = 0;

/// The path of the queue of windows
pub fn time_range_ttl_windows_path() -> [&'static [u8]; 2] {
    [
        Into::<&[u8; 1]>::into(RootTree::Misc),
        TIME_RANGE_TTL_WINDOWS_KEY,
    ]
}

/// The path of the queue of windows, as a vector
pub fn time_range_ttl_windows_path_vec() -> Vec<Vec<u8>> {
    vec![
        Into::<&[u8; 1]>::into(RootTree::Misc).to_vec(),
        TIME_RANGE_TTL_WINDOWS_KEY.to_vec(),
    ]
}

/// The start of the window a key under a grid's level names, when it names one: only an
/// exactly 8-byte key is a window's start. The entry of documents without the timestamp
/// (the empty key) and raw keys name no window, never expire and are never queued. The one
/// definition of a window key, read by the walkers, the queue and the cost quote.
pub fn window_start_of_key(key: &[u8]) -> Option<TimestampMillis> {
    (key.len() == 8)
        .then(|| DocumentPropertyType::decode_date_timestamp(key))
        .flatten()
}

/// What the entry of a window in the queue holds: how long the windows of its grid live, in
/// milliseconds as a big endian `u64`, from generation 1 of `add_time_range_ttl_write_operations` on.
/// Before that it holds nothing.
pub fn time_range_ttl_window_value(ttl_ms: u64, platform_version: &PlatformVersion) -> Vec<u8> {
    let methods = &platform_version.drive.methods.document.time_range_ttl;
    match methods.add_time_range_ttl_write_operations {
        None | Some(0) => vec![],
        Some(_) => ttl_ms.to_be_bytes().to_vec(),
    }
}

/// The length of the queue key of a window of the grid at `grid_level_key` of the document
/// type `document_type_name`: what [`TimeRangeTtlWindowEntry::to_key`] writes, the expiry
/// time, then what [`time_range_ttl_grid_key`] writes. Counted without building the key; a
/// test holds it to `to_key`.
pub fn time_range_ttl_window_key_len(document_type_name: &str, grid_level_key: &[u8]) -> usize {
    8 + 32 + document_type_name.len() + 1 + grid_level_key.len()
}

/// The grid a queue entry names: one `timeRange` level of one document type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeRangeTtlWindowEntry {
    /// When the window expires: its start plus the grid's time to live
    pub expires_at_ms: TimestampMillis,
    /// The contract of the document type
    pub contract_id: [u8; 32],
    /// The name of the document type
    pub document_type_name: String,
    /// The key of the grid's level under the document type: the property name qualified
    /// with the grid (`TimeRangeTransform::storage_key`)
    pub grid_level_key: Vec<u8>,
}

/// What follows the expiry time in a queue key: the grid.
pub fn time_range_ttl_grid_key(
    contract_id: &[u8; 32],
    document_type_name: &str,
    grid_level_key: &[u8],
) -> Vec<u8> {
    let mut key = Vec::with_capacity(32 + document_type_name.len() + 1 + grid_level_key.len());
    key.extend_from_slice(contract_id);
    key.extend_from_slice(document_type_name.as_bytes());
    key.push(GRID_SEPARATOR);
    key.extend_from_slice(grid_level_key);
    key
}

impl TimeRangeTtlWindowEntry {
    /// The entry's key in the queue: the expiry time as a big endian u64, so the entries
    /// sort by time, then the grid.
    pub fn to_key(&self) -> Vec<u8> {
        let mut key = self.expires_at_ms.to_be_bytes().to_vec();
        key.extend(time_range_ttl_grid_key(
            &self.contract_id,
            &self.document_type_name,
            &self.grid_level_key,
        ));
        key
    }

    /// Reads a queue key back, `None` if it is not one.
    pub fn from_key(key: &[u8]) -> Option<Self> {
        let (expires_at, rest) = key.split_first_chunk::<8>()?;
        let (contract_id, rest) = rest.split_first_chunk::<32>()?;
        let separator = rest.iter().position(|byte| *byte == GRID_SEPARATOR)?;
        let (name, grid_level_key) = rest.split_at(separator);
        let grid_level_key = grid_level_key.get(1..)?;
        if name.is_empty() || grid_level_key.is_empty() {
            return None;
        }
        Some(Self {
            expires_at_ms: TimestampMillis::from_be_bytes(*expires_at),
            contract_id: *contract_id,
            document_type_name: String::from_utf8(name.to_vec()).ok()?,
            grid_level_key: grid_level_key.to_vec(),
        })
    }
}

/// The largest queue key: the time, the contract id, a document type name of 64 bytes, the
/// separator, and a grid level key of a system timestamp's name (at most `$transferredAt`)
/// with three numbers of at most 20 digits.
pub const MAX_TIME_RANGE_TTL_WINDOW_KEY_SIZE: u8 = 8 + 32 + 64 + 1 + 14 + 3 * 21;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_count_the_trees_on_the_path_to_a_queue_entry() {
        assert_eq!(
            TIME_RANGE_TTL_WINDOWS_PATH_LEVELS,
            time_range_ttl_windows_path().len() as u64
        );
        assert_eq!(
            TIME_RANGE_TTL_WINDOWS_PATH_LEVELS,
            time_range_ttl_windows_path_vec().len() as u64
        );
    }

    #[test]
    fn should_read_a_queue_key_back() {
        let entry = TimeRangeTtlWindowEntry {
            expires_at_ms: 1_700_000_000_000,
            contract_id: [7; 32],
            document_type_name: "like-v2_a".to_string(),
            grid_level_key: b"$createdAt#3600#600#30".to_vec(),
        };
        assert_eq!(
            TimeRangeTtlWindowEntry::from_key(&entry.to_key()),
            Some(entry)
        );
    }

    #[test]
    fn should_give_the_length_of_the_queue_key_it_writes() {
        let entry = TimeRangeTtlWindowEntry {
            expires_at_ms: 1_700_000_000_000,
            contract_id: [7; 32],
            document_type_name: "post".to_string(),
            grid_level_key: b"$createdAt#3600#600".to_vec(),
        };
        assert_eq!(
            time_range_ttl_window_key_len(&entry.document_type_name, &entry.grid_level_key),
            entry.to_key().len()
        );
    }

    #[test]
    fn should_read_a_window_start_only_from_an_eight_byte_key() {
        let start = 1_700_000_000_000u64;
        assert_eq!(
            window_start_of_key(&DocumentPropertyType::encode_date_timestamp(start)),
            Some(start)
        );
        assert_eq!(window_start_of_key(&[]), None);
        assert_eq!(window_start_of_key(&[1; 7]), None);
    }

    #[test]
    fn should_sort_queue_keys_by_expiry_time_first() {
        let key = |expires_at_ms, contract_id| {
            TimeRangeTtlWindowEntry {
                expires_at_ms,
                contract_id,
                document_type_name: "post".to_string(),
                grid_level_key: b"$createdAt#24#1".to_vec(),
            }
            .to_key()
        };
        assert!(key(255, [255; 32]) < key(256, [0; 32]));
    }

    #[test]
    fn should_refuse_a_key_that_names_no_grid() {
        assert_eq!(TimeRangeTtlWindowEntry::from_key(&[0; 39]), None);
        let mut without_separator = vec![0; 40];
        without_separator.extend_from_slice(b"post");
        assert_eq!(TimeRangeTtlWindowEntry::from_key(&without_separator), None);
        let mut without_level = without_separator.clone();
        without_level.push(0);
        assert_eq!(TimeRangeTtlWindowEntry::from_key(&without_level), None);
    }
}
