import DashSDKFFI
import Foundation

/// Marshalling of the raw address state transitions in `Addresses`
/// (`dash_sdk_address_*` and the address-funded identity transitions), whose
/// rows point at byte strings Rust reads during the call.
///
/// Every byte string is copied into one buffer that stays pinned for the
/// whole of `body`, and the rows point into it, so Rust never reads through
/// a pointer whose borrow has ended. (A pointer returned out of
/// `Data.withUnsafeBytes` is not valid after that closure returns; a short
/// `Data` even keeps its bytes inline, in the value itself.) The buffer is
/// zeroed when `body` returns, as it may hold private keys.
///
/// Pure marshalling: an empty byte string goes over as a null pointer with a
/// zero length, which Rust refuses as a missing address or key, and every
/// other byte string as it is, for Rust to decode.
enum AddressTransitionMarshalling {
    /// One byte string's view inside the pinned buffer.
    struct Bytes {
        /// Null for an empty byte string.
        let pointer: UnsafePointer<UInt8>?
        let count: Int

        var length: UInt { UInt(count) }
    }

    /// The C `uint8_t[32]` an asset-lock private key crosses as.
    typealias PrivateKeyBytes = (
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
    )

    /// The C `uint8_t[36]` a chain-lock out point (txid and vout) crosses as.
    typealias OutPointBytes = (
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
    )

    /// Run `body` with `parts` packed end to end into one pinned buffer and
    /// a view of each, in order, valid for the duration of `body` only. The
    /// buffer is zeroed afterwards.
    static func withPinnedBytes<R>(
        _ parts: [Data],
        _ body: ([Bytes]) throws -> R
    ) rethrows -> R {
        var packed: [UInt8] = []
        packed.reserveCapacity(parts.reduce(0) { $0 + $1.count })
        var offsets: [Int] = []
        offsets.reserveCapacity(parts.count)
        for part in parts {
            offsets.append(packed.count)
            packed.append(contentsOf: part)
        }
        defer {
            packed.withUnsafeMutableBytes { raw in
                if let base = raw.baseAddress {
                    memset_s(base, raw.count, 0, raw.count)
                }
            }
        }
        return try packed.withUnsafeBufferPointer { base in
            let views = zip(parts, offsets).map { part, offset in
                Bytes(
                    pointer: part.isEmpty ? nil : base.baseAddress.map { $0 + offset },
                    count: part.count
                )
            }
            return try body(views)
        }
    }

    /// Run `body` with `inputs` as FFI rows, each pointing at its address
    /// and its private key, valid for the duration of `body` only.
    static func withInputRows<R>(
        _ inputs: [Addresses.AddressTransferInput],
        _ body: (UnsafeBufferPointer<DashSDKAddressTransferInput>) throws -> R
    ) rethrows -> R {
        try withPinnedBytes(inputs.flatMap { [$0.addressBytes, $0.privateKey] }) { bytes in
            let rows = inputs.enumerated().map { index, input in
                let address = bytes[2 * index]
                let privateKey = bytes[2 * index + 1]
                return DashSDKAddressTransferInput(
                    address: address.pointer,
                    address_len: address.length,
                    amount: input.amount,
                    nonce: input.nonce,
                    private_key: privateKey.pointer
                )
            }
            return try rows.withUnsafeBufferPointer(body)
        }
    }

    /// Run `body` with `outputs` as FFI rows, each pointing at its address,
    /// valid for the duration of `body` only.
    static func withOutputRows<R>(
        _ outputs: [Addresses.AddressTransferOutput],
        _ body: (UnsafeBufferPointer<DashSDKAddressTransferOutput>) throws -> R
    ) rethrows -> R {
        try withPinnedBytes(outputs.map(\.addressBytes)) { bytes in
            let rows = zip(outputs, bytes).map { output, address in
                DashSDKAddressTransferOutput(
                    address: address.pointer,
                    address_len: address.length,
                    amount: output.amount
                )
            }
            return try rows.withUnsafeBufferPointer(body)
        }
    }

    /// Run `body` with `output` as one FFI row, or `nil` for none, valid for
    /// the duration of `body` only. An output whose address is empty is still
    /// a row (with a null address), so Rust refuses it rather than reading it
    /// as no output.
    static func withOptionalOutputRow<R>(
        _ output: Addresses.AddressTransferOutput?,
        _ body: (UnsafePointer<DashSDKAddressTransferOutput>?) throws -> R
    ) rethrows -> R {
        guard let output else {
            return try body(nil)
        }
        return try withOutputRows([output]) { rows in
            try body(rows.baseAddress)
        }
    }

    /// Run `body` with `data` copied into a value of the fixed-size C array
    /// type `T` (zero-filled past `data`), valid for the duration of `body`
    /// only and zeroed afterwards. The caller checks `data`'s length.
    static func withFixedBytes<T, R>(
        _ data: Data,
        as type: T.Type,
        _ body: (UnsafePointer<T>) throws -> R
    ) rethrows -> R {
        let size = MemoryLayout<T>.size
        let raw = UnsafeMutableRawPointer.allocate(
            byteCount: size,
            alignment: MemoryLayout<T>.alignment
        )
        let bytes = UnsafeMutableRawBufferPointer(start: raw, count: size)
        bytes.initializeMemory(as: UInt8.self, repeating: 0)
        bytes.copyBytes(from: data.prefix(size))
        defer {
            memset_s(raw, size, 0, size)
            raw.deallocate()
        }
        return try body(UnsafePointer(raw.bindMemory(to: T.self, capacity: 1)))
    }
}
