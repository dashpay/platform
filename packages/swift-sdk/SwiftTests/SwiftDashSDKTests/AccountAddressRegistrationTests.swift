import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// `registerIdentityFromAccountAddresses` is a bridge to
/// `platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`:
/// it rejects a registration with no key, hands the rest to the export
/// unchanged and maps the export's result. Nothing here reaches Platform.
final class AccountAddressRegistrationTests: XCTestCase {

    private func wallet() -> ManagedPlatformWallet {
        ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    private func keys() -> [ManagedPlatformWallet.IdentityPubkey] {
        [
            .init(
                keyId: 0, keyType: .ecdsaSecp256k1, purpose: .authentication,
                securityLevel: .master, pubkeyBytes: Data(repeating: 2, count: 33)),
            .init(
                keyId: 1, keyType: .ecdsaSecp256k1, purpose: .authentication,
                securityLevel: .high, pubkeyBytes: Data(repeating: 3, count: 33)),
        ]
    }

    private final class Recorder: @unchecked Sendable {
        var identityIndex: UInt32 = 0
        var keyIds: [UInt32] = []
        var keyBytes: [Data] = []
        var accountIndex: UInt32 = 0
        var amount: UInt64 = 0
        var identitySigner: OpaquePointer?
        var addressSigner: OpaquePointer?
        var resolverWasNull = true
        var calls = 0
        var waitResultOutWasNull = false
    }

    func testRejectsARegistrationWithoutKeysBeforeTheFFI() async throws {
        let recorder = Recorder()
        do {
            _ = try await wallet().registerFromAccountAddresses(
                accountIndex: 0, amountCredits: 1, identityIndex: 0,
                identityPubkeys: [],
                identitySigner: try signer(), addressSigner: try signer(),
                storage: WalletStorage(), waitEvidence: .discard
            ) { _, _, _, _, _, _, _, _, _, _, _, _ in
                recorder.calls += 1
                return PlatformWalletFFIResult(
                    code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
            }
            XCTFail("expected invalidParameter")
        } catch PlatformWalletError.invalidParameter(let message, _) {
            XCTAssertTrue(message.contains("identityPubkeys is empty"), "got \(message)")
        } catch {
            XCTFail("expected invalidParameter, got \(error)")
        }
        XCTAssertEqual(recorder.calls, 0)
    }

    /// Every argument reaches the export as given, each signer in its own
    /// role, and the identity id the export writes is returned.
    func testHandsItsArgumentsToTheExportAndReturnsItsIdentity() async throws {
        let recorder = Recorder()
        let identityId = Data((0..<32).map { UInt8($0) })
        let identitySigner = try signer()
        let addressSigner = try signer()
        let created = try await wallet().registerFromAccountAddresses(
            accountIndex: 7, amountCredits: 123_456, identityIndex: 3,
            identityPubkeys: keys(),
            identitySigner: identitySigner, addressSigner: addressSigner,
            storage: WalletStorage(), waitEvidence: .discard
        ) {
            _, identityIndex, rows, rowsCount, identitySigner, addressSigner, resolver,
            accountIndex, amount, outId, outHandle, waitResultOut in
            recorder.waitResultOutWasNull = waitResultOut == nil
            recorder.calls += 1
            recorder.identityIndex = identityIndex
            for row in UnsafeBufferPointer(start: rows, count: Int(rowsCount)) {
                recorder.keyIds.append(row.key_id)
                recorder.keyBytes.append(Data(bytes: row.pubkey_bytes, count: Int(row.pubkey_len)))
            }
            recorder.accountIndex = accountIndex
            recorder.amount = amount
            recorder.identitySigner = identitySigner
            recorder.addressSigner = addressSigner
            recorder.resolverWasNull = resolver == nil
            withUnsafeMutableBytes(of: &outId!.pointee) { $0.copyBytes(from: identityId) }
            // No managed identity is registered under this handle: releasing
            // it is refused by the registry and changes nothing.
            outHandle!.pointee = Handle.max
            return PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }.value

        XCTAssertEqual(created.identityId, identityId)
        XCTAssertTrue(recorder.waitResultOutWasNull, "the plain form asks for no evidence")
        XCTAssertEqual(recorder.calls, 1)
        XCTAssertEqual(recorder.identityIndex, 3)
        XCTAssertEqual(recorder.keyIds, [0, 1])
        XCTAssertEqual(recorder.keyBytes, keys().map(\.pubkeyBytes))
        XCTAssertEqual(recorder.accountIndex, 7)
        XCTAssertEqual(recorder.amount, 123_456)
        XCTAssertEqual(recorder.identitySigner, identitySigner.handle)
        XCTAssertEqual(recorder.addressSigner, addressSigner.handle)
        XCTAssertNotEqual(recorder.identitySigner, recorder.addressSigner)
        XCTAssertFalse(recorder.resolverWasNull)
    }

    /// A success that names no identity handle is not a registration the
    /// caller can use: it may have been sent, and is reported so.
    func testReportsASuccessWithoutAnIdentityHandleAsAHandbackFailure() async throws {
        do {
            _ = try await wallet().registerFromAccountAddresses(
                accountIndex: 0, amountCredits: 1, identityIndex: 0,
                identityPubkeys: keys(),
                identitySigner: try signer(), addressSigner: try signer(),
                storage: WalletStorage(), waitEvidence: .discard
            ) { _, _, _, _, _, _, _, _, _, _, _, _ in
                PlatformWalletFFIResult(
                    code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
            }
            XCTFail("expected walletOperation")
        } catch PlatformWalletError.walletOperation(let message, _) {
            XCTAssertTrue(message.contains("identity handle not returned"), "got \(message)")
        } catch {
            XCTFail("expected walletOperation, got \(error)")
        }
    }

    /// Well-formed arguments reach the real export, which resolves the wallet
    /// handle first: an unknown handle comes back as the registry's `notFound`.
    func testWellFormedCallReachesTheExportAndMapsItsCode() async throws {
        do {
            _ = try await wallet().registerIdentityFromAccountAddresses(
                accountIndex: 0, amountCredits: 100_000_000, identityIndex: 0,
                identityPubkeys: keys(), signer: try signer()
            )
            XCTFail("a null wallet handle must not report an identity")
        } catch PlatformWalletError.notFound {
        } catch {
            XCTFail("expected notFound from the export, got \(error)")
        }
    }
}
