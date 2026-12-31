import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The DashPay writes of `ManagedPlatformWallet` that publish a document or
/// claim an invitation, and their `...WithWaitResult` forms: both forms of a
/// write share one body, which calls the write's `_with_wait_result` export,
/// the plain form with no slot. Here every twin runs beside its plain form
/// through the real export, with a wallet handle next to `Handle.max`, which
/// Rust's own tests use as "no such handle": the registry hands out small
/// numbers, so neither the calls nor the wallet's `deinit` reach a wallet
/// another test holds. Rust refuses before anything is signed or sent, and
/// both forms fail with the same error. These writes call their exports
/// directly, with no seam, so no test observes the slot each form hands C;
/// the compiler checks that the plain form passes `.discard` and the twin
/// `.keepWalletWrite`.
final class WalletWriteEvidenceDashPayWritesTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    /// What `write` threw, as text, or `"succeeded"`.
    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    func testShouldFailAlikeInBothFormsOfEveryDashPayWrite() async throws {
        let wallet = ManagedPlatformWallet(handle: Handle.max - 7, walletId: Data())
        let signer = KeychainSigner(
            modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let pubkey = ManagedPlatformWallet.IdentityPubkey(
            keyId: 0, keyType: .ecdsaSecp256k1, purpose: .authentication,
            securityLevel: .master, pubkeyBytes: Data(repeating: 2, count: 33))
        let update = DashPayProfileUpdate(displayName: "Alice")
        let uri = "dashpay://invite?du=alice"
        let pairs: [(String, () async throws -> Void, () async throws -> Void)] = [
            ("sendContactRequest", {
                _ = try await wallet.sendContactRequest(
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), intent: .first,
                    signer: signer)
            }, {
                _ = try await wallet.sendContactRequestWithWaitResult(
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), intent: .first,
                    signer: signer)
            }),
            ("sendContactRequest(autoAcceptProof:)", {
                _ = try await wallet.sendContactRequest(
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), intent: .again,
                    shieldedAddress: .leaveOut, accountLabel: "label", autoAcceptProof: Data([1, 2]),
                    signer: signer)
            }, {
                _ = try await wallet.sendContactRequestWithWaitResult(
                    senderIdentityId: Self.id(1), recipientIdentityId: Self.id(2), intent: .again,
                    shieldedAddress: .leaveOut, accountLabel: "label", autoAcceptProof: Data([1, 2]),
                    signer: signer)
            }),
            ("sendContactRequestFromQR", {
                _ = try await wallet.sendContactRequestFromQR(
                    senderIdentityId: Self.id(1), uri: "dash:?du=alice&dapk=00", intent: .first,
                    signer: signer)
            }, {
                _ = try await wallet.sendContactRequestFromQRWithWaitResult(
                    senderIdentityId: Self.id(1), uri: "dash:?du=alice&dapk=00", intent: .first,
                    signer: signer)
            }),
            ("acceptContactRequest", {
                _ = try await wallet.acceptContactRequest(
                    ContactRequest(handle: Handle.max - 8), signer: signer)
            }, {
                _ = try await wallet.acceptContactRequestWithWaitResult(
                    ContactRequest(handle: Handle.max - 8), signer: signer)
            }),
            ("claimInvitation", {
                _ = try await wallet.claimInvitation(
                    uri: uri, identityIndex: 0, identityPubkeys: [pubkey], signer: signer, nowUnix: 0)
            }, {
                _ = try await wallet.claimInvitationWithWaitResult(
                    uri: uri, identityIndex: 0, identityPubkeys: [pubkey], signer: signer, nowUnix: 0)
            }),
            ("createDashPayProfile", {
                _ = try await wallet.createDashPayProfile(
                    identityId: Self.id(1), update: update, signer: signer)
            }, {
                _ = try await wallet.createDashPayProfileWithWaitResult(
                    identityId: Self.id(1), update: update, signer: signer)
            }),
            ("updateDashPayProfile", {
                _ = try await wallet.updateDashPayProfile(
                    identityId: Self.id(1), update: update, signer: signer)
            }, {
                _ = try await wallet.updateDashPayProfileWithWaitResult(
                    identityId: Self.id(1), update: update, signer: signer)
            }),
            ("setDashPayContactInfo", {
                _ = try await wallet.setDashPayContactInfo(
                    identityId: Self.id(1), contactId: Self.id(2), alias: "a", note: nil, hidden: false,
                    signer: signer)
            }, {
                _ = try await wallet.setDashPayContactInfoWithWaitResult(
                    identityId: Self.id(1), contactId: Self.id(2), alias: "a", note: nil, hidden: false,
                    signer: signer)
            }),
        ]
        XCTAssertEqual(pairs.count, 8, "seven twins, the send in both of its C call paths")
        for (name, plain, withEvidence) in pairs {
            let plainRefusal = await refusal(plain)
            let evidenceRefusal = await refusal(withEvidence)
            // Rust's handle registry, which no Swift check throws: the wallet's,
            // or for the accept the request's.
            XCTAssertTrue(
                plainRefusal.hasPrefix("notFound(\"requested ") && plainRefusal.contains(" not found\""),
                "\(name) did not reach the handle registry: \(plainRefusal)")
            XCTAssertEqual(plainRefusal, evidenceRefusal, name)
        }
    }
}
