import CoreImage.CIFilterBuiltins
import SwiftDashSDK
import SwiftUI
import UniformTypeIdentifiers

/// What Rust answered about the smallest amount a new invitation may hold
/// (`ManagedPlatformWallet.invitationMinimumDuffs()`).
enum InvitationMinimum: Equatable {
    /// Rust has not answered yet.
    case loading
    /// Rust's minimum, in duffs.
    case loaded(duffs: UInt64)
    /// Rust could not give the minimum; `message` says why.
    case failed(message: String)

    /// `text` (a DASH decimal) in duffs, or `nil` when it is no amount, is
    /// above `maximumDuffs`, is below Rust's minimum, or the minimum is not
    /// known: no figure stands in for it.
    func acceptedDuffs(text: String, maximumDuffs: UInt64) -> UInt64? {
        guard case .loaded(let minimumDuffs) = self,
              let dash = Double(text.replacingOccurrences(of: ",", with: ".")),
              dash > 0
        else { return nil }
        let duffs = (dash * Double(IdentityRegistrationFunding.duffsPerDash)).rounded()
        guard duffs >= Double(minimumDuffs), duffs <= Double(maximumDuffs) else { return nil }
        return UInt64(duffs)
    }
}

/// Create a DashPay invitation (DIP-13): pick an amount, optionally opt into the
/// contact-bootstrap, fund a one-time asset-lock voucher, and share the resulting
/// `dashpay://invite` link (as text + QR) so a friend with no Dash can register
/// their own identity from it.
///
/// The returned link **contains the voucher private key** — it is a bearer
/// credential. It is never logged, and the "Copy" action uses a local-only
/// pasteboard so it isn't mirrored across devices via Universal Clipboard.
struct CreateInvitationSheet: View {
    /// The inviter's identity (the current DashPay identity). Its id + DPNS name
    /// seed the optional "send a contact request back to me" info in the link.
    let identity: PersistentIdentity

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss

    /// Rust-enforced cap, read from the SDK — the UI rejects an over-cap amount
    /// before the FFI does, using Rust's own value rather than a copy of it.
    private static var maxInvitationDuffs: UInt64 { ManagedPlatformWallet.maxInvitationDuffs }
    /// BIP44 standard account that supplies the asset-lock's funding UTXOs. The
    /// example app funds identity operations from account 0; the `IdentityInvitation`
    /// funding type derives the voucher credit key internally (not this account).
    private static let fundingAccount: UInt32 = 0

    /// Amount to lock in the voucher, as a DASH string (decimal). Default 0.03
    /// DASH — the normal onboarding tier that funds a new identity *and* a normal
    /// DPNS name (matches the legacy wallet's onboarding fee); a smaller voucher
    /// registers an identity with no name and little usable balance.
    @State private var amountDashText: String = "0.03"
    /// Rust's minimum for the voucher, asked from the network. Create waits for
    /// it: a smaller voucher can't pay for the identity a claim registers, and
    /// Rust refuses it before anything is funded.
    @State private var minimum: InvitationMinimum = .loading
    /// Counts the user's retries after the minimum could not be read.
    @State private var minimumAttempt = 0
    /// Opt into the contact-bootstrap: the link carries the inviter so the invitee
    /// can send a contact request back. Requires a registered username.
    @State private var sendRequestBack = true

    @State private var isCreating = false
    @State private var inviteURI: String?
    @State private var qrImage: UIImage?
    @State private var errorMessage: String?
    /// The last create's failure. While it holds its slot (a voucher lock
    /// held, a payment that may have left, or no class) no new invitation
    /// is funded from this sheet (`PaymentFailure.permitsFreshPayment`).
    @State private var failure: PaymentFailure?
    @State private var showShareSheet = false
    @State private var didCopy = false

    /// The inviter's DPNS username, if registered. The contact-bootstrap can only
    /// be offered when the inviter has a username to advertise in the link.
    private var username: String? {
        let name = (identity.ownedMainDpnsName ?? identity.dpnsName)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return (name?.isEmpty == false) ? name : nil
    }

    /// Parse the DASH text field into duffs, or `nil` if it isn't a valid,
    /// in-range positive amount (between Rust's minimum and `maxInvitationDuffs`)
    /// or the minimum is not known yet.
    private var amountDuffs: UInt64? {
        minimum.acceptedDuffs(text: amountDashText, maximumDuffs: Self.maxInvitationDuffs)
    }

