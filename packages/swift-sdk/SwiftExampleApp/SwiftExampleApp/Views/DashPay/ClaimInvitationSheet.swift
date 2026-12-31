import SwiftDashSDK
import SwiftData
import SwiftUI

/// What the network said about the pasted invitation's amount. Shown only: no
/// answer here ever stops a claim.
enum InvitationAmount: Equatable {
    /// Not asked, or not answered yet.
    case loading
    /// The voucher's amount, and Rust's check of it (`nil` when the check
    /// could not be made).
    case loaded(duffs: UInt64, check: ManagedPlatformWallet.InvitationAmountCheck?)
    /// The amount could not be read.
    case unavailable

    /// The amount row's value.
    var text: String {
        switch self {
        case .loading: return "Asking the network…"
        case .loaded(let duffs, _): return "\(IdentityRegistrationFunding.dashText(duffs: duffs)) DASH"
        case .unavailable: return "Could not be read"
        }
    }

    /// The warning for a voucher Rust says may be too small, else `nil`.
    var warning: String? {
        guard case .loaded(_, let check?) = self, check.mayBeTooSmall else { return nil }
        let estimate = IdentityRegistrationFunding.dashText(duffs: check.estimatedDuffs)
        return "This invitation may be too small: creating an identity can take up to "
            + "\(estimate) DASH. You can still try to claim it. If Platform refuses "
            + "because the amount is too small, this attempt will not consume the invitation."
    }

    /// What to show when Platform refused the claim of a voucher holding
    /// `amountDuffs` because the identity needs `requiredDuffs`.
    static func refusal(amountDuffs: UInt64, requiredDuffs: UInt64) -> String {
        "This invitation holds \(IdentityRegistrationFunding.dashText(duffs: amountDuffs)) DASH, "
            + "but a new identity needs \(IdentityRegistrationFunding.dashText(duffs: requiredDuffs)) "
            + "DASH. This attempt did not consume the invitation. Ask the sender for a larger invitation."
    }
}

/// Claim a DashPay invitation (DIP-13): register a NEW identity for the invitee,
/// funded by the imported voucher, then optionally send a contact request back
/// to the inviter.
///
/// The invitee pastes an invitation link; a read-only preview (sender, if the
/// link carries one) is shown before they commit. The amount isn't in the link:
/// the sheet asks the network for it and warns, without blocking the claim, when
/// Rust says the voucher may be too small. Claiming
/// provisions the invitee's new identity exactly like a normal registration:
/// the wallet picks its slot and decides its keys, with the classical DashPay
/// Encryption/Decryption pair after them where the network takes it (before
/// protocol version 16; from there the keys Rust gives already include the
/// two for key exchanges), so the new identity can send the contact request
/// back. It funds the identity from the voucher instead of a wallet UTXO.
/// Mirrors `AddViaQRSheet`'s paste + async + `KeychainSigner` idiom.
struct ClaimInvitationSheet: View {
    /// The wallet the new identity is registered under (must be loaded).
    let walletId: Data
    /// Network the identity is registered on.
    let network: Network

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var appUIState: AppUIState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    /// Existing identities on this network, used to find the identity an
    /// invitation already created in this wallet.
    @Query private var identities: [PersistentIdentity]

    @State private var uri: String
    @State private var preview: ManagedPlatformWallet.InvitationPreview?
    /// What the network said about the previewed link's amount.
    @State private var amount: InvitationAmount = .loading
    @State private var isClaiming = false
    /// The contact request to the inviter is being sent.
    @State private var isSendingContact = false
    /// The sender's request may be on its way or paid for: the sheet only
    /// offers to close.
    @State private var closingNotice: ContactRequestClosingNotice?
    @State private var errorMessage: String?
    @State private var contactPrompt: ContactPrompt?
    @FocusState private var linkFieldFocused: Bool

    /// Post-claim "establish contact with <sender>?" prompt payload. Carries the
    /// inviter's DPNS username (`du`) rather than an identity id — the legacy link
    /// has no id, so it is resolved via DPNS after the claim, with how that
    /// identity is reached: the prompt says when the request is paid for.
    private struct ContactPrompt: Identifiable {
        let id = UUID()
        let newIdentityId: Identifier
        let username: String
        let inviterId: Identifier
        let route: ContactRequestRoute
    }

    /// Whether the sheet has to stay: a claim or a send is running.
    private var isBusy: Bool { isClaiming || isSendingContact }

