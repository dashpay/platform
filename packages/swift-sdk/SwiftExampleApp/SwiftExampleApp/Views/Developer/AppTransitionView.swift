import SwiftData
import SwiftDashSDK
import SwiftUI
import UIKit

/// Developer screen: review, sign and submit a transition another app built,
/// as App Connect does (ID-44).
struct AppTransitionView: View {
    @EnvironmentObject private var appState: AppState
    @Query(sort: \PersistentWallet.createdAt) private var wallets: [PersistentWallet]
    @State private var selectedWalletId: Data?

    private var visibleWallets: [PersistentWallet] {
        wallets.filter { $0.networkRaw == appState.currentNetwork.rawValue }
    }

    private var walletId: Data? {
        visibleWallets.first { $0.walletId == selectedWalletId }?.walletId ?? visibleWallets.first?.walletId
    }

    var body: some View {
        Form {
            if let walletId {
                Section("Wallet") {
                    Picker("Wallet", selection: Binding(get: { walletId }, set: { selectedWalletId = $0 })) {
                        ForEach(visibleWallets) { Text($0.label).tag($0.walletId) }
                    }
                    .accessibilityIdentifier("appTransition.wallet")
                }
                AppTransitionForm(
                    walletId: walletId, network: appState.currentNetwork, model: .of(walletId))
                    .id(walletId)
            } else {
                Text("There is no wallet on \(appState.currentNetwork.displayName).")
                    .foregroundColor(.secondary)
            }
        }
        .navigationTitle("App Transition")
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct AppTransitionForm: View {
    let walletId: Data
    let network: Network
    @ObservedObject var model: AppTransitionModel

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @State private var text = ""
    @State private var confirmingDiscard = false
    @State private var confirmingExport = false

    private var bytes: Data? { AppTransitionInput.bytes(text) }
    private var wallet: ManagedPlatformWallet? { walletManager.wallet(for: walletId) }

    var body: some View {
        inputSection
        if let review = model.review { reviewSection(review) }
        if let kept = model.kept { signedSection(kept) }
        if model.outcome != nil || model.errorText != nil {
            Section("Result") {
                if let outcome = model.outcome {
                    Text(AppTransitionModel.text(outcome))
                        .accessibilityIdentifier("appTransition.result")
                }
                if let errorText = model.errorText {
                    Text(errorText)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("appTransition.error")
                }
            }
        }
    }

    private var inputSection: some View {
        Section {
            PlainTextEditor(
                text: $text, textStyle: .footnote, placeholder: "Hex or base64",
                accessibilityIdentifier: "appTransition.bytes")
                .frame(minHeight: 100)
                .disabled(model.work != nil)
            Button("Review") {
                Keyboard.close()
                guard let bytes, let wallet else { return }
                let signer = signer()
                Task { await model.review(bytes) { try await wallet.reviewAppTransition($0, signer: signer) } }
            }
            .disabled(!model.canReview || bytes == nil || wallet == nil)
            .accessibilityIdentifier("appTransition.review")
            if model.work != nil { ProgressView() }
        } header: {
            Text("Unsigned Transition")
        } footer: {
            Text("The bytes the other app built. Reviewing them signs and sends nothing.")
        }
        .onChange(of: text) { _, _ in model.inputChanged() }
    }

    private func reviewSection(_ review: AppTransitionReview) -> some View {
        Section("What It Does") {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(AppTransitionSummary.lines(review.summary).enumerated()), id: \.offset) { _, line in
                    Text(line).font(.footnote).textSelection(.enabled)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("appTransition.summary")
            MasternodeCopyRow(label: "Signed by identity", value: review.ownerId.toBase58String())
            LabeledContent(
                "Key",
                value: "#\(review.signingKey.id), \(review.signingKey.purpose.name), \(review.signingKey.securityLevel.name)")
                .accessibilityIdentifier("appTransition.key")
            MasternodeCopyRow(label: "Hash", value: review.transitionHash.toHexString())
                .accessibilityIdentifier("appTransition.hash")
            if review.signingKey.securityLevel == .master {
                Label("This is signed with the identity's master key.", systemImage: "exclamationmark.triangle.fill")
                    .font(.footnote)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("appTransition.masterKeyWarning")
            }
            Button("Sign") {
                guard let wallet else { return }
                let signer = signer()
                Task {
                    await model.sign { bytes, review in
                        try await wallet.signAppTransition(
                            bytes, expectedKeyId: review.signingKey.id,
                            expectedHash: review.transitionHash, signer: signer)
                    }
                }
            }
            .disabled(!model.canSign || wallet == nil)
            .accessibilityIdentifier("appTransition.sign")
        }
    }

    private func signedSection(_ kept: KeptAppTransition) -> some View {
        Section {
            MasternodeCopyRow(label: "Transaction id", value: kept.transactionId.toHexString())
                .accessibilityIdentifier("appTransition.transactionId")
            Button("Copy Signed Bytes") { confirmingExport = true }
                .disabled(model.work != nil)
                .accessibilityIdentifier("appTransition.copySignedBytes")
                .confirmationDialog(
                    "Copy the signed bytes?", isPresented: $confirmingExport, titleVisibility: .visible
                ) {
                    Button("Copy") {
                        if let bytes = model.export() { UIPasteboard.general.string = bytes.toHexString() }
                    }
                    .accessibilityIdentifier("appTransition.copySignedBytes.confirm")
                    Button("Cancel", role: .cancel) {}
                } message: {
                    Text("Anyone who has them can submit this transition. From then on it counts as possibly sent here.")
                }
            Button(kept.mayHaveBeenSent ? "Submit the Same Bytes Again" : "Submit") {
                guard let wallet else { return }
                Task {
                    await model.submit(
                        perform: { try await wallet.submitAppTransition($0, mayHaveBeenSent: $1) },
                        refreshIdentity: { try? await wallet.refreshIdentity(identityId: $0) })
                }
            }
            .disabled(!model.canSubmit || wallet == nil)
            .accessibilityIdentifier("appTransition.submit")
            Button("Discard", role: .destructive) {
                if model.discardNeedsWarning { confirmingDiscard = true } else { model.discard() }
            }
            .disabled(model.work != nil)
            .accessibilityIdentifier("appTransition.discard")
            .confirmationDialog(
                "Discard a transition that may have been sent?", isPresented: $confirmingDiscard,
                titleVisibility: .visible
            ) {
                Button("Discard", role: .destructive) { model.discard() }
                Button("Keep", role: .cancel) {}
            } message: {
                Text("Its result is not known. If you sign a new transition for the same change, the change may be made twice.")
            }
        } header: {
            Text("Signed Transition")
        } footer: {
            Text("Kept on this device until you discard it. Submitting the same bytes again cannot make the change twice.")
        }
    }

    private func signer() -> KeychainSigner {
        KeychainSigner(modelContainer: modelContext.container, network: network)
    }
}
