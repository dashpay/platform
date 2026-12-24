import DashSDKFFI
import Foundation

/// Marshalling of the address queries that take a list of addresses
/// (`dash_sdk_addresses_fetch_infos`, `dash_sdk_addresses_fetch_public_keys`).
/// It reads no type byte and checks no length: Rust decodes each address
/// (`PlatformAddress::from_bytes_exact`) and refuses a malformed one.
enum AddressQueryMarshalling {
    /// Run `body` with `addresses` as the C arrays of pointers and lengths,
    /// and their count, valid for the duration of `body` only. Every address
    /// is copied into one buffer that stays pinned for the whole of `body`
    /// (`AddressTransitionMarshalling.withPinnedBytes`), so Rust never reads
    /// through a pointer whose borrow has ended. An empty address goes as a
    /// null pointer with a zero length, which Rust refuses.
    static func withAddressRows<R>(
        _ addresses: [Data],
        _ body: (UnsafePointer<UnsafePointer<UInt8>?>?, UnsafePointer<UInt>?, UInt) throws -> R
    ) rethrows -> R {
        try AddressTransitionMarshalling.withPinnedBytes(addresses) { views in
            let pointers = views.map(\.pointer)
            let lengths = views.map(\.length)
            return try pointers.withUnsafeBufferPointer { pointersBuffer in
                try lengths.withUnsafeBufferPointer { lengthsBuffer in
                    try body(pointersBuffer.baseAddress, lengthsBuffer.baseAddress, UInt(views.count))
                }
            }
        }
    }

    /// Copy the entries of `map` out, keyed by their address bytes. An entry
    /// without address bytes is skipped. The map stays owned by the caller,
    /// who frees it.
    static func infos(of map: DashSDKAddressInfoMap) -> [Data: PlatformAddressInfo] {
        guard let entries = map.entries, map.count > 0 else { return [:] }
        var infos: [Data: PlatformAddressInfo] = [:]
        for index in 0..<Int(map.count) {
            let entry = entries[index]
            guard let address = entry.address, entry.address_len > 0 else { continue }
            let addressBytes = Data(bytes: address, count: Int(entry.address_len))
            infos[addressBytes] = PlatformAddressInfo(
                addressBytes: addressBytes,
                nonce: entry.nonce,
                balance: entry.balance
            )
        }
        return infos
    }
}
