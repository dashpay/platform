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
/// derives the invitee's own identity keys exactly like a normal registration,
/// the set Rust decides, and adds the classical DashPay Encryption/Decryption
/// pair after them only where Rust's `takesClassicalDashPayKeys` says the
/// network takes it (before protocol version 16, where the keys Rust gives
/// already include the two for key exchanges), so the new identity can send
/// the contact request back. It funds the identity from the voucher instead
/// of a wallet UTXO. Mirrors `AddViaQRSheet`'s paste + async +
/// `KeychainSigner` idiom.
struct ClaimInvitationSheet: View {
    /// The wallet the new identity is registered under (must be loaded).
    let walletId: Data
    /// Network the identity is registered on.
    let network: Network

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var appUIState: AppUIState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    /// Existing identities on this network — used to pick the next unused
    /// registration index for the new identity.
    @Query private var identities: [PersistentIdentity]

    @State private var uri: String
    @State private var preview: ManagedPlatformWallet.InvitationPreview?
    /// What the network said about the previewed link's amount.
    @State private var amount: InvitationAmount = .loading
    @State private var isClaiming = false
    @State private var errorMessage: String?
    @State private var contactPrompt: ContactPrompt?

    /// Post-claim "establish contact with <sender>?" prompt payload. Carries the
    /// inviter's DPNS username (`du`) rather than an identity id — the legacy link
    /// has no id, so it is resolved via DPNS when the request is actually sent.
    private struct ContactPrompt: Identifiable {
        let id = UUID()
        let newIdentityId: Identifier
        let username: String
    }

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
                    // start an overlapping claim racing the same unused
                    // identity index. Mirrors ReclaimInvitationSheet.
                    Button("Cancel") { dismiss() }
                        .disabled(isClaiming)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if isClaiming {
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
            .interactiveDismissDisabled(isClaiming)
            .alert(
                contactPrompt.map { "Add \($0.username)?" } ?? "",
                isPresented: Binding(
                    get: { contactPrompt != nil },
                    set: { if !$0 { contactPrompt = nil } }
                ),
                presenting: contactPrompt
            ) { prompt in
                Button("Add") { sendContact(prompt) }
                Button("Not now", role: .cancel) { dismiss() }
            } message: { _ in
                Text("Send a contact request to the person who invited you.")
            }
        }
    }

    private var trimmedURI: String {
        uri.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canClaim: Bool {
        guard let preview, !isClaiming, !trimmedURI.isEmpty else { return false }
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
                .disabled(isClaiming)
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
                let identityIndex = nextUnusedIdentityIndex()

                // Register the invitee's own keys exactly like a normal
                // registration: the set Rust decides from the network's
                // protocol version, registered as returned. Where the key
                // set's own answer says the network takes it, a classical
                // DashPay enc/dec pair follows at the next two key ids so the
                // new identity can send the contact request back; where it
                // does not (protocol version 16 on), the keys already hold
                // the two for key exchanges and no pair is added.
                let keySet = try await wallet.prePersistIdentityKeysForRegistration(
                    identityIndex: identityIndex
                )
                var keys = keySet.keys
                // This view, not Rust's persister, writes the DashPay pair to
                // the Keychain, so it checks that the wallet was not deleted
                // (or re-created) while the keys were derived. The check and
                // the writes run on the main actor with no suspension between
                // them, as `deleteWallet` does, so a deletion either finished
                // before the check or sweeps these keys after them.
                guard walletManager.wallet(for: walletId) === wallet else {
                    errorMessage = "The wallet was removed while the identity keys were derived."
                    return
                }
                if IdentityRegistrationKeys.registersClassicalDashPayPair(
                    networkTakesIt: keySet.takesClassicalDashPayKeys,
                    userChoseIt: true
                ) {
                    keys.append(contentsOf: try IdentityRegistrationKeys.makeDashpayKeyPair(
                        managedWallet: wallet,
                        walletId: walletId,
                        identityIndex: identityIndex,
                        firstKeyId: IdentityRegistrationKeys.dashpayFirstKeyId(after: keys),
                        network: network
                    ))
                }

                let newIdentityId: Identifier
                do {
                    let managed = try await wallet.claimInvitation(
                        uri: submittedURI,
                        identityIndex: identityIndex,
                        identityPubkeys: keys,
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
                // (its username); otherwise the claim is done. The inviter's
                // identity id is resolved from the username via DPNS when the
                // request is sent, not from the link.
                if preview.hasInviter, let username = preview.inviterUsername {
                    contactPrompt = ContactPrompt(
                        newIdentityId: newIdentityId,
                        username: username
                    )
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

    private func sendContact(_ prompt: ContactPrompt) {
        Task { @MainActor in
            guard let wallet = walletManager.wallet(for: walletId) else {
                dismiss()
                return
            }
            do {
                // Rust says whether the network still takes this request, before
                // the inviter is looked up or anything is signed.
                try await ContactRequestGate.require(wallet)
                // The legacy link carries only the inviter's username, not their
                // identity id — resolve it via DPNS before sending the request
                // (mirrors Android's identityRepository.getUser(invite.user)).
                guard let inviterId = try await wallet.resolveDpnsName(prompt.username) else {
                    errorMessage = "Identity claimed, but \(prompt.username) couldn't be found to add."
                    return
                }
                let signer = KeychainSigner(modelContainer: modelContext.container, network: network)
                _ = try await wallet.sendContactRequest(
                    senderIdentityId: prompt.newIdentityId,
                    recipientIdentityId: inviterId,
                    signer: signer
                )
                kickDashPaySync(walletManager)
                dismiss()
            } catch {
                // The identity is already registered; a failed contact request
                // is non-fatal. Surface it but keep the sheet so the user sees
                // the outcome. One that may have gone through (18, 20), or that
                // the wallet refused while an earlier one awaits its outcome
                // (76), is not a failure: the sync settles it.
                switch ContactRequestSubmissionOutcome.of(error) {
                case .mayHaveGoneThrough, .publicRequestUnconfirmed:
                    kickDashPaySync(walletManager)
                    errorMessage = "Identity claimed. "
                        + ContactRequestSubmissionOutcome.publicRequestUnconfirmedMessage
                case .failed(let message):
                    errorMessage = "Identity claimed, but the contact request was not sent: \(message)"
                default:
                    errorMessage = "Identity claimed, but the contact request failed: \(error.localizedDescription)"
                }
            }
        }
    }

    /// One past the highest used registration index on this wallet, else 0.
    /// Registration keys aren't gap-limited, so "next unused" is `max + 1`.
    /// A slot held by an in-flight registration counts as used: its identity
    /// row only lands after Platform accepts it, and reusing the slot would
    /// register the same keys twice.
    private func nextUnusedIdentityIndex() -> UInt32 {
        let recorded = identities
            .filter { $0.wallet?.walletId == walletId }
            .map(\.identityIndex)
        let held = walletManager.registrationCoordinator.controllers.keys
            .filter { $0.walletId == walletId }
            .map(\.identityIndex)
        guard let highest = (recorded + held).max() else { return 0 }
        return highest == UInt32.max ? UInt32.max : highest + 1
    }
}