    init(walletId: Data, network: Network, initialURI: String = "") {
        self.walletId = walletId
        self.network = network
        _uri = State(initialValue: initialURI)
        let raw = network.rawValue
        _identities = Query(
            filter: #Predicate<PersistentIdentity> { $0.networkRaw == raw }
        )
    }

    var body: some View {
        NavigationStack {
            Form {
                inputSection
                if let preview {
                    previewSection(preview)
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage).font(.caption).foregroundColor(.red)
                    }
                }
            }
            .navigationTitle("Claim Invitation")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    // Gated while a claim is in flight: dismissing mid-claim
                    // would leave the unstructured task to finish (and show its
                    // contact prompt) behind a gone sheet, and a re-open could
                    // start an overlapping claim of the same invitation.
                    // Mirrors ReclaimInvitationSheet.
                    Button("Cancel") { dismiss() }
                        .disabled(isBusy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if isBusy {
                        ProgressView()
                    } else {
                        Button("Claim") { claim() }
                            .disabled(!canClaim)
                            .accessibilityIdentifier("dashpay.invite.claim.submit")
                    }
                }
            }
            .onChange(of: uri) { _, _ in refreshPreview() }
            .onAppear { refreshPreview() }
            .task(id: amountRequest) { await loadAmount(uri: amountRequest) }
            // Swipe-to-dismiss is gated for the same reason as Cancel above.
            .interactiveDismissDisabled(isBusy)
            .alert(
                contactPrompt.map { "Add \($0.username)?" } ?? "",
                isPresented: Binding(
                    get: { contactPrompt != nil },
                    set: { if !$0 { contactPrompt = nil } }
                ),
                presenting: contactPrompt
            ) { prompt in
                Button("Add") { sendContact(prompt) }
                // An alert holds no switch. One through a key exchange always gives an address.
                if prompt.route == .classical {
                    Button("Add, don't allow shielded payments") { sendContact(prompt, shieldedAddress: .leaveOut) }
                        .accessibilityIdentifier("dashpay.invite.claim.noShieldedAddress")
                }
                Button("Not now", role: .cancel) { dismiss() }
            } message: { prompt in
                Text(["Send a contact request to the person who invited you.", prompt.route.note]
                    .compactMap { $0 }.joined(separator: " "))
            }
            .alert(
                closingNotice?.title ?? "",
                isPresented: .constant(closingNotice != nil)
            ) {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("dashpay.invite.claim.contactNotice.done")
            } message: {
                if let closingNotice {
                    Text("Identity claimed. \(closingNotice.message)")
                }
            }
        }
    }

    private var trimmedURI: String {
        uri.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canClaim: Bool {
        guard let preview, !isBusy, !trimmedURI.isEmpty else { return false }
        // The legacy link carries only the funding txid — the amount, proof type,
        // and (for a chainlock invite) the instant lock are resolved by fetching
        // the tx on-chain. The only pre-claim gate is a structurally valid link.
        // The estimate can be high. A refusal for insufficient funding
        // does not consume any of the voucher. There is no expiry to check.
        return preview.structurallyValid
    }

    // MARK: - Sections

    @ViewBuilder private var inputSection: some View {
        Section {
            TextField("dashpay://invite?…", text: $uri, axis: .vertical)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .lineLimit(2...4)
                .focused($linkFieldFocused)
                .disabled(isBusy)
                // A scrolled vertical field that loses focus reports a first
                // baseline moved down by its scroll offset. The form row aligns
                // on it and grows by that much, past the line limit.
                .alignmentGuide(.firstTextBaseline) { $0[.top] }
                .accessibilityIdentifier("dashpay.invite.claim.uriField")
        } header: {
            Text("Paste an invitation link")
        } footer: {
            Text("From a friend's “Invite a friend”. It funds a brand-new identity for you.")
        }
    }

    @ViewBuilder
    private func previewSection(_ p: ManagedPlatformWallet.InvitationPreview) -> some View {
        Section("Invitation") {
            if !p.structurallyValid {
                Label("This link isn't a valid invitation.", systemImage: "xmark.octagon")
                    .foregroundColor(.red)
            } else {
                LabeledContent("Amount", value: amount.text)
                    .accessibilityIdentifier("dashpay.invite.claim.amount")
                if let warning = amount.warning {
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("dashpay.invite.claim.amountWarning")
                }
                if p.hasInviter, let name = p.inviterUsername {
                    LabeledContent("From", value: name)
                }
            }
        }
    }

    // MARK: - Actions

    /// The link whose amount is asked for: the previewed one, once it parses.
    private var amountRequest: String? {
        preview?.structurallyValid == true ? trimmedURI : nil
    }

    /// Asks the network what the link holds, then Rust whether that looks
    /// enough. An answer that comes after the link changed is dropped: its
    /// task was cancelled. A failure is shown in the row, not as an error.
    private func loadAmount(uri: String?) async {
        amount = .loading
        guard let uri, let wallet = walletManager.wallet(for: walletId) else { return }
        let answer: InvitationAmount
        do {
            let status = try await wallet.invitationClaimStatusForThisWallet(uri: uri)
            guard !Task.isCancelled else { return }
            answer = .loaded(
                duffs: status.amountDuffs,
                check: try? await wallet.invitationAmountCheck(amountDuffs: status.amountDuffs)
            )
        } catch {
            answer = .unavailable
        }
        guard !Task.isCancelled else { return }
        amount = answer
    }

    private func refreshPreview() {
        let trimmed = trimmedURI
        guard !trimmed.isEmpty else {
            preview = nil
            return
        }
        guard let wallet = walletManager.wallet(for: walletId) else {
            errorMessage = "No wallet loaded."
            return
        }
        // A malformed link surfaces as `structurallyValid == false` (not a
        // throw); a genuine parse error leaves the preview nil.
        preview = try? wallet.parseInvitation(uri: trimmed)
    }

    private func claim() {
        guard canClaim, !isClaiming, let preview else { return }
        // Freeze the URI alongside the already-frozen `preview` so the claim
        // submits exactly what was previewed (the field is also disabled while
        // claiming, so this is belt-and-suspenders coherence).
        let submittedURI = trimmedURI
        // Closes the keyboard, which would cover the reason of a refusal.
        linkFieldFocused = false
        isClaiming = true
        // Published so DashPayTabView defers a second invite link instead of
        // re-presenting (and thereby recreating) this sheet mid-claim.
        appUIState.invitationClaimInFlight = true
        errorMessage = nil
        Task { @MainActor in
            defer {
                isClaiming = false
                appUIState.invitationClaimInFlight = false
            }
            do {
                guard let wallet = walletManager.wallet(for: walletId) else {
                    errorMessage = "No wallet loaded."
                    return
                }
                let signer = KeychainSigner(modelContainer: modelContext.container, network: network)

                // Provision the invitee's new identity exactly like a normal
                // registration: the wallet picks and holds its slot, decides
                // its keys from the network's protocol version, adds the
                // classical DashPay enc/dec pair where the network takes it
                // (so the new identity can send the contact request back;
                // from protocol version 16 the keys already hold the two for
                // key exchanges and no pair is added), and stores each
                // private key. The rows are registered at that slot as
                // returned.
                let provisioned = try await wallet.provisionNewIdentity(
                    withClassicalDashPayKeys: true
                )

                let newIdentityId: Identifier
                do {
                    let managed = try await wallet.claimInvitation(
                        uri: submittedURI,
                        identityIndex: provisioned.identityIndex,
                        identityPubkeys: provisioned.keys,
                        signer: signer,
                        nowUnix: UInt32(Date().timeIntervalSince1970)
                    )
                    newIdentityId = try managed.getId()
                } catch PlatformWalletError.invitationClaimedByThisWallet(let claimedId, _) {
                    // The invitation's identity is this wallet's. When the
                    // wallet already lists it, the claim continues with it;
                    // otherwise a rescan loads it.
                    guard let recorded = identities.first(where: {
                        $0.identityIdBase58 == claimedId && $0.wallet?.walletId == walletId
                    }) else {
                        errorMessage = "This invitation already created identity \(claimedId) "
                            + "in this wallet. Run Re-scan for Identities to load it."
                        return
                    }
                    newIdentityId = recorded.identityId
                }
                kickDashPaySync(walletManager)

                // Offer the contact-bootstrap when the link carried an inviter
                // (its username); otherwise the claim is done.
                if preview.hasInviter, let username = preview.inviterUsername {
                    await offerContact(username: username, newIdentityId: newIdentityId, wallet: wallet)
                } else {
                    dismiss()
                }
            } catch PlatformWalletError.invitationVoucherTooSmall(
                let amountDuffs, let requiredDuffs, _, _
            ) {
                errorMessage = InvitationAmount.refusal(
                    amountDuffs: amountDuffs, requiredDuffs: requiredDuffs)
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    /// Asks whether to add the inviter, once it is known who that is and how
    /// they are reached. The identity is claimed by now, so whatever stops
    /// this is shown and changes nothing about it.
    private func offerContact(
        username: String, newIdentityId: Identifier, wallet: ManagedPlatformWallet
    ) async {
        // The legacy link carries only the inviter's username, not their
        // identity id: resolve it via DPNS (mirrors Android's
        // identityRepository.getUser(invite.user)).
        let foundId: Identifier?
        do {
            foundId = try await wallet.resolveDpnsName(username)
        } catch {
            errorMessage = "Identity claimed, but \(username) could not be looked up, so no contact "
                + "request was sent. \(PlatformRefusalText.describe(error))"
            return
        }
        guard let inviterId = foundId else {
            errorMessage = "Identity claimed, but \(username) couldn't be found to add."
            return
        }
        do {
            let route = try await contactRequestRoute(
                wallet: wallet, identityId: newIdentityId, contactId: inviterId)
            guard route.missingKeys == nil else {
                errorMessage = "Identity claimed, but \(username) can't be added yet. Choose the new "
                    + "identity on the DashPay tab. \(route.note ?? "")"
                return
            }
            contactPrompt = ContactPrompt(
                newIdentityId: newIdentityId, username: username, inviterId: inviterId, route: route)
        } catch {
            errorMessage = "Identity claimed, but \(username) can't be added now: "
                + ContactReadError.text(ofRead: error)
        }
    }

    private func sendContact(_ prompt: ContactPrompt, shieldedAddress: ShieldedAddressChoice = .give) {
        let pair = ContactRequestPair(identityId: prompt.newIdentityId, contactId: prompt.inviterId)
        let request = ContactRequestActivity.Submission(
            kind: .request, way: prompt.route == .keyExchange ? .privately : .publicly,
            contactName: prompt.username)
        guard ContactRequestActivity.shared.begin(pair, .sending(request)) else {
            errorMessage = "Identity claimed. \(ContactRequestActivity.shared.refusedMessage(of: pair))"
            return
        }
        isSendingContact = true
        // As for the claim: a second invite link must not replace the sheet,
        // and with it the outcome of a request that is being paid for.
        appUIState.invitationClaimInFlight = true
        Task { @MainActor in
            defer {
                isSendingContact = false
                appUIState.invitationClaimInFlight = false
                ContactRequestActivity.shared.end(pair)
            }
            guard let wallet = walletManager.wallet(for: walletId) else {
                dismiss()
                return
            }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: prompt.newIdentityId, contactId: prompt.inviterId)
                guard route == prompt.route else {
                    errorMessage = "Identity claimed. \(ContactRequestRoute.changedMessage)"
                    return
                }
                sendingOn = route
                if route == .keyExchange {
                    let sent = try await walletManager.sendContactRequestThroughKeyExchange(
                        wallet: wallet, from: prompt.newIdentityId, to: prompt.inviterId, intent: .first)
                    if case .alreadySent = sent {
                        closingNotice = .alreadySent
                        return
                    }
                } else {
                    let signer = KeychainSigner(modelContainer: modelContext.container, network: network)
                    let sent = try await wallet.sendContactRequest(
                        senderIdentityId: prompt.newIdentityId,
                        recipientIdentityId: prompt.inviterId,
                        intent: .first,
                        shieldedAddress: shieldedAddress,
                        signer: signer
                    )
                    if case .alreadySent = sent {
                        closingNotice = .alreadySent
                        return
                    }
                    if let text = sent.missingShieldedAddress?.textForUser {
                        kickDashPaySync(walletManager)
                        closingNotice = .init(title: "Sent", message: "Your request was sent. \(text)")
                        return
                    }
                }
                kickDashPaySync(walletManager)
                dismiss()
            } catch {
                // The identity is already registered; a failed contact request
                // is non-fatal. Surface it but keep the sheet so the user sees
                // the outcome. One that may have gone through (18, 20), is paid
                // for and not read back (71), or that the wallet refused while
                // an earlier one is not settled (71, 76, 124) is not a failure:
                // a sync settles it.
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                closingNotice = .after(outcome, error: error)
                ContactRequestActivity.shared.keepRefusal(
                    outcome, error: error, of: pair,
                    holds: contactHoldsNow(
                        wallet: wallet, identityId: pair.identityId, contactId: pair.contactId))
                switch outcome {
                case .mayHaveGoneThrough, .paidNotReadBack:
                    kickDashPaySync(walletManager)
                case .publicRequestUnconfirmed:
                    kickDashPaySync(walletManager)
                    errorMessage = outcome.textAfterClaim(for: error)
                case .privateRequestPending, .keyExchangePending, .privatePaymentsNotRestored,
                     .privateStoreNotRead, .failed:
                    errorMessage = outcome.textAfterClaim(for: error)
                }
            }
        }
    }
}
