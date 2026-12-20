import XCTest
@testable import SwiftDashSDK

/// `Identifier` is `Data`, so a host can hand a wallet call an identifier (or
/// a group action id, or a key's contract-bounds id) of any length. Every
/// Rust function that takes one reads 32 bytes, so any other length is a
/// thrown `PlatformWalletError.invalidParameter` before the call, never a
/// crash of the host app.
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

    // MARK: - Contract bounds of an identity key

    private static func key(
        bounds: ManagedPlatformWallet.ContractBounds?
    ) -> ManagedPlatformWallet.IdentityPubkey {
        ManagedPlatformWallet.IdentityPubkey(
            keyId: 1,
            keyType: .ecdsaSecp256k1,
            purpose: .authentication,
            securityLevel: .high,
            pubkeyBytes: Data(repeating: 2, count: 33),
            contractBounds: bounds
        )
    }

    /// Every bounds case that carries an id, with `id` as that id, and the
    /// `contract_bounds_kind` Rust reads for it.
    private static func boundsCases(
        _ id: Data
    ) -> [(name: String, kind: UInt8, bounds: ManagedPlatformWallet.ContractBounds)] {
        [
            ("singleContract", 1, .singleContract(id: id)),
            ("singleContractDocumentType", 2, .singleContractDocumentType(id: id, documentTypeName: "note")),
            ("contractGroup", 3, .contractGroup(id: id)),
        ]
    }

    /// The bad key comes second, so the refusal also holds once an earlier
    /// key is already pinned.
    func testShouldRefuseAKeyWhoseContractBoundsIdIsNot32Bytes() {
        for length in Self.wrongLengths {
            for testCase in Self.boundsCases(length.value) {
                let keys = [Self.key(bounds: nil), Self.key(bounds: testCase.bounds)]
                var bodyRan = false
                assertInvalidParameter(
                    try ManagedPlatformWallet.withPubkeyFFIArray(
                        keys,
                        buffers: keys.map(\.pubkeyBytes)
                    ) { _, _ in bodyRan = true },
                    "\(testCase.name), \(length.name)",
                    mentioning: "ContractBounds.\(testCase.name) id must be exactly 32 bytes (got \(length.value.count))"
                )
                XCTAssertFalse(bodyRan, "\(testCase.name), \(length.name): body ran")
            }
        }
    }

    func testShouldHandRustTheKindAndIdOfContractBoundsWithA32ByteId() throws {
        for testCase in Self.boundsCases(Self.valid) {
            let keys = [Self.key(bounds: testCase.bounds)]
            let seen = try ManagedPlatformWallet.withPubkeyFFIArray(
                keys,
                buffers: keys.map(\.pubkeyBytes)
            ) { rows, count -> (kind: UInt8, id: Data?, documentType: String?) in
                XCTAssertEqual(count, 1, testCase.name)
                let row = rows![0]
                return (
                    row.contract_bounds_kind,
                    row.contract_bounds_id.map { Data(UnsafeBufferPointer(start: $0, count: 32)) },
                    row.contract_bounds_document_type.map { String(cString: $0) }
                )
            }
            XCTAssertEqual(seen.kind, testCase.kind, testCase.name)
            XCTAssertEqual(seen.id, Self.valid, testCase.name)
            XCTAssertEqual(seen.documentType, testCase.kind == 2 ? "note" : nil, testCase.name)
        }
    }

    /// The same refusal through a public call: an identity update adding a
    /// key with a 31-byte contract or group id throws before Rust is called.
    func testShouldRefuseAnIdentityUpdateAddingAKeyWithAWrongLengthBoundsId() async throws {
        let wallet = walletWithNoRustWallet()
        let signer = KeychainSigner(
            modelContainer: try DashModelContainer.createInMemory(),
            network: .testnet
        )
        for testCase in Self.boundsCases(Data(repeating: 9, count: 31)) {
            do {
                try await wallet.updateIdentity(
                    identityId: Self.valid,
                    addPublicKeys: [Self.key(bounds: testCase.bounds)],
                    signer: signer
                )
                XCTFail("\(testCase.name): expected invalidParameter, the update succeeded")
            } catch PlatformWalletError.invalidParameter(let message, _) {
                XCTAssertTrue(message.contains("ContractBounds.\(testCase.name) id"), message)
            }
        }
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

    /// A page of group actions may start at a cursor; one that is not 32
    /// bytes is a bad argument, named. No cursor, or a 32-byte one, passes
    /// the check and reaches Rust, which reports the missing wallet.
    func testShouldRefuseAGroupActionsCursorThatIsNot32Bytes() async {
        let wallet = walletWithNoRustWallet()
        for testCase in Self.wrongLengths {
            do {
                _ = try await wallet.tokenPendingGroupActions(
                    contractId: Self.valid,
                    groupContractPosition: 0,
                    startAtActionId: testCase.value
                )
                XCTFail("\(testCase.name): expected invalidParameter, the read succeeded")
            } catch PlatformWalletError.invalidParameter(let message, _) {
                XCTAssertTrue(
                    message.contains("startAtActionId must be 32 bytes, got \(testCase.value.count)"),
                    "\(testCase.name): \(message)"
                )
            } catch {
                XCTFail("\(testCase.name): expected invalidParameter, got \(error)")
            }
        }

        for cursor in [nil, Self.valid] as [Data?] {
            do {
                _ = try await wallet.tokenPendingGroupActions(
                    contractId: Self.valid,
                    groupContractPosition: 0,
                    startAtActionId: cursor
                )
                XCTFail("cursor \(String(describing: cursor?.count)): a wallet Rust does not hold was read")
            } catch PlatformWalletError.invalidParameter(let message, _) {
                XCTFail("cursor \(String(describing: cursor?.count)): refused as a bad parameter: \(message)")
            } catch {
                // Rust's error for the missing wallet: the cursor got through.
            }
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
