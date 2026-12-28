/// Archive fee distribution pool. A new root key, item or tree, must sort below
/// 0x0100, the smallest two-byte epoch key, never between two epochs. GroveDB
/// returns non-tree items directly even with a subquery, so an interleaved item
/// would shift positional storage fee reads. Any interleaved key would also take
/// a row of the limit of a proved `getEpochsInfo` page and leave its last epoch
/// out. The keys `l`, `p`, `s` and `u` predate this rule and keep their places.
///
/// A tree below 0x0100 must not hold the keys `c`, `h`, `t`, `v` or `x`: they
/// name the epoch fields `getEpochsInfo` reads, and released clients would take
/// them for the fields of an epoch and refuse the proof.
pub const KEY_ARCHIVE_FEE_POOL: &[u8; 1] = &[0x00];
/// Archive fee distribution pool key as a byte.
pub const KEY_ARCHIVE_FEE_POOL_U8: u8 = 0x00;

/// Storage fee pool key
pub const KEY_STORAGE_FEE_POOL: &[u8; 1] = b"s";

/// Storage fee pool key
pub const KEY_STORAGE_FEE_POOL_U8: u8 = b's';
/// Unpaid epoch index key
pub const KEY_UNPAID_EPOCH_INDEX: &[u8; 1] = b"u";
/// Unpaid epoch index key
pub const KEY_UNPAID_EPOCH_INDEX_U8: u8 = b'u';
/// Pending refunds that will be deducted from epoch storage fee pools
pub const KEY_PENDING_EPOCH_REFUNDS: &[u8; 1] = b"p";
/// Pending refunds that will be deducted from epoch storage fee pools
pub const KEY_PENDING_EPOCH_REFUNDS_U8: u8 = b'p';
/// Storage fees for storage that lives a known number of epochs, by the epoch they were
/// collected in and that number (protocol version 14, document time to live), waiting to be
/// spread over those epochs
pub const KEY_LIFETIME_STORAGE_FEE_POOLS: &[u8; 1] = b"l";
