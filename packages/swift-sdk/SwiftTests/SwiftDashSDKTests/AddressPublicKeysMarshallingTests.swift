import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// What `Addresses.getPublicKeys(addressesBytesList:)` hands to
/// `dash_sdk_addresses_fetch_public_keys` and reads back: every address
/// whole with its length, whatever its type, and each entry's key or none.
///
/// Which bytes form an address, and which addresses can store a key, is for
/// Rust to judge. The marshalling tests run without a network; the
/// `Addresses` tests run against the FFI mock with no vectors.
final class AddressPublicKeysMarshallingTests: XCTestCase {
    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    /// P2PKH storage form: type byte 0x00 and a 20-byte hash.
    private let p2pkh = Data([0x00] + [UInt8](repeating: 0x11, count: 20))
    /// P2PQKH storage form: type byte 0x02 and a 32-byte hash.
    private let p2pqkh = Data([0x02] + [UInt8](repeating: 0x22, count: 32))

    private func bytes(_ pointer: UnsafePointer<UInt8>?, _ length: UInt) -> Data? {
        guard let pointer else { return nil }
        return Data(bytes: pointer, count: Int(length))
    }

    func testShouldHandOverA21AndA33ByteAddressWholeInCallerOrder() {
        AddressPublicKeysMarshalling.withAddressRows([p2pqkh, p2pkh, Data()]) { pointers, lengths, count in
            XCTAssertEqual(count, 3)
            guard let pointers, let lengths else { return XCTFail("the arrays must be present") }
            XCTAssertEqual(lengths[0], 33)
            XCTAssertEqual(bytes(pointers[0], lengths[0]), p2pqkh)
            XCTAssertEqual(lengths[1], 21)
            XCTAssertEqual(bytes(pointers[1], lengths[1]), p2pkh)
            // No bytes go as a null pointer with a zero length, for Rust to refuse.
            XCTAssertNil(pointers[2])
            XCTAssertEqual(lengths[2], 0)
        }
        AddressPublicKeysMarshalling.withAddressRows([]) { _, _, count in
            XCTAssertEqual(count, 0)
        }
    }

    func testShouldReadEachEntrysKeyOrNoneInMapOrder() {
        var stored = p2pqkh
        var withoutKey = p2pkh
        var key: [UInt8] = [0xaa, 0xbb, 0xcc]
        stored.withUnsafeMutableBytes { storedRaw in
            withoutKey.withUnsafeMutableBytes { withoutKeyRaw in
                key.withUnsafeMutableBufferPointer { keyBuffer in
                    var rows = [
                        DashSDKAddressPublicKeyEntry(
                            address: storedRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            address_len: UInt(storedRaw.count),
                            has_public_key: true,
                            key_type: 5,
                            public_key: keyBuffer.baseAddress,
                            public_key_len: UInt(keyBuffer.count)
                        ),
                        DashSDKAddressPublicKeyEntry(
                            address: withoutKeyRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            address_len: UInt(withoutKeyRaw.count),
                            has_public_key: false,
                            key_type: 0,
                            public_key: nil,
                            public_key_len: 0
                        ),
                    ]
                    rows.withUnsafeMutableBufferPointer { buffer in
                        let map = DashSDKAddressPublicKeyMap(entries: buffer.baseAddress, count: UInt(buffer.count))
                        let entries = AddressPublicKeysMarshalling.entries(of: map)
                        XCTAssertEqual(entries, [
                            AddressPublicKeyEntry(
                                addressBytes: p2pqkh,
                                publicKey: AddressStoredPublicKey(keyTypeRawValue: 5, data: Data([0xaa, 0xbb, 0xcc]))
                            ),
                            AddressPublicKeyEntry(addressBytes: p2pkh, publicKey: nil),
                        ])
                        XCTAssertEqual(entries[0].publicKey?.keyType, .mlDsa65)
                    }
                }
            }
        }
        let empty = DashSDKAddressPublicKeyMap(entries: nil, count: 0)
        XCTAssertEqual(AddressPublicKeysMarshalling.entries(of: empty), [])
    }

    // MARK: - Through the export, on the FFI mock

    private func failureMessage(_ addresses: [Data]) async throws -> String {
        let sdk = try SDK(mockVectorsDirectory: nil)
        do {
            _ = try await sdk.addresses.getPublicKeys(addressesBytesList: addresses)
            XCTFail("the FFI mock has no answer to give")
            return ""
        } catch {
            return "\(error)"
        }
    }

    /// Rust refuses bytes that are no address before anything is sent.
    func testShouldLeaveAMalformedAddressToRustToRefuse() async throws {
        let message = try await failureMessage([Data([0x02] + [UInt8](repeating: 0, count: 20))])
        XCTAssertTrue(message.contains("Invalid address bytes at index 0"), message)
    }

    /// A 33-byte address passes Rust's decoding: whatever stops the call
    /// next on the mock, it is not the address.
    func testShouldTakeAPostQuantumAddressPastRustsDecoding() async throws {
        let message = try await failureMessage([p2pqkh, p2pkh])
        XCTAssertFalse(message.contains("Invalid address bytes"), message)
    }
}
