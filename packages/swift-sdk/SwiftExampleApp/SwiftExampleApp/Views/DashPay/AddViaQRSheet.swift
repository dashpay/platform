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
    @State private var errorMessage: String?
    /// The code's owner while `errorMessage` is about an earlier request to them
    /// that may be on its way or paid for. Nothing is sent beside that.
    @State private var heldOwner: ContactRequestPair?
    /// How they were reached when that was said.
    @State private var heldRoute = ContactRequestRoute.keyExchange
    /// Whether it is a public one, which every DashPay sync checks by itself.
    @State private var isHeldForPublic = false
    /// A read of the private requests that this sheet started for `heldOwner` runs.
    @State private var isSyncing = false
    /// Why that read may have missed some.
    @State private var syncFailure: String?
    /// Said in place of `errorMessage` once that request arrived.
    @State private var arrivedMessage: String?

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
                if let errorMessage {
                    Text(errorMessage)
                        .font(.caption)
                        .foregroundColor((heldOwner == nil ? FailureMark.failed : .unsettled).tint)
                        .accessibilityIdentifier("dashpay.qr.error")
                }
                if heldOwner != nil, !isHeldForPublic {
                    // Under the text that asks for it
                    if let syncFailure {
                        Text(syncFailure)
                            .font(.caption)
                            .foregroundColor(FailureMark.failed.tint)
                            .accessibilityIdentifier("dashpay.qr.syncError")
                    }
                    Button(action: syncRequests) {
                        if isSyncing {
                            ProgressView()
                        } else {
                            Text("Sync private requests")
                        }
                    }
                    .font(.caption)
                    .disabled(isSyncing)
                    .accessibilityIdentifier("dashpay.qr.sync")
                }
                if let arrivedMessage {
                    Text(arrivedMessage)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .accessibilityIdentifier("dashpay.qr.arrived")
                }
            }
            .navigationTitle("Add via QR")
            .navigationBarTitleDisplayMode(.inline)
            .onChange(of: uri) { _, _ in forgetAnswer() }
            .onChange(of: noShieldedAddress) { _, _ in
                if errorMessage == ContactRequestRoute.alwaysGivesShieldedAddressMessage { forgetAnswer() }
            }
            // A DashPay sync ends every few seconds: a hold ends without a tap
            .onChange(of: walletManager.dashPaySyncIsSyncing) { _, syncing in
                if !syncing { Task { await reloadHeldOwner() } }
            }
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
                            .disabled(trimmedURI.isEmpty || heldOwner != nil)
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

    private func forgetAnswer() {
        errorMessage = nil
        heldOwner = nil
        syncFailure = nil
        arrivedMessage = nil
    }

    /// Read the private stores, which ends the hold of a request that landed.
    private func syncRequests() {
        guard let owner = heldOwner,
              let wallet = identity.wallet.flatMap({ walletManager.wallet(for: $0.walletId) }) else { return }
        isSyncing = true
        Task { @MainActor in
            defer { isSyncing = false }
            let activity = ContactRequestActivity.shared
            let start = activity.moment
            let failure = await syncAllPrivateContactRequests(wallet)
            if failure == nil { activity.endRefusals(of: owner.identityId, readAt: start) }
            activity.noteCheck(of: owner, readAt: start)
            guard heldOwner == owner else { return }
            syncFailure = failure
            await reloadHeldOwner()
        }
    }

    /// Read again whether an earlier request to the code's owner is in the way.
    /// Once it is not, the text about it goes and **Send** is on again.
    private func reloadHeldOwner() async {
        guard !isSending, let owner = heldOwner,
              let wallet = identity.wallet.flatMap({ walletManager.wallet(for: $0.walletId) }) else { return }
        let activity = ContactRequestActivity.shared
        let moment = activity.moment
        let answer = await latestContactRequests(walletManager, walletId: wallet.walletId, of: owner)
        guard !isSending, heldOwner == owner else { return }
        if let answer { activity.acceptAnswer(answer, of: owner, askedAt: moment) }
        let sent = answer?.isSentThroughKeyExchange
        let holds = contactHoldsNow(wallet: wallet, identityId: owner.identityId, contactId: owner.contactId)
        guard activity.refusalOfFirstRequest(
            to: owner, on: heldRoute, holds: holds, sentThroughKeyExchange: sent) == nil
        else { return }
        forgetAnswer()
        if case .arrived(let text)? = activity.notice(of: owner, holds: holds, sentThroughKeyExchange: sent) {
            arrivedMessage = text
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
            errorMessage = error.localizedDescription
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
                var foundId = agreed?.identityId
                if foundId == nil { foundId = try await contactIdentity(wallet: wallet, username: username) }
                guard let ownerId = foundId else {
                    errorMessage = "\(username) couldn't be found. Nothing was sent."
                    return
                }
                let owner = ContactRequestPair(identityId: identity.identityId, contactId: ownerId)
                let submission = ContactRequestActivity.Submission(
                    kind: .request, way: .privately, contactName: username, contactCode: code)
                let run: ContactRequestActivity.Run = confirmedKeyExchange ? .sending(submission) : .preparing
                guard ContactRequestActivity.shared.begin(owner, run) else {
                    errorMessage = ContactRequestActivity.shared.refusedMessage(of: owner)
                    return
                }
                pair = owner
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: ownerId)
                let askedAt = ContactRequestActivity.shared.moment
                let latest = await latestContactRequests(walletManager, walletId: walletId, of: owner)
                // A rotation that is settled by now does not stop this one
                if let latest { ContactRequestActivity.shared.acceptAnswer(latest, of: owner, askedAt: askedAt) }
                let sentBefore = latest?.isSentThroughKeyExchange
                let holds = contactHoldsNow(
                    wallet: wallet, identityId: identity.identityId, contactId: ownerId)
                if let refusal = ContactRequestActivity.shared.refusalOfFirstRequest(
                    to: owner,
                    on: route,
                    holds: holds,
                    sentThroughKeyExchange: sentBefore
                ) {
                    errorMessage = refusal
                    // Holds that could not be read name no request: another tap
                    // reads them again
                    heldOwner = holds.isUnavailable ? nil : owner
                    heldRoute = route
                    isHeldForPublic = holds.isAwaitingOutcome(ownerId)
                    return
                }
                let request: ContactRequest
                var missing: MissingShieldedAddress?
                switch route {
                case .keyExchangeKeysMissing, .classicalKeysMissing:
                    errorMessage = route.note
                    return
                case .keyExchange where !confirmedKeyExchange && noShieldedAddress:
                    errorMessage = ContactRequestRoute.alwaysGivesShieldedAddressMessage
                    return
                case .keyExchange where !confirmedKeyExchange:
                    keyExchangeOwner = ScannedCodeOwner(username: username, identityId: ownerId)
                    return
                case .classical where confirmedKeyExchange:
                    errorMessage = ContactRequestRoute.changedMessage
                    return
                case .classical:
                    sendingOn = route
                    ContactRequestActivity.shared.send(
                        .init(kind: .request, way: .publicly, contactName: username), to: owner)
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
                guard let pair else {
                    // Before it was known whose code it is
                    errorMessage = outcome.text(for: error)
                    return
                }
                let activity = ContactRequestActivity.shared
                let wallet = identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
                let askedAt = activity.moment
                let latest = await latestContactRequests(walletManager, walletId: wallet?.walletId, of: pair)
                if let latest { activity.acceptAnswer(latest, of: pair, askedAt: askedAt) }
                let sent = latest?.isSentThroughKeyExchange
                let holds = contactHoldsNow(
                    wallet: wallet, identityId: pair.identityId, contactId: pair.contactId)
                activity.keepRefusal(outcome, error: error, of: pair, holds: holds)
                if closingNotice == nil {
                    let hasEarlierRequest = activity.earlierRequest(
                        to: pair, holds: holds, sentThroughKeyExchange: sent) != nil
                    heldOwner = hasEarlierRequest || outcome.mark == .unsettled ? pair : nil
                    isHeldForPublic = holds.isAwaitingOutcome(pair.contactId)
                    errorMessage = activity.text(
                        of: outcome, error: error, for: pair, holds: holds, sentThroughKeyExchange: sent)
                } else {
                    kickDashPaySync(walletManager)
                }
            }
        }
    }
}
