import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// What the address queries that take a list of addresses
/// (`Addresses.getInfos(addressesBytesList:)`, `getPublicKeys`) hand to Rust,
/// and what `getInfo`/`getInfos` read back: every address whole with its
/// length, whatever its type, readable for the whole call, and each info
/// entry whatever its address length.
///
/// Which bytes form an address is for Rust to judge. The marshalling tests
/// run without a network; the `Addresses` tests run against the FFI mock
/// with no vectors.
final class AddressQueryMarshallingTests: XCTestCase {
    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    /// P2PKH storage form: type byte 0x00 and a 20-byte hash.
    private let p2pkh = Data([0x00] + [UInt8](repeating: 0x11, count: 20))
    /// P2PQKH storage form: type byte 0x02 and a 32-byte hash.
    private let p2pqkh = Data([0x02] + [UInt8](repeating: 0x22, count: 32))
    /// P2PQSH storage form: type byte 0x03 and a 32-byte hash.
    private let p2pqsh = Data([0x03] + [UInt8](repeating: 0x33, count: 32))

    private func bytes(_ pointer: UnsafePointer<UInt8>?, _ length: UInt) -> Data? {
        guard let pointer else { return nil }
        return Data(bytes: pointer, count: Int(length))
    }

    func testShouldHandOverA21AndA33ByteAddressWholeInCallerOrder() {
        AddressQueryMarshalling.withAddressRows([p2pqkh, p2pkh, Data()]) { pointers, lengths, count in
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
        AddressQueryMarshalling.withAddressRows([]) { _, _, count in
            XCTAssertEqual(count, 0)
        }
    }

    /// Short `Data` keeps its bytes inline, so a pointer taken inside
    /// `withUnsafeBytes` and used after it returns may point at a temporary.
    /// The rows stay readable from the first line of the call to the last,
    /// with other allocations in between.
    func testShouldKeepMixedAddressesReadableForTheWholeCall() {
        let addresses = (0..<8).map { index in index % 2 == 0 ? p2pkh : p2pqkh } + [p2pqsh]
        AddressQueryMarshalling.withAddressRows(addresses) { pointers, lengths, count in
            guard let pointers, let lengths else { return XCTFail("the arrays must be present") }
            XCTAssertEqual(Int(count), addresses.count)
            let first = (0..<Int(count)).map { bytes(pointers[$0], lengths[$0]) }

            // Churn the allocator and the stack while Rust would be reading.
            var churn: [Data] = []
            for size in [21, 33, 21, 33, 4096] {
                churn.append(Data(repeating: 0xee, count: size))
            }
            churn.removeAll()

            let last = (0..<Int(count)).map { bytes(pointers[$0], lengths[$0]) }
            XCTAssertEqual(first, addresses.map { Optional($0) })
            XCTAssertEqual(last, addresses.map { Optional($0) })
            XCTAssertEqual((0..<Int(count)).map { lengths[$0] }, addresses.map { UInt($0.count) })
        }
    }

    func testShouldReadEveryInfoEntryWhateverItsAddressLength() {
        var pq = p2pqkh
        var classic = p2pkh
        pq.withUnsafeMutableBytes { pqRaw in
            classic.withUnsafeMutableBytes { classicRaw in
                var rows = [
                    DashSDKAddressInfoEntry(
                        address: pqRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                        address_len: UInt(pqRaw.count),
                        nonce: 7,
                        balance: 1_000
                    ),
                    DashSDKAddressInfoEntry(
                        address: classicRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                        address_len: UInt(classicRaw.count),
                        nonce: UInt32.max,
                        balance: UInt64.max
                    ),
                    // An entry without address bytes is skipped.
                    DashSDKAddressInfoEntry(address: nil, address_len: 0, nonce: 1, balance: 1),
                ]
                rows.withUnsafeMutableBufferPointer { buffer in
                    let map = DashSDKAddressInfoMap(entries: buffer.baseAddress, count: UInt(buffer.count))
                    let infos = AddressQueryMarshalling.infos(of: map)
                    XCTAssertEqual(infos, [
                        p2pqkh: PlatformAddressInfo(addressBytes: p2pqkh, nonce: 7, balance: 1_000),
                        p2pkh: PlatformAddressInfo(addressBytes: p2pkh, nonce: UInt32.max, balance: UInt64.max),
                    ])
                    XCTAssertTrue(infos[p2pqkh]?.isFound == true)
                    XCTAssertTrue(infos[p2pkh]?.isFound == false)
                }
            }
        }
        let empty = DashSDKAddressInfoMap(entries: nil, count: 0)
        XCTAssertEqual(AddressQueryMarshalling.infos(of: empty), [:])
    }

    // MARK: - Through the exports, on the FFI mock

    private func infosFailure(_ addresses: [Data]) async throws -> String {
        let sdk = try SDK(mockVectorsDirectory: nil)
        do {
            _ = try await sdk.addresses.getInfos(addressesBytesList: addresses)
            XCTFail("the FFI mock has no answer to give")
            return ""
        } catch {
            return "\(error)"
        }
    }

    private func infoFailure(_ address: Data) async throws -> String {
        let sdk = try SDK(mockVectorsDirectory: nil)
        do {
            _ = try await sdk.addresses.getInfo(addressBytes: address)
            XCTFail("the FFI mock has no answer to give")
            return ""
        } catch {
            return "\(error)"
        }
    }

    /// Rust refuses bytes that are no address before anything is sent.
    func testShouldLeaveAMalformedAddressInAListToRustToRefuse() async throws {
        let malformed = Data([0x02] + [UInt8](repeating: 0, count: 20))
        let message = try await infosFailure([p2pkh, malformed])
        XCTAssertTrue(message.contains("Invalid address bytes at index 1"), message)
    }

    /// Addresses of 21 and 33 bytes pass Rust's decoding in one list:
    /// whatever stops the call next on the mock, it is not an address.
    func testShouldTakeMixedAddressTypesPastRustsDecoding() async throws {
        let message = try await infosFailure([p2pqkh, p2pkh, p2pqsh])
        XCTAssertFalse(message.contains("Invalid address bytes"), message)
        XCTAssertFalse(message.contains("Address length"), message)
    }

    func testShouldLeaveASingleMalformedAddressToRustToRefuse() async throws {
        let message = try await infoFailure(Data([0x00] + [UInt8](repeating: 0, count: 32)))
        XCTAssertTrue(message.contains("Invalid address bytes (len=33)"), message)
    }

    func testShouldTakeASinglePostQuantumAddressPastRustsDecoding() async throws {
        let message = try await infoFailure(p2pqkh)
        XCTAssertFalse(message.contains("Invalid address bytes"), message)
    }

    /// 66 hex digits and a stray character are not the 33 bytes before it:
    /// every hex overload refuses them before anything reaches Rust.
    func testShouldRefuseOddLengthHexInEveryHexOverload() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let stray = p2pqkh.toHexString() + "4"
        let refusals: [(String, () async throws -> Void)] = [
            ("Invalid hex string for address", { _ = try await sdk.addresses.getInfo(addressHex: stray) }),
            ("Invalid hex string for address", { _ = try await sdk.addresses.getInfo(address: stray) }),
            ("Invalid hex string at index 1", {
                _ = try await sdk.addresses.getInfos(addressHexList: [self.p2pkh.toHexString(), stray])
            }),
            ("Invalid address format at index 1", {
                _ = try await sdk.addresses.getInfos(addresses: [self.p2pkh.toHexString(), stray])
            }),
        ]
        for (expected, call) in refusals {
            do {
                try await call()
                XCTFail("\(expected): odd-length hex was accepted")
            } catch SDKError.invalidParameter(let reason) {
                XCTAssertEqual(reason, expected)
            }
        }
    }

    func testShouldAnswerAnEmptyListWithoutAQuery() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let result = try await sdk.addresses.getInfos(addressesBytesList: [])
        XCTAssertTrue(result.infos.isEmpty)
    }
}
