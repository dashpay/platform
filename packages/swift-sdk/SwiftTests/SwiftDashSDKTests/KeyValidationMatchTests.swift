import XCTest

@testable import SwiftDashSDK

/// `KeyValidation.matchPrivateKeyToPublicKeys`: which of an identity's keys a
/// private key is matched to. Rust picks it in one call
/// (`dash_sdk_identity_public_key_id_for_private_key`): of the keys dpp's
/// ownership check matches (an ECDSA_SECP256K1 key by its point, stored
/// compressed or uncompressed), an enabled key first, then the lowest key id.
/// So when an identity holds a point twice (stored uncompressed and since
/// disabled, beside its compressed replacement), a manually imported private
/// key is linked to the key that can still sign.
final class KeyValidationMatchTests: XCTestCase {

    /// Private key 1, whose point is the secp256k1 generator G.
    private let privateKey = Data(repeating: 0, count: 31) + Data([1])
    /// G compressed (33 bytes; its y is even).
    private let compressedPoint = KeyValidationMatchTests.bytes(
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
    )
    /// G uncompressed (65 bytes).
    private let uncompressedPoint = KeyValidationMatchTests.bytes(
        "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
            + "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8"
    )
    /// 2G compressed: the point of private key 2, not of `privateKey`.
    private let otherPoint = KeyValidationMatchTests.bytes(
        "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
    )

    private static func bytes(_ hex: String) -> Data {
        guard let data = Data(hexString: hex) else {
            preconditionFailure("not hex: \(hex)")
        }
        return data
    }

    private func key(_ id: KeyID, _ data: Data, disabled: Bool = false) -> IdentityPublicKey {
        IdentityPublicKey(
            id: id,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .ecdsaSecp256k1,
            readOnly: false,
            data: data,
            disabledAt: disabled ? 1_700_000_000_000 : nil
        )
    }

    /// The id of the key `privateKey` is matched to among `keys`.
    private func matchedId(_ keys: [IdentityPublicKey]) -> KeyID? {
        KeyValidation.matchPrivateKeyToPublicKeys(privateKeyData: privateKey, publicKeys: keys)?.id
    }

    func testShouldUseTheCompressedPointRustDerivesFromThePrivateKey() throws {
        XCTAssertEqual(
            try identityKeyData(privateKey: privateKey, keyType: .ecdsaSecp256k1),
            compressedPoint
        )
    }

    func testShouldMatchTheEnabledCompressedKeyOverTheDisabledUncompressedKeyOfThePoint() {
        // Key 4 held the point uncompressed and was disabled; key 6 is its
        // compressed, enabled replacement. The order passed does not matter.
        let disabled = key(4, uncompressedPoint, disabled: true)
        let enabled = key(6, compressedPoint)
        XCTAssertEqual(matchedId([disabled, enabled]), 6)
        XCTAssertEqual(matchedId([enabled, disabled]), 6)
    }

    func testShouldMatchAnEnabledKeyOverADisabledKeyOfTheSameDataAndALowerId() {
        let keys = [
            key(4, compressedPoint, disabled: true),
            key(6, compressedPoint),
        ]
        XCTAssertEqual(matchedId(keys), 6)
    }

    func testShouldMatchTheLowestIdOfTheDisabledKeysWhenNoEnabledKeyMatches() {
        let keys = [
            key(2, otherPoint),
            key(5, compressedPoint, disabled: true),
            key(4, uncompressedPoint, disabled: true),
        ]
        XCTAssertEqual(matchedId(keys), 4)
    }

    func testShouldMatchAKeyHeldOnlyUncompressed() {
        let keys = [
            key(2, otherPoint),
            key(3, uncompressedPoint),
        ]
        XCTAssertEqual(matchedId(keys), 3)
    }

    func testShouldMatchTheLowestKeyIdAmongEnabledMatchesInAnyOrder() {
        XCTAssertEqual(matchedId([key(6, compressedPoint), key(7, uncompressedPoint)]), 6)
        XCTAssertEqual(matchedId([key(7, uncompressedPoint), key(6, compressedPoint)]), 6)
    }

    func testShouldReturnTheKeyItselfForAKeyIdAbove255() {
        let enabled = key(300, compressedPoint)
        let matched = KeyValidation.matchPrivateKeyToPublicKeys(
            privateKeyData: privateKey,
            publicKeys: [key(4, uncompressedPoint, disabled: true), enabled]
        )
        XCTAssertEqual(matched, enabled)
    }

    func testShouldMatchNoKeyOfAnotherPoint() {
        XCTAssertNil(matchedId([key(2, otherPoint)]))
        XCTAssertNil(matchedId([key(2, otherPoint, disabled: true)]))
        XCTAssertNil(matchedId([]))
    }

    func testShouldMatchNoKeyForAPrivateKeyOfAnotherSize() {
        // An ECDSA_SECP256K1 key takes a 32 byte private key; a 64 byte one
        // (an ML-KEM seed's size) matches nothing rather than failing.
        XCTAssertNil(
            KeyValidation.matchPrivateKeyToPublicKeys(
                privateKeyData: Data(repeating: 7, count: 64),
                publicKeys: [key(6, compressedPoint)]
            )
        )
    }
}
