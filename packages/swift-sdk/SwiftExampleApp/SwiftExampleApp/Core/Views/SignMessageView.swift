import SwiftDashSDK
import SwiftUI
import UIKit

/// Signs a text with the key of one of the wallet's Core addresses: a classic
/// Dash signed message, which `dash-cli verifymessage` checks (CORE-29).
///
/// The address starts as the one the screen was opened from and can be
/// changed: whether the wallet can sign for it is Rust's answer. The text is
/// signed exactly as typed, trailing spaces and line breaks included.
struct SignMessageView: View {
    let walletId: Data

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss

    @State private var address: String
    @State private var message = ""
    @State private var signature: String?
    @State private var errorText: String?
    @State private var isSigning = false
    @State private var copied = false
    @State private var submissions = InputBoundSubmissions()

    init(walletId: Data, address: String) {
        self.walletId = walletId
        _address = State(initialValue: address)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Dash address", text: $address, axis: .vertical)
                        .machineTextEntry()
                        .font(.system(.footnote, design: .monospaced))
                        .accessibilityIdentifier("signMessage.address")
                } header: {
                    Text("Address")
                }
                Section {
                    PlainTextEditor(
                        text: $message,
                        monospaced: false,
                        accessibilityIdentifier: "signMessage.message"
                    )
                    .frame(minHeight: 100)
                } header: {
                    Text("Message")
                } footer: {
                    Text("Signed exactly as typed. A space or a line break at the end changes the signature.")
                }
                Section {
                    Button(action: sign) {
                        HStack {
                            Text("Sign Message")
                            Spacer()
                            if isSigning { ProgressView() }
                        }
                    }
                    .disabled(isSigning || address.isEmpty)
                    .accessibilityIdentifier("signMessage.submit")
                    if let errorText {
                        Text(errorText)
                            .font(.caption)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("signMessage.error")
                    }
                }
                if let signature { signatureSection(signature) }
            }
            .navigationTitle("Sign Message")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .onChange(of: address) { _, _ in clearResult() }
            .onChange(of: message) { _, _ in clearResult() }
        }
    }

    private func signatureSection(_ signature: String) -> some View {
        Section("Signature") {
            Text(signature)
                .font(.system(.footnote, design: .monospaced))
                .textSelection(.enabled)
                .accessibilityIdentifier("signMessage.signature")
            Button {
                UIPasteboard.general.string = signature
                copied = true
            } label: {
                Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc")
            }
            .accessibilityIdentifier("signMessage.copy")
        }
    }

    /// A signature belongs to the inputs it was made for.
    private func clearResult() {
        submissions.invalidate()
        isSigning = false
        signature = nil
        errorText = nil
        copied = false
    }

    private func sign() {
        Keyboard.close()
        clearResult()
        guard let wallet = walletManager.wallet(for: walletId) else {
            errorText = "The owning wallet is not loaded."
            return
        }
        let submission = submissions.submit()
        let signer = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let text = message
        isSigning = true
        Task {
            // The call reads the Keychain, so it runs off the main thread.
            let result = await Task.detached(priority: .userInitiated) {
                Result { try wallet.coreWallet().signMessage(address: signer, message: text) }
            }.value
            guard submissions.isCurrent(submission) else { return }
            isSigning = false
            switch result {
            case .success(let signed): signature = signed
            case .failure(let error): errorText = error.localizedDescription
            }
        }
    }
}
