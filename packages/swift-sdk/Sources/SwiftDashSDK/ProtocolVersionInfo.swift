/// Cached protocol information reported by Rust after proof and signature verification.
/// This is advisory and does not describe whether an operation is allowed.
public struct ProtocolVersionInfo: Decodable, Equatable, Sendable {
    public let verifiedVersion: UInt32?
    public let effectiveVersion: UInt32
    public let maximumSupportedVersion: UInt32
    public let newerProtocolAvailable: Bool
    /// Whether the verified network carries out a purchase at a price of 0, which makes a
    /// document or token priced at 0 free to anyone who may buy it, for the fees alone.
    /// `nil` before any verified answer.
    public let zeroPriceIsFree: Bool?
}
