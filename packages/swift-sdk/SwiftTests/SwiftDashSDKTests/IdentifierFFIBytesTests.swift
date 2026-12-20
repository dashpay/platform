import XCTest
@testable import SwiftDashSDK

/// `Identifier` is `Data`, so a host can hand a wallet call an identifier of
/// any length. Every Rust function that takes one reads 32 bytes, so any
/// other length is a thrown `PlatformWalletError.invalidParameter` before the
/// call, never a crash of the host app.
final class IdentifierFFIBytesTests: XCTestCase {
    private static let wrongLengths: [(name: String, value: Data)] = [
        ("empty", Data()),
        ("too short", Data(repeating: 0xAB, count: 31)),
        ("too long", Data(repeating: 0xAB, count: 33)),
    ]

    /// 32 distinct bytes, so a test sees exactly which bytes crossed.
    private static let valid = Data((0..<32).map { UInt8($0) })

    private func assertInvalidParameter<T>(
        _ expression: @autoclosure () throws -> T,
        _ caseName: String,
        mentioning expected: String? = nil,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(try expression(), caseName, file: file, line: line) { error in
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail(
                    "\(caseName): expected invalidParameter, got \(error)",
                    file: file,
                    line: line
                )
            }
            if let expected {
                XCTAssertTrue(
                    message.contains(expected),
                    "\(caseName): \(message)",
                    file: file,
                    line: line
                )
            }
        }
    }

    // MARK: - The marshalling helpers

    func testShouldRefuseAnIdentifierThatIsNot32BytesWithoutRunningTheBody() {
        for testCase in Self.wrongLengths {
            var bodyRan = false
            assertInvalidParameter(
                try testCase.value.withFFIBytes { _ in bodyRan = true },
                testCase.name,
                mentioning: "got \(testCase.value.count)"
            )
            XCTAssertFalse(bodyRan, "\(testCase.name): body ran on a refused identifier")
        }
    }

    func testShouldHandTheBodyExactlyThe32BytesOfAValidIdentifier() throws {
        let seen = try Self.valid.withFFIBytes { ptr in
            Data(UnsafeBufferPointer(start: ptr, count: 32))
        }
        XCTAssertEqual(seen, Self.valid)
    }

    func testShouldPassThroughAnErrorTheBodyThrows() {
        struct BodyError: Error {}
        XCTAssertThrowsError(try Self.valid.withFFIBytes { _ in throw BodyError() }) { error in
            XCTAssertTrue(error is BodyError, "expected the body's error, got \(error)")
        }
    }

    func testShouldRefuseAnIdentifierThatIsNot32BytesAsAByteArray() throws {
        for testCase in Self.wrongLengths {
            assertInvalidParameter(
                try testCase.value.toFFIByteArray(),
                testCase.name,
                mentioning: "got \(testCase.value.count)"
            )
        }
        XCTAssertEqual(try Self.valid.toFFIByteArray(), Array(Self.valid))
    }

    func testShouldRefuseAGroupActionIdThatIsNot32Bytes() throws {
        for testCase in Self.wrongLengths {
            let mode = GroupActionMode.signExisting(
                position: 1,
                actionId: testCase.value,
                actionIsProposer: false
            )
            assertInvalidParameter(try mode.toFFITuple(), testCase.name, mentioning: "actionId")
        }

        let signed = try GroupActionMode.signExisting(
            position: 3,
            actionId: Self.valid,
            actionIsProposer: true
        ).toFFITuple()
        XCTAssertEqual(signed.kind, 2)
        XCTAssertEqual(signed.position, 3)
        XCTAssertEqual(signed.actionId, Self.valid)
        XCTAssertTrue(signed.actionIsProposer)

        XCTAssertNil(try GroupActionMode.none.toFFITuple().actionId)
        XCTAssertNil(try GroupActionMode.propose(position: 2).toFFITuple().actionId)
    }

    // MARK: - Public wallet calls

    /// A wallet over `NULL_HANDLE`: Rust holds no wallet for it, so a call
    /// that gets past the identifier check fails in Rust with an error other
    /// than `invalidParameter`, and one that does not never reaches Rust.
    private func walletWithNoRustWallet() -> ManagedPlatformWallet {
        ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data(repeating: 7, count: 32))
    }

    func testShouldRefuseAProfileReadForAnIdentityIdThatIsNot32Bytes() {
        let wallet = walletWithNoRustWallet()
        for testCase in Self.wrongLengths {
            assertInvalidParameter(
                try wallet.getDashPayProfile(identityId: testCase.value),
                testCase.name
            )
        }
    }

    func testShouldRefuseAContactProfileReadWhenEitherIdIsNot32Bytes() {
        let wallet = walletWithNoRustWallet()
        for testCase in Self.wrongLengths {
            assertInvalidParameter(
                try wallet.getContactProfile(
                    ownerIdentityId: testCase.value,
                    contactIdentityId: Self.valid
                ),
                "owner \(testCase.name)"
            )
            assertInvalidParameter(
                try wallet.getContactProfile(
                    ownerIdentityId: Self.valid,
                    contactIdentityId: testCase.value
                ),
                "contact \(testCase.name)"
            )
        }
    }

    func testShouldRefuseAContactCheckForAContactIdThatIsNot32Bytes() {
        let identity = ManagedIdentity(handle: NULL_HANDLE)
        for testCase in Self.wrongLengths {
            assertInvalidParameter(
                try identity.isContactEstablished(contactId: testCase.value),
                testCase.name
            )
        }
    }

    /// A 32-byte id passes the check and reaches Rust, which then reports
    /// the missing wallet or identity, not a bad parameter.
    func testShouldPassA32ByteIdentifierThroughToRust() {
        let wallet = walletWithNoRustWallet()
        let identity = ManagedIdentity(handle: NULL_HANDLE)
        let calls: [(name: String, call: () throws -> Void)] = [
            ("getDashPayProfile", { _ = try wallet.getDashPayProfile(identityId: Self.valid) }),
            ("getContactProfile", {
                _ = try wallet.getContactProfile(
                    ownerIdentityId: Self.valid,
                    contactIdentityId: Self.valid
                )
            }),
            ("isContactEstablished", { _ = try identity.isContactEstablished(contactId: Self.valid) }),
        ]
        for (name, call) in calls {
            XCTAssertThrowsError(try call(), name) { error in
                if case PlatformWalletError.invalidParameter(let message, _) = error {
                    XCTFail("\(name): a 32-byte id was refused: \(message)")
                }
            }
        }
    }
}
