use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * A contract create or update takes up to 112,000 bytes, leaving room around a
///   100,000-byte contract for its group registration, memberships and signature.
///   All other transitions take up to 65,535 bytes, keeping their counts and lengths
///   within 16 bits. Through protocol version 15 all transitions take up to 20,480.
/// * Expanded definitions: the typed definitions of a contract's document types, every `$ref`
///   to one of its definitions counted at the size that definition expands to, take at most
///   262,144 bytes (`max_expanded_definitions_size`, `None` before).
///   A definition shared through `$defs` is built into every document
///   type that refers to it, so a contract within its size can be built into far more.
/// * Values on elected moderation: one value of a document takes at most 64,000 bytes
///   (`max_elected_moderated_field_value_size`, `None` before) in place of the 5,120 of
///   `max_field_value_size`, on a document type an elected moderation team can delete any
///   document of at any time, except the values a deletion keeps public. Every other document
///   type, and every kept value, keeps 5,120.
/// * Post-quantum platform addresses: a `P2pqsh` address is the hash of a set of at most 16
///   keys (`max_p2pqsh_keys`, `None` before). A witness that spends from one lists every key
///   of its set, and one listing more is refused as a witness that does not verify.
/// * Temporary classical keys: an ECDSA_P384 key that may be added only because it has an
///   expiry lasts at most 14 days from the block that adds it or moves its expiry later (`max_temporary_classical_key_lifetime_ms`, `None` before), and carries a
///   total budget of at most 10 Dash (`max_temporary_classical_key_budget`, `None` before).
///   Before protocol version 16 any expiry after the block time is accepted and a budget is
///   optional.
/// * Withdrawals: one withdrawal pays out at most 4000 Dash (`max_withdrawal_amount`, 500 Dash
///   before), on the identity, the address and the shielded path alike. Protocol version 16
///   applies the limit after the Core fee (`max_withdrawal_amount_with_core_fee` `Some(0)`),
///   so a withdrawal of 4000 Dash plus that fee pays out exactly 4000 Dash, the collateral of
///   an evonode; up to protocol version 15 it limits the amount before the fee.
/// * Withdrawal destination: an identity withdrawing without an output script may hold
///   up to 256 TRANSFER keys (`max_transfer_keys_read_for_withdrawal`, `None` before).
///   The lookup reads one extra key to detect and refuse identities above the limit.
/// * Pooling: the Core-anchored limit admits a withdrawal larger than
///   `core_credit_pool_unlock_limit_percent` (15) of Core's credit pool, and than
///   `core_credit_pool_unlock_limit_floor` (1500 Dash, which may not rise above Core's 2000),
///   only once the pool has grown: a 4000 Dash withdrawal needs a pool of about 26,667 Dash.
///   A withdrawal that reserves more than that floor is therefore accepted only while Platform
///   holds at least 50,000 Dash of credits (`large_withdrawal_min_total_credits`, `None`
///   before), and refused without a fee otherwise.
///   `pool_withdrawals_into_transactions_queue` 3 passes over a withdrawal that does not fit
///   and pools the ones behind it, among the first 16 queued withdrawals it reads per block
///   (`withdrawal_pooling_candidates_per_block_limit`, `None` before): the 4 it may pool
///   (`withdrawal_transactions_per_block_limit`), the 6 that can be larger than 15% of Core's
///   credit pool at once, and 6 to spare.
/// * Private document entries: a private document type may declare entries of up to 16,384
///   bytes (`max_private_document_entry_size`, 4096 before), so that an entry can hold a key
///   encapsulation and a post-quantum signature beside its payload: an ML_KEM_768_ECDH_P384
///   ciphertext is 1,137 bytes, an ML_DSA_65 signature 3,309. Three entries of 16,384 bytes
///   fit one transition of 65,535 bytes. A store of 16,384-byte entries keeps 32 of them to a chunk
///   (chunk power 5), within the chunk powers the store limits already admit, and GroveDB takes
///   a stored entry of up to 65,535 bytes. Each entry pays its bytes at the storage rate, so a
///   larger entry costs its writer what it adds for every reader to download.
/// * Private document buckets: a private document type may hold its entries in up to 256
///   buckets (`max_private_document_buckets`, `None` before), each a store of its own, so that a
///   reader downloads only the buckets it needs. 256 is the most the layout takes: a bucket is
///   the store at the one-byte key of its index under the type. The private types of one
///   contract hold at most 1024 stores together (`max_private_document_stores_per_contract`,
///   `None` before), which bounds what admitting a contract builds: about 30 bytes of a
///   contract declare a type of 256 buckets, so the size of a contract alone would let one
///   carry over 500,000 stores.
/// * Private document targets: one `PrivateDocumentCreateFromShieldedPool` of version 1 may
///   append to up to 4 stores (`max_private_document_targets_per_transition`, `None` before),
///   each a bucket of a private type of a contract, under one bundle. Entries that belong
///   together, such as a key exchange and the first document keyed by it, then pay for one
///   proof and one bundle and land in one block. A node reads a contract and a store for each
///   target before the transition is paid for, which is why the number is small, and the
///   entries of all targets together stay within
///   `max_private_document_entries_per_transition` (16).
/// * A V1 document and token batch takes up to 10 items (one before). V0 keeps its
///   one-item limit. Multi-item execution applies each item in order within an undo scope.
/// * Merged batch proof keys (`max_batch_proof_keys`, zero before): 55 covers 16 nullifiers,
///   two signer branches for that bundle, nine purchases of fee shares of four keys each
///   beside the batch signer's balance, and that balance. A grouped token item names three.
/// * Merged batch proof bytes (`max_batch_proof_bytes`, zero before): 16 MiB leaves space
///   for the wait response envelope within DAPI's 32 MiB message limit.
/// * Generated text (`max_document_generated_bytes`, `None` before): the `generatedFrom`
///   values the platform writes into one document that leaves them out take at most 65,535
///   bytes together, the size of the largest transition, so what the platform adds to a
///   document is never more than a transition could have carried.
/// * Pattern matching (`max_state_transition_pattern_match_fee`, `None` before): one
///   transition is charged at most 50,000,000 credits for matching the texts of its
///   documents against the patterns of their document types, which holds that matching to
///   about 50 milliseconds on the hardware the prices were measured on, where a credit
///   buys at most a nanosecond of it (`FEE_DOCUMENT_VALIDATION_VERSION1`). The document
///   that would take a transition past it is refused before it is matched. No document of a
///   type registered on mainnet or testnet can come to a tenth of it.
/// * Referenced contracts (`max_referenced_contracts_per_document`, `None` before): the
///   references of one document write read at most 16 different contracts, and a document
///   type names at most 16 other contracts in its references and roles.
/// * Expired windows of a `timeRange` index with a `ttl` are removed after each block's
///   state transitions, at most 1,024 trees and entries of the queue of windows per block
///   (`max_time_range_ttl_drops_per_block`, `None` before), and no longer inside the writes
///   that follow (`min_time_range_ttl_drop_operations_per_write` is `None`, 32 before).
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_transfer_keys_read_for_withdrawal: Some(256), // changed: bound the TRANSFER keys considered for a withdrawal without an output script
    max_state_transition_size: 65_535, // changed: the largest length a 16-bit number holds, where every earlier version takes 20,480
    max_witness_size: None,
    max_contract_state_transition_size: 112_000,
    max_expanded_definitions_size: Some(262_144), // changed: a contract's document types expand to at most 256 KiB, every reference to a definition written out
    max_elected_moderated_field_value_size: Some(64_000), // changed: a value of a document an elected team may delete takes up to 64,000 bytes
    max_p2pqsh_keys: Some(16), // changed: a P2pqsh address is the hash of at most 16 keys
    max_temporary_classical_key_lifetime_ms: Some(14 * 24 * 60 * 60 * 1000), // changed: a temporary classical key lasts at most 14 days from the block that sets its expiry
    max_temporary_classical_key_budget: Some(1_000_000_000_000), // changed: a temporary classical key carries a total budget of at most 10 Dash
    max_batch_proof_keys: 55,
    max_batch_proof_bytes: 16 * 1024 * 1024,
    max_withdrawal_amount: 400_000_000_000_000, // changed: 4000 Dash (500 Dash before)
    withdrawal_pooling_candidates_per_block_limit: Some(16), // changed: pooling reads the first 16 queued withdrawals and passes over one that does not fit
    large_withdrawal_min_total_credits: Some(5_000_000_000_000_000), // changed: a withdrawal above 1500 Dash is accepted only while Platform holds 50,000 Dash
    max_private_document_entry_size: Some(16_384), // changed: a private document type's entries take at most 16,384 bytes, four times protocol version 15's 4096
    max_private_document_buckets: Some(256), // changed: a private document type holds its entries in up to 256 buckets
    max_private_document_stores_per_contract: Some(1024), // changed: the private types of one contract hold at most 1024 stores together
    max_private_document_targets_per_transition: Some(4), // changed: one private document create appends to up to 4 stores, of one contract or of several
    max_transitions_in_documents_batch: 10,
    max_document_generated_bytes: Some(65_535), // changed: the platform writes at most 65,535 bytes of generated text into one document
    max_state_transition_pattern_match_fee: Some(50_000_000), // changed: one transition is charged at most 50,000,000 credits for matching the texts of its documents against patterns
    max_referenced_contracts_per_document: Some(16), // changed: the references of one document write read at most 16 different contracts
    min_time_range_ttl_drop_operations_per_write: None, // changed: a write removes no expired window
    max_time_range_ttl_drops_per_block: Some(1_024), // changed: the block end removes expired windows, this many trees and queue entries per block
    min_contract_fee_share_time_ms: Some(1_000_000_000_000), // changed: a fee shares declaration names no time before 9 September 2001, so none in seconds
    max_contract_fee_share_time_ms: Some(9_999_999_999_999), // changed: nor one after 20 November 2286, so none in microseconds or nanoseconds
    ..SYSTEM_LIMITS_V5
};
