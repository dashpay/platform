import Foundation

extension SDK {
    /// `value` as the narrower unsigned integer an FFI parameter takes, or
    /// `SDKError.invalidParameter("<name> must be at most <max>, got <value>")`
    /// when it does not fit.
    ///
    /// Some public methods take a wider integer than the FFI parameter it
    /// reaches (a `UInt32` group position or count for a `u16`, a `KeyID` for
    /// a `u8`). A plain `UInt16(value)` stops the app on a value that does not
    /// fit; this refuses it with an error instead. Whether Platform accepts a
    /// value that does fit is still Rust's check.
    ///
    /// `nonisolated`: callers include blocking FFI work on background queues.
    nonisolated static func narrowedFFIArgument<Target, Source>(
        _ value: Source,
        _ name: String
    ) throws -> Target
    where Target: FixedWidthInteger & UnsignedInteger, Source: UnsignedInteger {
        guard let narrowed = Target(exactly: value) else {
            throw SDKError.invalidParameter("\(name) must be at most \(Target.max), got \(value)")
        }
        return narrowed
    }
}
