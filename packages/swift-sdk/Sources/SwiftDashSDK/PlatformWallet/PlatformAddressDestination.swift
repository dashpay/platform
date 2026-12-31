import Foundation
import DashSDKFFI

/// A Platform address to pay, carried whole as its storage bytes: the type
/// byte followed by the hash, as Rust's `PlatformAddress::to_bytes` writes
/// them. That is 21 bytes for a P2PKH (`0x00`) or P2SH (`0x01`) address and
/// 33 for a P2PQKH (`0x02`) or P2PQSH (`0x03`) one. It is not the bech32m
/// payload, whose type bytes differ.
///
/// This is a plain carrier: Swift never reads the type byte or checks a
/// length against it. Rust decodes the bytes (`PlatformAddress::from_bytes_exact`)
/// and refuses a malformed address, and the wallet and the protocol decide
/// which address types may be credited (from protocol version 16 not a P2PKH
/// or P2SH one). It is the destination of every wrapper that pays to a
/// Platform address through a `*_typed` entry point.
public struct PlatformAddressDestination: Sendable, Hashable {
    /// The address's storage bytes.
    public let storageBytes: Data

    public init(storageBytes: Data) {
        self.storageBytes = storageBytes
    }
}

/// A destination and the credits paid to it: an output of a Platform-address
/// transfer, a recipient of an identity's transfer to addresses, or the
/// change output of an address-funded identity registration. Amounts are
/// Rust's to validate.
public struct PlatformAddressDestinationCredit: Sendable {
    public let destination: PlatformAddressDestination
    public let credits: UInt64

    public init(destination: PlatformAddressDestination, credits: UInt64) {
        self.destination = destination
        self.credits = credits
    }
}

/// A recipient of an asset-lock funding: a destination and its explicit
/// credits, or `nil` for the remainder recipient, which receives what is
/// left after the explicit amounts and the fee. The recipient rules (exactly
/// one remainder, ownership, the address types accepted) are
/// `platform-wallet`'s.
public struct PlatformAddressDestinationFunding: Sendable, Hashable {
    public let destination: PlatformAddressDestination
    public let credits: UInt64?

    public init(destination: PlatformAddressDestination, credits: UInt64?) {
        self.destination = destination
        self.credits = credits
    }
}

/// Marshalling of destinations into the `platform-wallet-ffi` structs.
///
/// Every destination's bytes are packed into one buffer, pinned for the
/// whole of `body`, and the FFI rows point into it. A destination with no
/// bytes gets a null pointer and a zero length, which Rust refuses as a
/// missing address.
enum PlatformAddressDestinationMarshalling {
    /// `destinations` packed end to end, with the offset of each.
    private static func pack(
        _ destinations: [PlatformAddressDestination]
    ) -> (bytes: [UInt8], offsets: [Int]) {
        var bytes: [UInt8] = []
        var offsets: [Int] = []
        offsets.reserveCapacity(destinations.count)
        for destination in destinations {
            offsets.append(bytes.count)
            bytes.append(contentsOf: destination.storageBytes)
        }
        return (bytes, offsets)
    }

    private static func ffi(
        _ destination: PlatformAddressDestination,
        base: UnsafeBufferPointer<UInt8>,
        offset: Int
    ) -> PlatformAddressDestinationFFI {
        let length = destination.storageBytes.count
        let pointer = length == 0 ? nil : base.baseAddress.map { $0 + offset }
        return PlatformAddressDestinationFFI(bytes: pointer, len: UInt(length))
    }

    /// Run `body` with `credits` as FFI rows, valid for the duration of
    /// `body` only.
    static func withCreditRows<R>(
        _ credits: [PlatformAddressDestinationCredit],
        _ body: (UnsafeBufferPointer<PlatformAddressDestinationCreditFFI>) throws -> R
    ) rethrows -> R {
        let packed = pack(credits.map { $0.destination })
        return try packed.bytes.withUnsafeBufferPointer { base in
            let rows = zip(credits, packed.offsets).map { credit, offset in
                PlatformAddressDestinationCreditFFI(
                    destination: ffi(credit.destination, base: base, offset: offset),
                    credits: credit.credits
                )
            }
            return try rows.withUnsafeBufferPointer(body)
        }
    }

    /// Run `body` with `fundings` as FFI rows, valid for the duration of
    /// `body` only.
    static func withFundingRows<R>(
        _ fundings: [PlatformAddressDestinationFunding],
        _ body: (UnsafeBufferPointer<PlatformAddressDestinationFundingFFI>) throws -> R
    ) rethrows -> R {
        let packed = pack(fundings.map { $0.destination })
        return try packed.bytes.withUnsafeBufferPointer { base in
            let rows = zip(fundings, packed.offsets).map { funding, offset in
                PlatformAddressDestinationFundingFFI(
                    destination: ffi(funding.destination, base: base, offset: offset),
                    has_credits: funding.credits != nil,
                    credits: funding.credits ?? 0
                )
            }
            return try rows.withUnsafeBufferPointer(body)
        }
    }

    /// Run `body` with `credit` as one FFI row, or `nil` for none, valid for
    /// the duration of `body` only.
    static func withOptionalCreditRow<R>(
        _ credit: PlatformAddressDestinationCredit?,
        _ body: (UnsafePointer<PlatformAddressDestinationCreditFFI>?) throws -> R
    ) rethrows -> R {
        guard let credit else {
            return try body(nil)
        }
        return try withCreditRows([credit]) { rows in
            try body(rows.baseAddress)
        }
    }

    /// Run `body` with a `(pointer, length)` view of `destination`'s storage
    /// bytes, valid for the duration of `body` only; no bytes give
    /// `(nil, 0)`.
    static func withBytes<R>(
        _ destination: PlatformAddressDestination,
        _ body: (UnsafePointer<UInt8>?, UInt) throws -> R
    ) rethrows -> R {
        let bytes = [UInt8](destination.storageBytes)
        return try bytes.withUnsafeBufferPointer { buffer in
            try body(bytes.isEmpty ? nil : buffer.baseAddress, UInt(buffer.count))
        }
    }
}
