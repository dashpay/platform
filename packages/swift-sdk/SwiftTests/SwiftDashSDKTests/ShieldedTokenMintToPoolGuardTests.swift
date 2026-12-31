import XCTest
@testable import SwiftDashSDK

/// Input guards of `shieldedTokenMintToPoolFromIdentity`: every guard throws
/// before any FFI call, so a fake handle is never dereferenced. The amount
/// and the note's length have no guard here: Rust and Platform judge them.
@MainActor
final class ShieldedTokenMintToPoolGuardTests: XCTestCase {
    private static let noopCalls: PlatformWalletNativeTeardownCalls = {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
    }()

    private func makeSigner() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    private func call(
        _ manager: PlatformWalletManager,
        walletId: Data = Data(repeating: 1, count: 32),
        identityId: Data = Data(repeating: 2, count: 32),
        dataContractId: Data = Data(repeating: 3, count: 32),
        publicNote: String? = "note"
    ) async throws {
        try await manager.shieldedTokenMintToPoolFromIdentity(
            walletId: walletId, shieldedAccount: 0, identityId: identityId,
            dataContractId: dataContractId, tokenContractPosition: 0, amount: 1,
            publicNote: publicNote, identitySigner: makeSigner())
    }

    private func assertInvalidParameter(
        _ operation: () async throws -> Void, _ what: String,
        file: StaticString = #filePath, line: UInt = #line
    ) async {
        do {
            try await operation()
            XCTFail("\(what): expected invalidParameter, call succeeded", file: file, line: line)
        } catch PlatformWalletError.invalidParameter {
            // expected
        } catch {
            XCTFail("\(what): expected invalidParameter, got \(error)", file: file, line: line)
        }
    }

    func testWalletIdNot32BytesThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 194, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, walletId: Data(repeating: 1, count: 31)) }, "walletId 31")
        await assertInvalidParameter({ try await self.call(manager, walletId: Data(repeating: 1, count: 33)) }, "walletId 33")
    }

    func testIdentityIdNot32BytesThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 195, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, identityId: Data(repeating: 2, count: 31)) }, "identityId 31")
        await assertInvalidParameter({ try await self.call(manager, identityId: Data(repeating: 2, count: 33)) }, "identityId 33")
    }

    func testPublicNoteWithNulCharacterThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 197, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, publicNote: "a\u{0000}b") }, "note with NUL inside")
        await assertInvalidParameter({ try await self.call(manager, publicNote: "\u{0000}") }, "note of one NUL")
    }

    func testDataContractIdNot32BytesThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 196, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, dataContractId: Data(repeating: 3, count: 31)) }, "dataContractId 31")
        await assertInvalidParameter({ try await self.call(manager, dataContractId: Data()) }, "dataContractId empty")
    }

    func testUnconfiguredManagerThrowsInvalidHandle() async {
        let manager = PlatformWalletManager()
        do {
            try await call(manager)
            XCTFail("expected invalidHandle, call succeeded")
        } catch PlatformWalletError.invalidHandle {
            // expected
        } catch {
            XCTFail("expected invalidHandle, got \(error)")
        }
    }
}
