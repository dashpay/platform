import SwiftUI
import SwiftData
import SwiftDashSDK

/// Send a contact request to the owner of a DIP-15 auto-accept QR. The user
/// pastes the `dash:?du=…&dapk=…` URI (from another user's "Add me" QR; a camera
/// scan would produce the same string). Rust says how the owner is reached: with
/// an older request, which it signs the code's proof for, so the owner
/// auto-accepts, or through a key exchange. That one is an ordinary first
/// request, with no proof, which the owner accepts by hand.
struct AddViaQRSheet: View {
    let identity: PersistentIdentity

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var uri = ""
    @State private var isSending = false
    @State private var errorMessage: String?
    /// How `errorMessage` is marked.
    @State private var errorMark = FailureMark.failed

    /// The username of the code's owner while the user is asked whether to
    /// send, and pay for, a request through a key exchange.
    @State private var keyExchangeOwner: String?

    /// Set when nothing is left to submit; the sheet then only closes.
    @State private var closingNotice: ContactRequestClosingNotice?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("dash:?du=…&dapk=…", text: $uri, axis: .vertical)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .lineLimit(2...4)
                        .disabled(isSending)
                        .accessibilityIdentifier("dashpay.qr.uriField")
                } header: {
                    Text("Paste an auto-accept QR URI")
                } footer: {
                    Text(
                        "From another user's “Add me (DIP-15 QR)”. They auto-accept "
                            + "your request for as long as their QR is valid, unless it has to be a "
                            + "private one: you are asked before one is sent."
                    )
                }
                if let errorMessage {
                    Text(errorMessage)
                        .font(.caption)
                        .foregroundColor(errorMark.tint)
                        .accessibilityIdentifier("dashpay.qr.error")
                }
            }
            .navigationTitle("Add via QR")
            .navigationBarTitleDisplayMode(.inline)
            // A request that is being paid for must not lose its outcome.
            .interactiveDismissDisabled(isSending)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSending)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if isSending {
                        ProgressView()
                    } else {
                        Button("Send") { send() }
                            .disabled(trimmedURI.isEmpty)
                            .accessibilityIdentifier("dashpay.qr.send")
                    }
                }
            }
            .alert(
                "Send a private request?",
                isPresented: Binding(
                    get: { keyExchangeOwner != nil },
                    set: { if !$0 { keyExchangeOwner = nil } }
                ),
                presenting: keyExchangeOwner
            ) { _ in
                Button("Send") { send(confirmedKeyExchange: true) }
                    .accessibilityIdentifier("dashpay.qr.keyExchange.send")
                Button("Cancel", role: .cancel) {}
                    .accessibilityIdentifier("dashpay.qr.keyExchange.cancel")
            } message: { owner in
                Text("\(ContactRequestRoute.privateAndPaidNote) \(owner) has to accept it by hand: "
                    + "this code does not accept a private request.")
            }
            .alert(
                closingNotice?.title ?? "",
                isPresented: .constant(closingNotice != nil)
            ) {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("dashpay.qr.notice.done")
            } message: {
                if let closingNotice {
                    Text(closingNotice.message)
                }
            }
        }
    }

    private var trimmedURI: String {
        uri.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Sends the way Rust says the owner is reached. A request through a key
    /// exchange is paid for, so the user is asked first, and this runs again
    /// once they agreed (`confirmedKeyExchange`), with the route read again.
    private func send(confirmedKeyExchange: Bool = false) {
        // It would cover a long answer
        Keyboard.close()
        let code = trimmedURI
        errorMessage = nil
        errorMark = .failed
        guard let username = ContactQRCode.username(in: code) else {
            errorMessage = ContactQRCode.unreadableMessage
            return
        }
        isSending = true
        Task { @MainActor in
            // Known once the name is resolved
            var pair: ContactRequestPair?
            defer {
                isSending = false
                if let pair { ContactRequestActivity.shared.end(pair) }
            }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                guard let walletId = identity.wallet?.walletId,
                      let wallet = walletManager.wallet(for: walletId) else {
                    errorMessage = "No wallet loaded for this identity."
                    return
                }
                guard let ownerId = try await contactIdentity(wallet: wallet, username: username) else {
                    errorMessage = "\(username) couldn't be found. Nothing was sent."
                    return
                }
                let owner = ContactRequestPair(identityId: identity.identityId, contactId: ownerId)
                let run: ContactRequestActivity.Run = confirmedKeyExchange
                    ? .sending(.init(kind: .request, way: .privately, contactName: username)) : .preparing
                guard ContactRequestActivity.shared.begin(owner, run) else {
                    errorMessage = ContactRequestActivity.shared.refusedMessage(of: owner)
                    return
                }
                pair = owner
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: ownerId)
                if route == .keyExchange, let refusal = ContactRequestActivity.shared.refusalOfFirstRequest(
                    to: owner,
                    holds: contactHoldsNow(
                        wallet: wallet, identityId: identity.identityId, contactId: ownerId),
                    sentThroughKeyExchange: sentThroughKeyExchange(
                        wallet: wallet, identityId: identity.identityId, contactId: ownerId)
                ) {
                    errorMessage = refusal
                    errorMark = .unsettled
                    return
                }
                switch route {
                case .keyExchangeKeysMissing, .classicalKeysMissing:
                    errorMessage = route.note
                    return
                case .keyExchange where !confirmedKeyExchange:
                    keyExchangeOwner = username
                    return
                case .classical where confirmedKeyExchange:
                    errorMessage = ContactRequestRoute.changedMessage
                    return
                case .classical:
                    sendingOn = route
                    ContactRequestActivity.shared.send(
                        .init(kind: .request, way: .publicly, contactName: username), to: owner)
                    let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
                    _ = try await wallet.sendContactRequestFromQR(
                        senderIdentityId: identity.identityId,
                        uri: code,
                        signer: signer
                    )
                case .keyExchange:
                    sendingOn = route
                    let sent = try await walletManager.sendContactRequestThroughKeyExchange(
                        wallet: wallet, from: identity.identityId, to: ownerId, intent: .first)
                    if case .alreadySent = sent {
                        closingNotice = .alreadySent
                        return
                    }
                }
                kickDashPaySync(walletManager)
                dismiss()
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                closingNotice = .after(outcome, error: error)
                if closingNotice == nil {
                    errorMark = outcome.mark
                    errorMessage = pair.map {
                        ContactRequestActivity.shared.text(of: outcome, error: error, for: $0)
                    } ?? outcome.text(for: error)
                } else {
                    kickDashPaySync(walletManager)
                }
            }
        }
    }
}
