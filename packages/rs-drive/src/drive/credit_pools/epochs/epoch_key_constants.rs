/// Archive fees spread to this epoch.
pub const KEY_POOL_ARCHIVE_FEES: &[u8; 1] = b"a";
/// Epoch archive fee key as a byte.
pub const KEY_POOL_ARCHIVE_FEES_U8: u8 = b'a';

/// Processing fee pool key
pub const KEY_POOL_PROCESSING_FEES: &[u8; 1] = b"p"; // 112
/// Processing fee pool key as u8
pub const KEY_POOL_PROCESSING_FEES_U8: u8 = b'p';

/// Storage fee pool key
pub const KEY_POOL_STORAGE_FEES: &[u8; 1] = b"s"; // 115
/// Storage fee pool key as u8
pub const KEY_POOL_STORAGE_FEES_U8: u8 = b's';

/// Start time key
pub const KEY_START_TIME: &[u8; 1] = b"t"; // 116
/// Start time key as u8
pub const KEY_START_TIME_U8: u8 = b't';

/// Epoch's protocol version key
pub const KEY_PROTOCOL_VERSION: &[u8; 1] = b"v"; // 118
/// Epoch's protocol version key as u8
pub const KEY_PROTOCOL_VERSION_U8: u8 = b'v';

/// Start block height key
pub const KEY_START_BLOCK_HEIGHT: &[u8; 1] = b"h"; // 104
/// Start block height key as u8
pub const KEY_START_BLOCK_HEIGHT_U8: u8 = b'h';

/// Start block core chain locked height key
pub const KEY_START_BLOCK_CORE_HEIGHT: &[u8; 1] = b"c"; // 99
/// Start block core chain locked height key as u8
pub const KEY_START_BLOCK_CORE_HEIGHT_U8: u8 = b'c';

/// Proposers key
pub const KEY_PROPOSERS: &[u8; 1] = b"m"; // 109
/// Proposers key as u8
pub const KEY_PROPOSERS_U8: u8 = b'm';

/// Fee multiplier key
pub const KEY_FEE_MULTIPLIER: &[u8; 1] = b"x"; // 120
/// Fee multiplier key as u8
pub const KEY_FEE_MULTIPLIER_U8: u8 = b'x';

/// Gives information about a finished epoch
pub const KEY_FINISHED_EPOCH_INFO: &[u8; 1] = b"f"; // 102
/// Gives information about a finished epoch
pub const KEY_FINISHED_EPOCH_INFO_U8: u8 = b'f';
