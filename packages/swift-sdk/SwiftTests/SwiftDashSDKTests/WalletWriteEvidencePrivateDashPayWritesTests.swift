import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// A wrapping key storage that has no key and keeps none. No call here gets as
/// far as asking it.
private final class NoWrappingKeyStorage: KeyExchangeWrappingKeyStorage, @unchecked Sendable {
    func readWrappingKey(walletId: Data) -> KeyExchangeWrappingKeyRead { .notFound }
    func storeWrappingKey(_ key: Data, walletId: Data) -> KeyExchangeWrappingKeyWrite { .stored }
}

/// The DashPay writes paid from the shielded pool (private contact requests
/// and their accepts, the accept that replies in kind, requests through a key
/// exchange and their accept, the key exchange, the private document entry)
/// and their `...WithWaitResult` forms: both forms of a write share one body,
/// which calls the write's `_with_wait_result` export, the plain form with no
/// slot. Here every twin runs beside its plain form through the real export,
/// with a manager handle next to `Handle.max`, which Rust's own tests use as
/// "no such handle": the registry hands out small numbers, so the calls miss
/// every live manager another test holds. Rust refuses before anything is
/// reserved, paid or sent; both forms fail with the same error and are
/// admitted under the same operation name. These writes call their exports
/// directly, with no seam, so no test observes the slot each form hands C; the
/// compiler checks that the plain form passes `.discard` and the twin
/// `.keepWalletWrite`.
@MainActor
final class WalletWriteEvidencePrivateDashPayWritesTests: XCTestCase {
    private static let noopTeardownCalls: PlatformWalletNativeTeardownCalls = {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
    }()

    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    func testShouldFailAlikeAndBeAdmittedAlikeInBothFormsOfEveryPrivateDashPayWrite() async throws {
        let handle = Handle.max - 9
        let manager = PlatformWalletManager.makeForTesting(handle: handle, calls: Self.noopTeardownCalls)
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let resolver = MnemonicResolver()
        let signer = KeychainSigner(
            modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let store = KeyExchangeSecretStore(storage: NoWrappingKeyStorage())
        let wid = Self.id(0x5A)
        let request = ContactRequest(handle: Handle.max - 10)
        let code = "dash:?du=alice&dapk=" + (Data([0x80, 0, 0, 3, 0xE7, 32]) + Data(repeating: 9, count: 32))
            .toBase58String()
        let pairs: [(String, String, () async throws -> Void, () async throws -> Void)] = [
            ("sendPrivateContactRequest", "sendPrivateContactRequest", {
                _ = try await manager.sendPrivateContactRequest(
                    walletId: wid, resolver: resolver, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), intent: .first, accountLabel: "label",
                    autoAcceptProof: Data([1, 2]), signer: signer)
            }, {
                _ = try await manager.sendPrivateContactRequestWithWaitResult(
                    walletId: wid, resolver: resolver, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), intent: .first, accountLabel: "label",
                    autoAcceptProof: Data([1, 2]), signer: signer)
            }),
            ("acceptPrivateContactRequest", "acceptPrivateContactRequest", {
                _ = try await manager.acceptPrivateContactRequest(
                    walletId: wid, resolver: resolver, request: request, signer: signer)
            }, {
                _ = try await manager.acceptPrivateContactRequestWithWaitResult(
                    walletId: wid, resolver: resolver, request: request, signer: signer)
            }),
            ("acceptContactRequestReplyingInKind", "acceptContactRequestReplyingInKind", {
                _ = try await manager.acceptContactRequestReplyingInKind(
                    walletId: wid, resolver: resolver, request: request, signer: signer)
            }, {
                _ = try await manager.acceptContactRequestReplyingInKindWithWaitResult(
                    walletId: wid, resolver: resolver, request: request, signer: signer)
            }),
            ("sendKeyExchangeContactRequest", "sendKeyExchangeContactRequest", {
                _ = try await manager.sendKeyExchangeContactRequest(
                    walletId: wid, resolver: resolver, secretStore: store, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), intent: .first, accountLabel: "label")
            }, {
                _ = try await manager.sendKeyExchangeContactRequestWithWaitResult(
                    walletId: wid, resolver: resolver, secretStore: store, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), intent: .first, accountLabel: "label")
            }),
            ("sendKeyExchangeContactRequest(contactCode:)", "sendKeyExchangeContactRequestFromCode", {
                _ = try await manager.sendKeyExchangeContactRequest(
                    walletId: wid, resolver: resolver, secretStore: store, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), contactCode: code)
            }, {
                _ = try await manager.sendKeyExchangeContactRequestWithWaitResult(
                    walletId: wid, resolver: resolver, secretStore: store, senderIdentityId: Self.id(1),
                    recipientIdentityId: Self.id(2), contactCode: code)
            }),
            ("acceptContactRequestThroughKeyExchange", "acceptContactRequestThroughKeyExchange", {
                _ = try await manager.acceptContactRequestThroughKeyExchange(
                    walletId: wid, resolver: resolver, secretStore: store, request: request)
            }, {
                _ = try await manager.acceptContactRequestThroughKeyExchangeWithWaitResult(
                    walletId: wid, resolver: resolver, secretStore: store, request: request)
            }),
            ("sendKeyExchange", "sendKeyExchange", {
                _ = try await manager.sendKeyExchange(
                    walletId: wid, resolver: resolver, secretStore: store,
                    initiatorIdentityId: Self.id(1), recipientIdentityId: Self.id(2))
            }, {
                _ = try await manager.sendKeyExchangeWithWaitResult(
                    walletId: wid, resolver: resolver, secretStore: store,
                    initiatorIdentityId: Self.id(1), recipientIdentityId: Self.id(2))
            }),
            ("createPrivateDocumentEntry", "createPrivateDocumentEntry", {
                _ = try await manager.createPrivateDocumentEntry(
                    walletId: wid, resolver: resolver, contractId: Self.id(3), documentTypeName: "note",
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), recipientKeyId: 0,
                    auth: .anonymous, propertiesJSON: "{}")
            }, {
                _ = try await manager.createPrivateDocumentEntryWithWaitResult(
                    walletId: wid, resolver: resolver, contractId: Self.id(3), documentTypeName: "note",
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), recipientKeyId: 0,
                    auth: .anonymous, propertiesJSON: "{}")
            }),
        ]
        XCTAssertEqual(pairs.count, 8)
        for (name, operation, plain, withEvidence) in pairs {
            admitted = []
            let plainRefusal = await refusal(plain)
            let plainAdmitted = admitted
            admitted = []
            let evidenceRefusal = await refusal(withEvidence)
            // Rust's registries, which no Swift check names: the manager's, or
            // for the three accepts the request's, which they look up first.
            let managerRefusal = plainRefusal.hasPrefix("invalidHandle(\"invalid manager handle: \(handle)\"")
            let requestRefusal = plainRefusal.hasPrefix(
                "notFound(\"requested platform_wallet::wallet::identity::types::dashpay::contact_request::"
                    + "ContactRequest not found\"")
            XCTAssertTrue(
                managerRefusal || requestRefusal, "\(name) did not reach a handle registry: \(plainRefusal)")
            XCTAssertEqual(plainRefusal, evidenceRefusal, name)
            XCTAssertEqual(plainAdmitted, [operation], "\(name) admission")
            XCTAssertEqual(admitted, plainAdmitted, "\(name): the twin is admitted as the plain form is")
        }
        XCTAssertFalse(manager.hasAdmittedNativeOp)
        await manager.shutdown()
    }
}
