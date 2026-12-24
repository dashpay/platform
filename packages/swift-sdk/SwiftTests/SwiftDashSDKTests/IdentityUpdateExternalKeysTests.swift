import SwiftData
import XCTest
@testable import SwiftDashSDK

/// The external key ids of `ManagedPlatformWallet.updateIdentity` reach Rust, which refuses an
/// id that names no key the update adds. On a native wallet with a mock SDK: no network. What
/// Rust stores for an external key is tested there (`update_identity_tests.rs`).
@MainActor
final class IdentityUpdateExternalKeysTests: XCTestCase {
    private func updateError(externalKeyIds: [UInt32]) async throws -> Error? {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)
        let wallet = try await manager.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: sdk.network)
        var thrown: Error?
        do {
            try await wallet.updateIdentity(
                identityId: Data(repeating: 1, count: 32),
                addPublicKeys: [
                    .init(
                        keyId: 5, keyType: .ecdsaHash160, purpose: .authentication,
                        securityLevel: .high, pubkeyBytes: Data(repeating: 7, count: 20))
                ],
                externalKeyIds: externalKeyIds,
                disablePublicKeyIds: [2],
                signer: KeychainSigner(modelContainer: container, network: sdk.network))
        } catch {
            thrown = error
        }
        _ = await manager.shutdown()
        return thrown
    }

    func testShouldRefuseAnExternalKeyIdTheUpdateDoesNotAdd() async throws {
        // Key 2 is the one the update disables, not one it adds.
        guard case PlatformWalletError.invalidParameter(let message, _)? =
            try await updateError(externalKeyIds: [5, 2])
        else {
            return XCTFail("expected invalidParameter")
        }
        XCTAssertTrue(message.contains("external key id 2 names no key this update adds"), message)
    }

    func testShouldTakeAnExternalKeyIdTheUpdateAdds() async throws {
        // Past that check, the update stops at an identity this wallet does not hold.
        let error = try await updateError(externalKeyIds: [5])
        XCTAssertNotNil(error)
        if case PlatformWalletError.invalidParameter(let message, _)? = error {
            XCTFail(message)
        }
    }
}
