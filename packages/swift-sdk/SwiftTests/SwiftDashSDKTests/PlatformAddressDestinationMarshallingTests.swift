import DashSDKFFI
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for what the typed-destination wrappers hand to the
/// `rs-platform-wallet-ffi` `*_typed` entry points: each destination's
/// storage bytes whole, with their length, whatever the address type.
///
/// Which bytes form an address, and which addresses may be credited, is for
/// Rust to judge (`platform_address_types.rs` tests the decoding), so the
/// marshalling passes any bytes through. No wallet handle, no network.
final class PlatformAddressDestinationMarshallingTests: XCTestCase {
    /// P2PKH storage form: type byte 0x00 and a 20-byte hash.
    private let p2pkh = PlatformAddressDestination(
        storageBytes: Data([0x00] + [UInt8](repeating: 0x11, count: 20))
    )
    /// P2PQKH storage form: type byte 0x02 and a 32-byte hash.
    private let p2pqkh = PlatformAddressDestination(
        storageBytes: Data([0x02] + [UInt8](repeating: 0x33, count: 32))
    )

    private func bytes(_ destination: PlatformAddressDestinationFFI) -> Data? {
        guard let pointer = destination.bytes else { return nil }
        return Data(bytes: pointer, count: Int(destination.len))
    }

    func testShouldHandOverA21AndA33ByteDestinationWholeInCallerOrder() {
        let credits = [
            PlatformAddressDestinationCredit(destination: p2pqkh, credits: 700),
            PlatformAddressDestinationCredit(destination: p2pkh, credits: 500),
        ]
        PlatformAddressDestinationMarshalling.withCreditRows(credits) { rows in
            XCTAssertEqual(rows.count, 2)
            XCTAssertEqual(rows[0].destination.len, 33)
            XCTAssertEqual(bytes(rows[0].destination), p2pqkh.storageBytes)
            XCTAssertEqual(rows[0].credits, 700)
            XCTAssertEqual(rows[1].destination.len, 21)
            XCTAssertEqual(bytes(rows[1].destination), p2pkh.storageBytes)
            XCTAssertEqual(rows[1].credits, 500)
        }
    }

    func testShouldMarkTheRemainderByItsFlagAlone() {
        let fundings = [
            PlatformAddressDestinationFunding(destination: p2pkh, credits: 500),
            PlatformAddressDestinationFunding(destination: p2pqkh, credits: nil),
        ]
        PlatformAddressDestinationMarshalling.withFundingRows(fundings) { rows in
            XCTAssertEqual(rows.map(\.has_credits), [true, false])
            XCTAssertEqual(rows.map(\.credits), [500, 0])
            XCTAssertEqual(bytes(rows[1].destination), p2pqkh.storageBytes)
        }
    }

    /// A type byte 0x02 with a 20-byte hash is no address, and no bytes is
    /// none either: Rust refuses both, so Swift hands them over unchanged.
    /// No bytes go as a null pointer with a zero length.
    func testShouldPassBytesItDoesNotUnderstandToRust() {
        let notAnAddress = PlatformAddressDestination(
            storageBytes: Data([0x02] + [UInt8](repeating: 0, count: 20))
        )
        let empty = PlatformAddressDestination(storageBytes: Data())
        let credits = [
            PlatformAddressDestinationCredit(destination: notAnAddress, credits: 1),
            PlatformAddressDestinationCredit(destination: empty, credits: 1),
        ]
        PlatformAddressDestinationMarshalling.withCreditRows(credits) { rows in
            XCTAssertEqual(bytes(rows[0].destination), notAnAddress.storageBytes)
            XCTAssertNil(rows[1].destination.bytes)
            XCTAssertEqual(rows[1].destination.len, 0)
        }
        PlatformAddressDestinationMarshalling.withBytes(empty) { pointer, length in
            XCTAssertNil(pointer)
            XCTAssertEqual(length, 0)
        }
    }

    func testShouldPassAnOptionalOutputAsOneRowOrNull() {
        PlatformAddressDestinationMarshalling.withOptionalCreditRow(nil) { row in
            XCTAssertNil(row)
        }
        let output = PlatformAddressDestinationCredit(destination: p2pqkh, credits: 9)
        PlatformAddressDestinationMarshalling.withOptionalCreditRow(output) { row in
            guard let row else { return XCTFail("a change output must be passed") }
            XCTAssertEqual(bytes(row.pointee.destination), p2pqkh.storageBytes)
            XCTAssertEqual(row.pointee.credits, 9)
        }
        PlatformAddressDestinationMarshalling.withBytes(p2pqkh) { pointer, length in
            guard let pointer else { return XCTFail("bytes must be passed") }
            XCTAssertEqual(Data(bytes: pointer, count: Int(length)), p2pqkh.storageBytes)
        }
    }

    /// How many recipients an identity's transfer needs is the Rust payment
    /// API's rule: an empty list is not refused in Swift but reaches the
    /// export, which resolves the wallet handle first (an unknown one here,
    /// so the registry's `notFound`).
    func testShouldHandAnEmptyIdentityTransferToRust() async throws {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
        let signer = KeychainSigner(
            modelContainer: try DashModelContainer.createInMemory(),
            network: .testnet
        )
        do {
            _ = try await wallet.transferCreditsToAddresses(
                fromIdentityId: Data(repeating: 7, count: 32),
                destinations: [],
                signer: signer
            )
            XCTFail("a null wallet handle must not report a balance")
        } catch PlatformWalletError.notFound {
        } catch {
            XCTFail("expected notFound from the export, got \(error)")
        }
    }

    /// The Rust structs (whose own test pins these sizes on 64-bit targets)
    /// and the imported C structs must agree, or the arrays would be read
    /// misaligned.
    func testShouldLayTheRowsOutAsRustDoes() {
        XCTAssertEqual(MemoryLayout<PlatformAddressDestinationFFI>.stride, 16)
        XCTAssertEqual(MemoryLayout<PlatformAddressDestinationCreditFFI>.stride, 24)
        XCTAssertEqual(MemoryLayout<PlatformAddressDestinationFundingFFI>.stride, 32)
    }
}
