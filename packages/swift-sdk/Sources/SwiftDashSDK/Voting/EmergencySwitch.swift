import Foundation

// MARK: - Emergency switches (protocol version 16)
//
// The values the `dash_sdk_emergency_switch*` reads of `rs-sdk-ffi` return,
// decoded from their JSON (`packages/rs-sdk-ffi/src/emergency_switch/json.rs`).
// A switch is named by its camelCase name (for example
// `"stopTransfersToCore"`), the name rs-dpp gives it; the list of switches
// lives in Rust and is not mirrored here, so a switch added by a later
// protocol version decodes without a Swift change.

/// Where every emergency switch stands as of the block that answered the
/// read (`dash_sdk_emergency_switches_get`, `Sdk::emergency_switch_snapshot`
/// in rs-sdk). The switches are the ones that exist at that block's protocol
/// version, in id order; Rust lists them, so the first read of an SDK that
/// has not learned the network's version yet lists them all too. When that
/// version is newer than this SDK knows, they are the switches of the newest
/// version it knows, so a switch the network added later is not listed.
public struct EmergencySwitchSnapshot: Decodable, Sendable, Equatable {
    /// The protocol version of the block that answered.
    public let protocolVersion: UInt32
    /// The height of the block that answered.
    public let blockHeight: UInt64
    /// The time of the block that answered, milliseconds since the Unix
    /// epoch: the time ``EmergencySwitchStatus/paused`` and
    /// ``EmergencySwitchStatus/off`` are decided at.
    public let blockTimeMs: UInt64
    /// The switches listed, in id order (see above for a network newer than
    /// this SDK). A read below protocol version 16 throws instead of
    /// returning a snapshot.
    public let switches: [EmergencySwitchStatus]

    /// The time of the block that answered.
    public var blockTime: Date { Date(millisecondsSince1970: blockTimeMs) }
}

/// Where one emergency switch stands, an entry of
/// ``EmergencySwitchSnapshot``. A switch nobody has voted on has the default
/// status: nothing flipped, not paused, not off.
public struct EmergencySwitchStatus: Decodable, Sendable, Equatable, Identifiable {
    /// The switch's camelCase name, the name the vote and the flips read
    /// take.
    public let emergencySwitch: String
    /// The switch's id.
    public let id: UInt16
    /// How many evonodes had flipped the switch when its status was last
    /// advanced.
    public let flippedEvonodes: UInt32
    /// How many evonodes there were when its status was last advanced.
    public let totalEvonodes: UInt32
    /// How many pause tiers are spent: fired, or all of them once the switch
    /// turned off, which starts no pause. A spent tier never fires again.
    public let pauseTiersFired: UInt8
    /// The end of the last pause, milliseconds since the Unix epoch; `nil`
    /// when the switch was never paused. It stays set after the pause ended:
    /// read ``paused`` for whether the feature is paused.
    public let pausedUntilMs: UInt64?
    /// Whether the feature is paused, and so resumes at ``pausedUntilMs``,
    /// at ``EmergencySwitchSnapshot/blockTimeMs``: decided in Rust by
    /// rs-dpp's `EmergencySwitchStatus::effect_at`, never against the device
    /// clock. `false` once the switch is ``off``: off is latched, so a pause
    /// that had not ended says nothing about resuming.
    public let paused: Bool
    /// When the switch turned off, milliseconds since the Unix epoch; `nil`
    /// while it is not off.
    public let offSinceMs: UInt64?
    /// Whether the switch is off for good, decided in Rust with ``paused``.
    public let off: Bool

    /// The end of the last pause.
    public var pausedUntil: Date? { pausedUntilMs.map(Date.init(millisecondsSince1970:)) }

    /// When the switch turned off.
    public var offSince: Date? { offSinceMs.map(Date.init(millisecondsSince1970:)) }
}

/// An evonode's flip of an emergency switch
/// (`dash_sdk_emergency_switch_flips_get`). An evonode that withdrew its flip
/// is still listed, with `flipped` false.
public struct EmergencySwitchFlip: Decodable, Sendable, Equatable {
    /// The evonode's pro_tx_hash as hex of the **wire-order** bytes, the
    /// orientation the vote and the flips paging take (not the hex Core
    /// displays, which is its reverse).
    public let proTxHash: String
    /// Whether the evonode's flip is on.
    public let flipped: Bool
    /// How many times the evonode changed its flip.
    public let changes: UInt16

    /// The 32 wire-order bytes `proTxHash` writes, the bytes
    /// ``SDK/emergencySwitchFlips(emergencySwitch:startAfterProTxHash:limit:)``
    /// takes to continue after this flip; `nil` for malformed hex.
    public var proTxHashBytes: Data? {
        guard let bytes = Data(hexString: proTxHash), bytes.count == 32 else { return nil }
        return bytes
    }
}