    /// The cap as a bare DASH decimal for the help copy, so the number tracks
    /// Rust's constant instead of a hand-written mirror of it.
    private static var maxDashText: String {
        IdentityRegistrationFunding.dashText(duffs: maxInvitationDuffs)
    }

    /// What the minimum is asked for: the funding wallet, whether it is
    /// loaded (a wallet restored after the sheet opened asks again), and the
    /// retry count.
    private var minimumRequest: MinimumRequest {
        let walletId = identity.wallet?.walletId
        return MinimumRequest(
            walletId: walletId,
            isWalletLoaded: walletId.flatMap { walletManager.wallet(for: $0) } != nil,
            attempt: minimumAttempt
        )
    }

    private struct MinimumRequest: Equatable {
        let walletId: Data?
        let isWalletLoaded: Bool
        let attempt: Int
    }

    var body: some View {
        NavigationStack {
            Form {
                if let inviteURI {
                    resultSection(uri: inviteURI)
                } else {
                    inputSection
                }
            }
            .task(id: minimumRequest) { await loadMinimum(for: minimumRequest) }
            .navigationTitle("Invite a Friend")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button(inviteURI == nil ? "Cancel" : "Done") { dismiss() }
                        .accessibilityIdentifier("dashpay.invite.create.done")
                }
            }
            .sheet(isPresented: $showShareSheet) {
                if let inviteURI {
                    ShareSheet(items: [inviteURI])
                }
            }
        }
    }

    // MARK: - Input

    @ViewBuilder
    private var inputSection: some View {
        Section("Amount") {
            HStack {
                TextField("0.03", text: $amountDashText)
                    .keyboardType(.decimalPad)
                    .accessibilityIdentifier("dashpay.invite.create.amount")
                Text("DASH")
                    .foregroundColor(.secondary)
            }
            Text("Funds a one-time voucher your friend uses to register their identity and a username.")
                .font(.caption)
                .foregroundColor(.secondary)
            minimumNote
        }

        Section("Contact") {
            Toggle("Send a contact request back to me", isOn: $sendRequestBack)
                .disabled(username == nil)
                .accessibilityIdentifier("dashpay.invite.create.sendBack")
            if let username {
                Text("Your friend will be asked to add \(username) after they register.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Text("Register a username to let invitees add you back automatically.")
                    .font(.caption)
                    .foregroundColor(.orange)
            }
        }

        Section {
            Button {
                Task { await create() }
            } label: {
                HStack {
                    if isCreating {
                        ProgressView()
                        Text("Creating…")
                    } else {
                        Text("Create Invitation")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .disabled(isCreating || amountDuffs == nil || !PaymentFailure.permitsFreshPayment(after: failure))
            .accessibilityIdentifier("dashpay.invite.create.submit")
        } footer: {
            if case .loaded(let minimumDuffs) = minimum, amountDuffs == nil {
                Text("Minimum \(IdentityRegistrationFunding.dashText(duffs: minimumDuffs)) DASH — a smaller voucher can't fund identity registration. Maximum \(Self.maxDashText) DASH.")
                    .foregroundColor(.orange)
            }
        }

        if let errorMessage {
            Section {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundColor(.red)
                if let failure {
                    ReleasePaymentHoldButton(failure: failure) {
                        self.failure = nil
                        self.errorMessage = nil
                    }
                }
            }
        }
    }

    /// The bounds of the amount, or why there are none to show.
    @ViewBuilder
    private var minimumNote: some View {
        switch minimum {
        case .loading:
            Text("Asking the network for the minimum…")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("dashpay.invite.create.minimum")
        case .loaded(let minimumDuffs):
            Text("Between \(IdentityRegistrationFunding.dashText(duffs: minimumDuffs)) and \(Self.maxDashText) DASH.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("dashpay.invite.create.minimum")
        case .failed(let message):
            Text("The minimum could not be read from the network: \(message)")
                .font(.caption)
                .foregroundColor(.red)
                .accessibilityIdentifier("dashpay.invite.create.minimum.error")
            Button("Try Again") { minimumAttempt += 1 }
                .accessibilityIdentifier("dashpay.invite.create.minimum.retry")
        }
    }

    // MARK: - Result

    @ViewBuilder
    private func resultSection(uri: String) -> some View {
        Section {
            VStack(spacing: 12) {
                if let qrImage {
                    Image(uiImage: qrImage)
                        .interpolation(.none)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 220, height: 220)
                        .padding(8)
                        .background(Color.white)
                        .cornerRadius(12)
                        .accessibilityHidden(true)
                }
                Text("Share this link with your friend. It funds their new identity — treat it like cash.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
            }
            .frame(maxWidth: .infinity)
            .listRowBackground(Color.clear)
        }

        Section {
            Button {
                showShareSheet = true
            } label: {
                Label("Share link", systemImage: "square.and.arrow.up")
            }
            .accessibilityIdentifier("dashpay.invite.create.share")

            Button {
                copyLink(uri)
            } label: {
                Label(didCopy ? "Copied" : "Copy link", systemImage: didCopy ? "checkmark" : "doc.on.doc")
            }
            .accessibilityIdentifier("dashpay.invite.create.copy")
        } footer: {
            Text("The link contains a one-time key. Anyone who has it can claim the funds, so share it privately.")
        }
    }

    // MARK: - Actions

    /// Asks Rust for the minimum. An answer that comes after the request
    /// changed is dropped: its task was cancelled.
    private func loadMinimum(for request: MinimumRequest) async {
        guard let walletId = request.walletId,
              let wallet = walletManager.wallet(for: walletId)
        else {
            minimum = .failed(message: "No wallet loaded for this identity.")
            return
        }
        minimum = .loading
        let answer: InvitationMinimum
        do {
            answer = .loaded(duffs: try await wallet.invitationMinimumDuffs())
        } catch {
            answer = .failed(message: error.localizedDescription)
        }
        guard !Task.isCancelled else { return }
        minimum = answer
    }

    private func create() async {
        guard !isCreating else { return }
        // A held failure keeps the sheet from funding a second voucher.
        guard PaymentFailure.permitsFreshPayment(after: failure) else { return }
        Keyboard.close()
        errorMessage = nil
        guard let amountDuffs else {
            errorMessage = "Enter a valid amount."
            return
        }
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId)
        else {
            errorMessage = "No wallet loaded for this identity."
            return
        }
        let optIn = sendRequestBack && username != nil
        isCreating = true
        defer { isCreating = false }
        do {
            let uri = try await wallet.createInvitation(
                amountDuffs: amountDuffs,
                fundingAccount: Self.fundingAccount,
                inviterIdentityId: optIn ? identity.identityId : nil,
                inviterUsername: optIn ? username : nil,
                nowUnix: UInt32(Date().timeIntervalSince1970)
            )
            failure = nil
            qrImage = Self.makeQRCode(from: uri)
            inviteURI = uri
        } catch {
            // By Rust's payment class; a held lock here is the invitation's
            // voucher, which the user reclaims rather than resumes.
            failure = Self.failureAfterCreate(failure, error: error)
            errorMessage = PaymentFailure.ofPayment(error, invitationVoucher: true)?.message
                ?? error.localizedDescription
        }
    }

    /// The failure the sheet keeps after a create threw `error`: its own,
    /// read as an invitation (a held lock is the voucher), or `previous`
    /// when `error` is not an SDK error.
    nonisolated static func failureAfterCreate(_ previous: PaymentFailure?, error: Error) -> PaymentFailure? {
        PaymentFailure.keptAfter(previous, error: error, invitationVoucher: true)
    }

    /// Copy the link to a **local-only, expiring** pasteboard: the link embeds
    /// a non-expiring bearer WIF, so it must neither mirror to other devices
    /// via Universal Clipboard nor linger on the device-wide pasteboard where
    /// a later-granted app could read it. 60s matches the app's existing
    /// copied-WIF handling (StorageRecordDetailViews).
    private func copyLink(_ uri: String) {
        UIPasteboard.general.setItems(
            [[UTType.plainText.identifier: uri]],
            options: [
                .localOnly: true,
                .expirationDate: Date().addingTimeInterval(60),
            ]
        )
        didCopy = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { didCopy = false }
    }

    /// Render a string as a QR `UIImage` (native CoreImage generator, scaled 10×
    /// for crispness). Mirrors the profile / receive-address QR helper.
    private static func makeQRCode(from string: String) -> UIImage? {
        let context = CIContext()
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(string.utf8)
        guard
            let output = filter.outputImage?
                .transformed(by: CGAffineTransform(scaleX: 10, y: 10)),
            let cgImage = context.createCGImage(output, from: output.extent)
        else { return nil }
        return UIImage(cgImage: cgImage)
    }
}
