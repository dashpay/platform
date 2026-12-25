import Foundation
import SwiftDashSDK

/// A Platform address recipient as a person gives it, turned into the storage
/// bytes `PlatformAddressDestination` takes: the storage type byte then the
/// hash, 21 bytes for P2PKH or P2SH and 33 for P2PQKH or P2PQSH.
///
/// Only the form is read here. Which address types the network credits is
/// Rust's decision, made when the payment is submitted.
enum PlatformRecipientInput {
    /// Render the same storage bytes as the wallet's Rust address parser.
    static func displayAddress(type: UInt8, hash: Data, network: Network) -> String? {
        DashPayProfile.paymentAddressString(kind: .platform, bytes: Data([type]) + hash, network: network)
    }

    /// The storage type byte of a P2PKH address.
    static let p2pkhStorageType: UInt8 = 0

    /// The storage bytes `text` names on `network`, or `nil` when it names no
    /// Platform address there.
    ///
    /// Two forms are read: a bech32m address of any type (`dash1…` on
    /// mainnet, `tdash1…` elsewhere), which Rust decodes, and the older bare
    /// 20-byte hash in hex (40 characters), which names a P2PKH address.
    static func storageBytes(from text: String, network: Network) -> Data? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let hash = hash20(fromHex: trimmed) {
            return p2pkhStorageBytes(hash: hash)
        }
        return addressBytes(trimmed, network: network)
    }

    /// The storage bytes `text` names on `network`, given as a bech32m address
    /// or as the storage bytes themselves in hex; Rust judges both.
    ///
    /// A bare hash is refused: next to storage bytes it could as well be
    /// storage bytes with the last characters missing, a different recipient.
    static func storageBytesOfFullAddress(from text: String, network: Network) -> Data? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if AddressValidator.validateRecipientAddressHex(trimmed) {
            return Data(hexString: trimmed)
        }
        return addressBytes(trimmed, network: network)
    }

    private static func addressBytes(_ text: String, network: Network) -> Data? {
        guard case .platform(let storageBytes) = DashAddress.parse(text, network: network).type
        else { return nil }
        return storageBytes
    }

    /// The storage bytes of the P2PKH address with this 20-byte hash.
    static func p2pkhStorageBytes(hash: Data) -> Data {
        Data([p2pkhStorageType]) + hash
    }

    /// The 20-byte hash when `storageBytes` name a P2PKH address: the only
    /// type the wallet's own source addresses on these screens have, so the
    /// only one that can also be an input of the same transfer.
    static func p2pkhHash(ofStorageBytes storageBytes: Data) -> Data? {
        guard storageBytes.count == 21, storageBytes.first == p2pkhStorageType else { return nil }
        return Data(storageBytes.dropFirst())
    }

    private static func hash20(fromHex raw: String) -> Data? {
        // UInt8(_:radix:) accepts signs, including "+1" and "-0".
        guard raw.utf8.count == 40, raw.allSatisfy({ $0.isASCII && $0.isHexDigit }) else { return nil }
        var bytes = [UInt8]()
        bytes.reserveCapacity(20)
        var idx = raw.startIndex
        while idx < raw.endIndex {
            let next = raw.index(idx, offsetBy: 2)
            guard let byte = UInt8(raw[idx..<next], radix: 16) else { return nil }
            bytes.append(byte)
            idx = next
        }
        return Data(bytes)
    }
}
