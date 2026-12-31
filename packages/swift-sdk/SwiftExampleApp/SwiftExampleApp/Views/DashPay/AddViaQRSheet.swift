import SwiftUI
import SwiftData
import SwiftDashSDK

/// Send a contact request to the owner of a contact code (the DIP-15 QR). The user
/// pastes the `dash:?du=…&dapk=…` text (from another user's "Add me" QR; a camera
/// scan would produce the same string). Rust says how the owner is reached: with
/// an older request, or through a key exchange, which is paid for. Either way the
/// request is sent from the code, and the wallet says whether it carries the proof
/// that it came from it.
struct AddViaQRSheet: View {
    let identity: PersistentIdentity

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var uri = ""
    /// The request is to give the code's owner no shielded address.
    @State private var noShieldedAddress = false
    @State private var isSending = false
    /// Why nothing was sent, where no attempt to the code's owner was made.
    @State private var failure: AddContactError?
    /// The code's owner, once a tap found them. What the wallet says of earlier requests to
    /// them is shown from then on, and nothing is sent beside one that may be on its way.
    @State private var owner: ContactRequestPair?
    /// How the wallet says that the requests to them stand.
    @StateObject private var answers = ContactRequestAnswers()
    /// What is being sent now, by this sheet or by another screen.
    @ObservedObject private var activity = ContactRequestActivity.shared
    /// A sync that the text above asked for is running.
    @State private var isSyncing = false

