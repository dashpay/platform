import Foundation
import SwiftDashSDK

/// The last write one identity sent from the Write Evidence screen.
///
/// It is kept outside the screen, one for each identity, so that a write whose
/// outcome is unknown holds the next one even after the screen was left. It
/// lasts as long as the app's process.
@MainActor
final class WriteEvidenceModel: ObservableObject {
    struct Written {
        /// What the write's plain form returns, as text.
        let value: String
        let evidence: Result<WalletWriteEvidence, WalletWriteEvidenceError>
    }

    @Published private(set) var isSending = false
    @Published private(set) var written: Written?
    @Published private(set) var failure: PaymentFailure?

    private static var byIdentity: [Data: WriteEvidenceModel] = [:]

    static func of(_ identityId: Data) -> WriteEvidenceModel {
        if let model = byIdentity[identityId] { return model }
        let model = WriteEvidenceModel()
        byIdentity[identityId] = model
        return model
    }

    var canSend: Bool { !isSending && PaymentFailure.permitsFreshPayment(after: failure) }

    func send(_ perform: @escaping () async throws -> Written) async {
        guard canSend else { return }
        isSending = true
        written = nil
        failure = nil
        do { written = try await perform() } catch { failure = PaymentFailure(error) }
        isSending = false
    }

    func releaseHold() {
        guard !isSending else { return }
        failure = nil
    }
}
