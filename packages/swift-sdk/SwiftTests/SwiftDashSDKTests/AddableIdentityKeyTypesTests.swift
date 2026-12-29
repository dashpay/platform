import XCTest

@testable import SwiftDashSDK

/// `ManagedPlatformWallet.addableKeyTypes`: the array Rust reports, decoded
/// in its order.
final class AddableIdentityKeyTypesTests: XCTestCase {

    private func decode(
        _ rows: [AddableKeyTypeFFI]
    ) throws -> [ManagedPlatformWallet.AddableKeyType] {
        var rows = rows
        return try rows.withUnsafeMutableBufferPointer { buffer in
            try ManagedPlatformWallet.addableKeyTypes(buffer.baseAddress, count: UInt(buffer.count))
        }
    }

    func testShouldDecodeEachTypeInTheOrderRustReports() throws {
        XCTAssertEqual(
            try decode([
                AddableKeyTypeFFI(key_type: 5, lasting: true, temporary: false),
                AddableKeyTypeFFI(key_type: 0, lasting: false, temporary: true),
            ]),
            [
                .init(keyType: .mlDsa65, lasting: true, temporary: false),
                .init(keyType: .ecdsaSecp256k1, lasting: false, temporary: true),
            ]
        )
    }

    func testShouldDecodeNoTypesFromANullArray() throws {
        XCTAssertEqual(try ManagedPlatformWallet.addableKeyTypes(nil, count: 0), [])
    }

    func testShouldRefuseAKeyTypeItDoesNotKnow() {
        XCTAssertThrowsError(
            try decode([AddableKeyTypeFFI(key_type: .max, lasting: true, temporary: true)])
        ) { error in
            guard case PlatformWalletError.deserialization = error else {
                return XCTFail("unexpected error \(error)")
            }
        }
    }
}