    /// The code's owner while the user is asked whether to send, and pay for, a
    /// request through a key exchange.
    @State private var keyExchangeOwner: ScannedCodeOwner?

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
                    Text("Paste a contact code")
                } footer: {
                    Text(
                        "From another user's “Add me (DIP-15 QR)”. If your request has to be a "
                            + "private one, which is paid for, you are asked before it is sent."
                    )
                }
                Section {
                    Toggle("Don't allow shielded payments", isOn: $noShieldedAddress)
                        .disabled(isSending)
                        .accessibilityIdentifier("dashpay.qr.noShieldedAddress")
                } footer: {
                    Text(AddContactNotes.ofSwitch(noShieldedAddress: noShieldedAddress))
                }
                AddContactNoteSections(
                    notes: notes, identifierPrefix: "dashpay.qr", isSyncing: isSyncing, onSync: syncRequests)
            }
            .navigationTitle("Add via QR")
            .navigationBarTitleDisplayMode(.inline)
            .onChange(of: uri) { _, _ in forgetAnswer() }
            .onChange(of: noShieldedAddress) { _, _ in
                if failure?.text == ContactRequestRoute.alwaysGivesShieldedAddressMessage { forgetAnswer() }
            }
            .onDisappear(perform: forgetAnswer)
            .asksWallet(about: owner.map { [$0] } ?? [], walletId: identity.wallet?.walletId, into: answers)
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
                            .disabled(trimmedURI.isEmpty || isHeld)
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
            ) { owner in
                Button("Send") { send(toAgreed: owner) }
                    .accessibilityIdentifier("dashpay.qr.keyExchange.send")
                Button("Cancel", role: .cancel) {}
                    .accessibilityIdentifier("dashpay.qr.keyExchange.cancel")
            } message: { owner in
                Text(ContactCodeTexts.question(about: owner))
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

    private var standing: ContactStanding { owner.map { answers.standing(of: $0, activity) } ?? .notAsked }

    private var isRunning: Bool { isSending || owner.map(activity.isRunning) == true }

    /// Whether nothing may be sent to the owner now, by the wallet's answer or as a request to
    /// them runs. Before a tap found them there is no answer, and the tap asks before it sends.
    private var isHeld: Bool { owner != nil && (isRunning || !standing.offersSubmission) }

    private var notes: AddContactNotes {
        AddContactNotes(
            standing: standing, isRunning: isRunning,
            ending: owner.flatMap { activity.ending(of: $0, at: .contactCode) }, error: failure)
    }

    private func forgetAnswer() {
        failure = nil
        owner = nil
        activity.forgetEndings(of: identity.identityId, at: .contactCode)
    }

    /// Runs every sync that can settle what the code's owner waits for.
    private func syncRequests() {
        guard let owner else { return }
        isSyncing = true
        Task { @MainActor in
            defer { isSyncing = false }
            await settleContactRequests(
                of: identity, with: owner, at: .contactCode, walletManager: walletManager)
        }
    }

    private var trimmedURI: String {
        uri.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Sends the way Rust says the owner is reached. A request through a key
    /// exchange is paid for, so the user is asked first, and this runs again
    /// once they agreed, with the route read again. It goes to the owner they
    /// `agreed` to and to nobody else: the wallet looks the name up once more, and
    /// refuses where it belongs to another identity by now.
    private func send(toAgreed agreed: ScannedCodeOwner? = nil) {
        let confirmedKeyExchange = agreed != nil
        // It would cover a long answer
        Keyboard.close()
        let code = trimmedURI
        forgetAnswer()
        let username: String
        do {
            username = try contactCodeUsername(code)
        } catch {
            failure = .init(text: error.localizedDescription)
            return
        }
        isSending = true
        Task { @MainActor in
            // Known once the name is resolved
            var pair: ContactRequestPair?
            // What went out, or was to
            var sending: ContactRequestActivity.Submission?
            defer {
                isSending = false
                if let pair { activity.end(pair) }
            }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                guard let walletId = identity.wallet?.walletId,
                      let wallet = walletManager.wallet(for: walletId) else {
                    failure = .init(text: "No wallet loaded for this identity.")
                    return
                }
                var foundId = agreed?.identityId
                if foundId == nil { foundId = try await contactIdentity(wallet: wallet, username: username) }
                guard let ownerId = foundId else {
                    failure = .init(text: "\(username) couldn't be found. Nothing was sent.")
                    return
                }
                let owner = ContactRequestPair(identityId: identity.identityId, contactId: ownerId)
                self.owner = owner
                let submission = ContactRequestActivity.Submission(
                    kind: .request, way: .privately, contactName: username, contactCode: code)
                let run: ContactRequestActivity.Run = confirmedKeyExchange ? .sending(submission) : .preparing
                guard activity.begin(owner, run) else {
                    failure = .init(text: activity.refusedMessage(of: owner))
                    return
                }
                pair = owner
                sending = submission
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: ownerId)
                if route.missingKeys == nil {
                    let standing = await contactStandingNow(of: owner, wallet: wallet, walletManager)
                    guard standing.offersSubmission else {
                        // The sheet says beside this what stands in the way
                        if standing.isUnsettled {
                            activity.keep(
                                .init(
                                    text: ContactRequestSubmissionOutcome.earlierRequestSettlingMessage,
                                    unsettled: .init(submission: submission, route: route, mayHaveBeenSent: false)),
                                of: owner, at: .contactCode)
                        } else {
                            failure = .init(text: "Nothing was sent.")
                        }
                        return
                    }
                }
                let request: ContactRequest
                var missing: MissingShieldedAddress?
                switch route {
                case .keyExchangeKeysMissing, .classicalKeysMissing:
                    failure = route.note.map { .init(text: $0) }
                    return
                case .keyExchange where !confirmedKeyExchange && noShieldedAddress:
                    failure = .init(text: ContactRequestRoute.alwaysGivesShieldedAddressMessage)
                    return
                case .keyExchange where !confirmedKeyExchange:
                    keyExchangeOwner = ScannedCodeOwner(username: username, identityId: ownerId)
                    return
                case .classical where confirmedKeyExchange:
                    failure = .init(text: ContactRequestRoute.changedMessage)
                    return
                case .classical:
                    sendingOn = route
                    let older = ContactRequestActivity.Submission(
                        kind: .request, way: .publicly, contactName: username)
                    sending = older
                    activity.send(older, to: owner)
                    let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
                    let sent = try await wallet.sendContactRequestFromQR(
                        senderIdentityId: identity.identityId,
                        uri: code,
                        intent: .first,
                        shieldedAddress: noShieldedAddress ? .leaveOut : .give,
                        signer: signer
                    )
                    if case .alreadySent = sent {
                        closingNotice = .alreadySent
                        return
                    }
                    request = sent.request
                    missing = sent.missingShieldedAddress
                case .keyExchange:
                    sendingOn = route
                    let sent = try await walletManager.sendThroughKeyExchange(submission, wallet: wallet, of: owner)
                    if case .alreadySent = sent {
                        closingNotice = .alreadySent
                        return
                    }
                    request = sent.request
                }
                kickDashPaySync(walletManager)
                closingNotice = ContactCodeTexts.closingNotice(
                    after: submission, on: route, hasProof: try? request.hasContactCodeProof(),
                    without: missing)
                if closingNotice == nil { dismiss() }
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                closingNotice = .after(outcome, error: error)
                guard let pair, let sending else {
                    // Before it was known whose code it is
                    failure = .init(text: outcome.text(for: error), isOfRead: outcome.isFailedRead(error))
                    return
                }
                if closingNotice == nil {
                    activity.keep(.of(outcome, error: error, sending, on: sendingOn), of: pair, at: .contactCode)
                }
                if outcome.mark == .unsettled { kickDashPaySync(walletManager) }
            }
        }
    }
}
