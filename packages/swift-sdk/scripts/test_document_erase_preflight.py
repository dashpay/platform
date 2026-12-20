#!/usr/bin/env python3
"""Compile the real Settings erase route against a single-operation wallet stub."""

from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
VIEWS = ROOT / "SwiftExampleApp/SwiftExampleApp/Views"


@unittest.skipUnless(shutil.which("swiftc"), "Swift compiler unavailable")
class DocumentErasePreflightTests(unittest.TestCase):
    def test_should_display_rust_outcomes_without_orchestrating_an_erase(self):
        source = (VIEWS / "TransitionDetailView.swift").read_text()
        start = source.index("  private func executeDocumentErase(")
        end = source.index("\n  private func executeDocumentTransfer(", start)
        display = (VIEWS / "DocumentsView.swift").read_text()
        display_start = display.index("func describeDocumentEraseOutcome(")
        display_end = display.index("struct EraseDocumentView:", display_start)
        # Compile the real classifier too: the route now uses its submission
        # hold and preserves the payment class when wrapping an unknown outcome.
        payment_failure = (VIEWS.parent / "Utils/PaymentFailure.swift").read_text()
        payment_failure = payment_failure.replace("import SwiftDashSDK\n", "")
        harness = r'''
import Foundation

enum SDKError: Error { case invalidParameter(String) }
struct AssetLockBuiltOutPoint: Equatable, Sendable {
    let rawBytes: Data
    init?(rawBytes: Data) {
        guard rawBytes.count == 36 else { return nil }
        self.rawBytes = rawBytes
    }
    var outPointHex: String { rawBytes.base64EncodedString() }
}
enum PlatformPaymentDelivery: Equatable, Sendable {
    case notSent, maybeSent, lockHeld(AssetLockBuiltOutPoint)
}
struct PlatformPaymentClass: Equatable, Sendable {
    let delivery: PlatformPaymentDelivery
    let isRetryable: Bool
}
enum PlatformWalletError: Error {
    case walletOperation(String, payment: PlatformPaymentClass? = nil)
    case transactionBroadcastUnconfirmed(String, payment: PlatformPaymentClass? = nil)
    var payment: PlatformPaymentClass? {
        switch self {
        case .walletOperation(_, let payment), .transactionBroadcastUnconfirmed(_, let payment):
            return payment
        }
    }
}
struct ShieldedIdentityCreateUnconfirmedError: Error { let payment: PlatformPaymentClass? }
struct WalletDrainAttemptError: Error { let payment: PlatformPaymentClass? }
enum LifecycleState: String { case active, deleted, erasing, absent }
struct DocumentHistoryLifecycle {
    let state: LifecycleState
    let remainingRevisions: UInt64
    static func describeEraseProgress(before: Self?, after: Self) -> String {
        after.state == .absent ? "Erasure complete" : "Retained revisions remain"
    }
}
enum DocumentEraseNotSubmittedReason {
    case active, absent, preflightUnavailable, notNewestOwner(Data)
}
enum DocumentEraseOutcome {
    case notSubmitted(reason: DocumentEraseNotSubmittedReason, before: DocumentHistoryLifecycle?)
    case submitted(before: DocumentHistoryLifecycle?, after: DocumentHistoryLifecycle?)
    var before: DocumentHistoryLifecycle? {
        switch self { case .notSubmitted(_, let b), .submitted(let b, _): return b }
    }
    var after: DocumentHistoryLifecycle? {
        if case .submitted(_, let a) = self { return a }; return nil
    }
}
extension Data {
    // Distinct per input, so a swapped contract / document id shows up.
    static func identifier(fromBase58 text: String) -> Data? { Data(text.utf8) }
    func toBase58String() -> String { String(decoding: self, as: UTF8.self) }
}
enum Network: UInt32, Sendable { case mainnet = 0, testnet = 1 }
struct Identity {
    let identityIdBase58 = "signer"
    let identityId = Data(repeating: 1, count: 32)
    var networkRaw: UInt32 = 1
    var network: Network { Network(rawValue: networkRaw)! }
    var wallet: WalletLink? = WalletLink()
}
struct WalletLink { let walletId = Data() }
struct ModelContext { let container = 0 }
struct KeychainSigner {
    let network: Network
    init(modelContainer: Int, network: Network) { self.network = network }
}
struct SDK {}
@MainActor final class Wallet {
    let outcome: DocumentEraseOutcome
    let error: Error?
    let expectedNetwork: Network
    var calls = 0
    init(_ outcome: DocumentEraseOutcome, error: Error? = nil, network: Network) {
        self.outcome = outcome
        self.error = error
        self.expectedNetwork = network
    }
    func eraseDocumentAndObserve(submittingIdentityId: Data, contractId: Data,
        documentType: String, documentId: Data, signer: KeychainSigner) async throws -> DocumentEraseOutcome {
        precondition(signer.network == expectedNetwork, "signer must use the erasing identity's network")
        calls += 1
        if let error { throw error }
        return outcome
    }
}
@MainActor enum DocumentPersistence {
    static var removed: [String] = []
    static func removeErasedLocalCopy(networkRaw: UInt32, contractId: String,
        documentType: String, documentId: String, modelContext: ModelContext) -> String? {
        removed.append("\(networkRaw)/\(contractId)/\(documentType)/\(documentId)")
        return nil
    }
}
@MainActor struct WalletManager {
    let loaded: Wallet
    func wallet(for: Data) -> Wallet? { loaded }
}
''' + payment_failure + display[display_start:display_end] + r'''
@MainActor struct SettingsRoute {
    let selectedIdentityId = "signer"
    let identities: [Identity]
    let formInputs = ["contractId": "contract", "documentType": "note", "documentId": "doc"]
    let modelContext = ModelContext()
    let walletManager: WalletManager
    func run() async throws -> [String: Any] {
        try await executeDocumentErase(sdk: SDK()) as! [String: Any]
    }
''' + source[start:end] + r'''
}
@main struct Main {
    @MainActor static func exercise(network: Network) async throws {
        let erasing = DocumentHistoryLifecycle(state: .erasing, remainingRevisions: 50)
        let deleted = DocumentHistoryLifecycle(state: .deleted, remainingRevisions: 50)
        let absent = DocumentHistoryLifecycle(state: .absent, remainingRevisions: 0)
        let outcomes: [DocumentEraseOutcome] = [
            .notSubmitted(reason: .active, before: nil),
            .notSubmitted(reason: .absent, before: nil),
            .notSubmitted(reason: .preflightUnavailable, before: nil),
            .notSubmitted(reason: .notNewestOwner(Data()), before: erasing),
            .submitted(before: deleted, after: nil),
            .submitted(before: erasing, after: .init(state: .absent, remainingRevisions: 0)),
            .notSubmitted(reason: .absent, before: absent),
        ]
        for outcome in outcomes {
            DocumentPersistence.removed = []
            let wallet = Wallet(outcome, network: network)
            let route = SettingsRoute(identities: [Identity(networkRaw: network.rawValue)], walletManager: .init(loaded: wallet))
            let result = try await route.run()
            precondition(wallet.calls == 1, "host must call the single Rust operation")
            let message = result["message"] as! String
            // The local copy goes only once Rust's observation says ABSENT.
            let observed: DocumentHistoryLifecycle?
            switch outcome {
            case .notSubmitted(_, let before): observed = before
            case .submitted(_, let after): observed = after
            }
            var submitted = false
            if case .submitted = outcome { submitted = true }
            if submitted && observed?.state == .absent {
                precondition(DocumentPersistence.removed == ["\(network.rawValue)/contract/note/doc"],
                    "an ABSENT observation after a submission must drop the local copy on the erasing identity's network")
            } else {
                precondition(DocumentPersistence.removed.isEmpty,
                    "the local copy stays unless a submission ended with Rust observing the document ABSENT")
            }
            if !submitted && observed?.state == .absent {
                precondition(result["localCopy"] is String,
                    "a skipped erase that observes ABSENT points to the explicit local removal")
            }
            switch outcome {
            case .notSubmitted(let reason, let before):
                precondition(message.hasPrefix("Erase not submitted"))
                if case .absent = reason { precondition(!message.contains("Erasure complete")) }
                if let before {
                    precondition(result["lifecycle"] as? String == before.state.rawValue)
                    precondition(result["remainingRevisions"] as? UInt64 == before.remainingRevisions)
                } else {
                    precondition(result["lifecycle"] == nil && result["remainingRevisions"] == nil)
                }
            case .submitted(_, let after):
                precondition(message.hasPrefix("Erase submitted"))
                if let after {
                    precondition(result["lifecycle"] as? String == after.state.rawValue)
                    precondition(result["remainingRevisions"] as? UInt64 == after.remainingRevisions)
                } else {
                    precondition(message.contains("Lifecycle not read"))
                    precondition(result["lifecycle"] == nil && result["remainingRevisions"] == nil,
                        "a submitted erase must not display its stale preflight lifecycle")
                }
            }
        }
        // A failed call never removes a local copy or retries the operation.
        // Only NotSent passes through; held/unknown outcomes keep their exact
        // class (including nil) when the route wraps them as unconfirmed.
        let held = AssetLockBuiltOutPoint(rawBytes: Data(repeating: 1, count: 36))!
        let failures: [(PlatformPaymentClass?, Bool)] = [
            (nil, true),
            (.init(delivery: .notSent, isRetryable: true), false),
            (.init(delivery: .notSent, isRetryable: false), false),
            (.init(delivery: .maybeSent, isRetryable: false), true),
            (.init(delivery: .lockHeld(held), isRetryable: false), true),
        ]
        for (payment, holdsSubmission) in failures {
            DocumentPersistence.removed = []
            let wallet = Wallet(.submitted(before: erasing, after: absent),
                error: PlatformWalletError.walletOperation("original failure", payment: payment), network: network)
            let route = SettingsRoute(identities: [Identity(networkRaw: network.rawValue)], walletManager: .init(loaded: wallet))
            do {
                _ = try await route.run()
                fatalError("a failed erase must not report success")
            } catch PlatformWalletError.transactionBroadcastUnconfirmed(let message, let actual) {
                precondition(holdsSubmission)
                precondition(message.contains("do not resubmit automatically"))
                precondition(actual == payment, "the original payment class must survive the rethrow")
            } catch PlatformWalletError.walletOperation(let message, let actual) {
                precondition(!holdsSubmission)
                precondition(message == "original failure" && actual == payment)
            }
            precondition(wallet.calls == 1, "an unknown outcome must not trigger another submission")
            precondition(DocumentPersistence.removed.isEmpty, "a failed erase keeps its local copy")
        }
        let wallet = Wallet(outcomes[0], network: network)
        var unlinked = Identity(networkRaw: network.rawValue); unlinked.wallet = nil
        do {
            _ = try await SettingsRoute(identities: [unlinked], walletManager: .init(loaded: wallet)).run()
            fatalError("orphaned identity must not reach Rust")
        } catch SDKError.invalidParameter(let message) {
            precondition(message == "Identity has no wallet linkage; cannot erase document history")
        }
        precondition(wallet.calls == 0)
    }
    @MainActor static func main() async throws {
        for network in [Network.testnet, .mainnet] {
            try await exercise(network: network)
        }
        print("Seven typed outcomes, five payment failures, local-copy rules and wallet-linkage control passed on two networks")
    }
}
'''
        with tempfile.TemporaryDirectory() as directory:
            source_path = Path(directory) / "EraseRoute.swift"
            binary = Path(directory) / "erase-route"
            source_path.write_text(harness)
            compiled = subprocess.run(
                ["swiftc", "-parse-as-library", str(source_path), "-o", str(binary)],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(compiled.returncode, 0, compiled.stdout + compiled.stderr)
            result = subprocess.run([str(binary)], capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
