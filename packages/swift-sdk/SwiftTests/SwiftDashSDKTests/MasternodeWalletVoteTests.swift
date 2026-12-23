import XCTest
@testable import SwiftDashSDK

/// Input guards of `castMasternodeContestedResourceVote`: every guard throws
/// before any FFI call, so a fake handle is never dereferenced.
@MainActor
final class MasternodeWalletVoteTests: XCTestCase {
    private static let noopCalls: PlatformWalletNativeTeardownCalls = {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
    }()

    private func call(
        _ manager: PlatformWalletManager,
        walletId: Data = Data(repeating: 1, count: 32),
        proTxHash: Data = Data(repeating: 2, count: 32),
        documentTypeName: String = "domain",
        indexValues: [String] = ["dash", "alice"],
        choice: ContestedResourceVoteChoice = .abstain
    ) async throws {
        _ = try await manager.castMasternodeContestedResourceVote(
            walletId: walletId, proTxHash: proTxHash,
            dataContractId: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
            documentTypeName: documentTypeName, indexName: "parentNameAndLabel",
            indexValues: indexValues, choice: choice)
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
        let manager = PlatformWalletManager.makeForTesting(handle: 191, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, walletId: Data(repeating: 1, count: 31)) }, "walletId 31")
        await assertInvalidParameter({ try await self.call(manager, walletId: Data(repeating: 1, count: 33)) }, "walletId 33")
    }

    func testProTxHashNot32BytesThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 192, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, proTxHash: Data(repeating: 2, count: 20)) }, "proTxHash 20")
        await assertInvalidParameter({ try await self.call(manager, proTxHash: Data()) }, "proTxHash empty")
    }

    /// A C string ends at its first NUL, so such a value would reach Rust cut short.
    func testStringWithNULThrowsInvalidParameter() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 193, calls: Self.noopCalls)
        await assertInvalidParameter({ try await self.call(manager, documentTypeName: "do\u{0}main") }, "documentTypeName with NUL")
        await assertInvalidParameter({ try await self.call(manager, choice: .towardsIdentity("abc\u{0}def")) }, "contender with NUL")
    }

    func testUnconfiguredManagerThrowsInvalidParameter() async {
        let manager = PlatformWalletManager()
        await assertInvalidParameter({ try await self.call(manager) }, "unconfigured manager")
    }
}
