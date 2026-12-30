import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// `topUpIdentityFromAccountAddresses` is a bridge to
/// `platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver`:
/// it rejects an identity id it cannot marshal, hands the rest to the export
/// unchanged and maps the export's result. Nothing here reaches Platform.
final class AccountAddressTopUpTests: XCTestCase {

    private let identityId = Data((0..<32).map { UInt8($0) })

    private func wallet() -> ManagedPlatformWallet {
        ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    private final class Recorder: @unchecked Sendable {
        var identityId = Data()
        var accountIndex: UInt32 = 0
        var amount: UInt64 = 0
        var feeReserve: UInt64 = 0
        var signerWasNull = true
        var resolverWasNull = true
        var calls = 0
        var waitResultOutWasNull = false
    }

    func testRejectsIdentityIdThatIsNot32BytesBeforeTheFFI() async throws {
        let recorder = Recorder()
        do {
            _ = try await wallet().topUpFromAccountAddresses(
                identityId: Data(repeating: 1, count: 31), accountIndex: 0,
                amountCredits: 1, feeReserveCredits: 1,
                signer: try signer(), storage: WalletStorage(), waitEvidence: .discard
            ) { _, _, _, _, _, _, _, _, _ in
                recorder.calls += 1
                return PlatformWalletFFIResult(
                    code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
            }
            XCTFail("expected invalidParameter")
        } catch PlatformWalletError.invalidParameter(let message, _) {
            XCTAssertTrue(
                message.contains("identityId must be 32 bytes, got 31"), "got \(message)")
        } catch {
            XCTFail("expected invalidParameter, got \(error)")
        }
        XCTAssertEqual(recorder.calls, 0)
    }

    /// Every argument reaches the export as given, with both handles, and the
    /// balance the export writes is returned.
    func testHandsItsArgumentsToTheExportAndReturnsItsBalance() async throws {
        let recorder = Recorder()
        let balance = try await wallet().topUpFromAccountAddresses(
            identityId: identityId, accountIndex: 7,
            amountCredits: 123_456, feeReserveCredits: 789,
            signer: try signer(), storage: WalletStorage(), waitEvidence: .discard
        ) { _, idPtr, accountIndex, amount, feeReserve, signer, resolver, outBalance, waitResultOut in
            recorder.calls += 1
            recorder.waitResultOutWasNull = waitResultOut == nil
            recorder.identityId = Data(bytes: idPtr!, count: 32)
            recorder.accountIndex = accountIndex
            recorder.amount = amount
            recorder.feeReserve = feeReserve
            recorder.signerWasNull = signer == nil
            recorder.resolverWasNull = resolver == nil
            outBalance!.pointee = 42
            return PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }.value

        XCTAssertEqual(balance, 42)
        XCTAssertTrue(recorder.waitResultOutWasNull, "the plain form asks for no evidence")
        XCTAssertEqual(recorder.calls, 1)
        XCTAssertEqual(recorder.identityId, identityId)
        XCTAssertEqual(recorder.accountIndex, 7)
        XCTAssertEqual(recorder.amount, 123_456)
        XCTAssertEqual(recorder.feeReserve, 789)
        XCTAssertFalse(recorder.signerWasNull)
        XCTAssertFalse(recorder.resolverWasNull)
    }

    /// Well-formed arguments reach the real export, which resolves the wallet
    /// handle first: an unknown handle comes back as the registry's `notFound`.
    func testWellFormedCallReachesTheExportAndMapsItsCode() async throws {
        do {
            _ = try await wallet().topUpIdentityFromAccountAddresses(
                identityId: identityId, accountIndex: 0,
                amountCredits: 100_000_000, feeReserveCredits: 50_000_000,
                signer: try signer()
            )
            XCTFail("a null wallet handle must not report a balance")
        } catch PlatformWalletError.notFound {
        } catch {
            XCTFail("expected notFound from the export, got \(error)")
        }
    }
}
