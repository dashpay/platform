use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * State transition size: a serialized state transition takes at most 65,535 bytes
///   (`max_state_transition_size`, 20,480 before), the largest length a 16-bit number holds,
///   so any length a transition bounds still fits the 16-bit counts and sizes the code keeps.
///   A post-quantum signature is large: an ML_DSA_65 signature with its public key is 5,261
///   bytes and an SLH_DSA_SHA2_128S signature with its key is 7,888, so 20,480 bytes held three
///   of the first and two of the second. Nothing else is raised. What the old size alone held
///   back is now held by its own limit where it has one: a shielded transition by
///   `max_shielded_transition_actions` (16, where 6 fit), the keys an identity transition adds
///   by `max_public_keys_in_creation` (6), a contract by `max_serialized_size` (65,000 bytes).
/// * Expanded definitions: the typed definitions of a contract's document types, every `$ref`
///   to one of its definitions counted at the size that definition expands to, take at most
///   262,144 bytes (`max_expanded_definitions_size`, `None` before): four times
///   `max_serialized_size`. A definition shared through `$defs` is built into every document
///   type that refers to it, so a contract within its size can be built into far more.
/// * Values on elected moderation: one value of a document takes at most 64,000 bytes
///   (`max_elected_moderated_field_value_size`, `None` before) in place of the 5,120 of
///   `max_field_value_size`, on a document type an elected moderation team can delete any
///   document of at any time, except the values a deletion keeps public. Every other document
///   type, and every kept value, keeps 5,120.
/// * Post-quantum platform addresses: a `P2pqsh` address is the hash of a set of at most 16
///   keys (`max_p2pqsh_keys`, `None` before). A witness that spends from one lists every key
///   of its set, and one listing more is refused as a witness that does not verify.
/// * The rewrite of stored contracts: the first block of this version stops reading the
///   contracts it rewrites to their typed definitions once the ones it has read count for
///   64 MiB (`max_contract_bytes_read_by_definitions_rewrite`, `None` before), each contract
///   counted as its stored size and at least 2,048 bytes
///   (`min_contract_bytes_counted_by_definitions_rewrite`, `None` before), so at most 32,768
///   contracts. It reads a contract whole, so the last one it reads may take the count past
///   64 MiB, by less than what that contract counts for: its stored size, or 2,048 bytes
///   where it is smaller. The contracts past that stay as they are stored. Testnet held 4,358
///   contracts in 4.6 MB on 8 December 2026, about 10 MB as counted; mainnet 80 in 0.26 MB.
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_state_transition_size: 65_535, // changed: the largest length a 16-bit number holds, where every earlier version takes 20,480
    max_expanded_definitions_size: Some(262_144), // changed: a contract's document types expand to at most 256 KiB, every reference to a definition written out
    max_elected_moderated_field_value_size: Some(64_000), // changed: a value of a document an elected team may delete takes up to 64,000 bytes
    max_p2pqsh_keys: Some(16), // changed: a P2pqsh address is the hash of at most 16 keys
    max_contract_bytes_read_by_definitions_rewrite: Some(64 * 1024 * 1024), // changed: the first block of this version stops reading contracts to rewrite once the ones read count for 64 MiB
    min_contract_bytes_counted_by_definitions_rewrite: Some(2048), // changed: each stored contract it reads counts for at least 2,048 of them
    ..SYSTEM_LIMITS_V5
};
