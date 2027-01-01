// WithdrawCreditsView.swift
// SwiftExampleApp
//
// Withdraw Platform credits from an identity to an L1 Dash address.
// The source is fixed to the `identity` this flow opened from; the
// destination is a network-aware L1 Dash address the user types in, or
// a Core address of one of the identity's DashPay contacts, which the
// wallet gives for each submission.
// Structurally mirrors `TransferCreditsView` (DASH-amount entry,
// `creditsPerDash` divisor, NavigationStack + Cancel toolbar, submit
// guard, target + success sections) — the material differences are a
// destination-address `TextField` in place of the recipient identity
// picker, and the identity's withdrawal slot
// (`IdentityPaymentSlots.withdrawals`), which keeps a running or failed
// withdrawal after the sheet is closed.
//
// All orchestration lives in Rust: this view only parses the amount,
// validates it against the source's cached balance, lightly sanity-
// checks the address (non-empty), then hands a fresh `KeychainSigner`
// to `ManagedPlatformWallet.withdrawCredits`. Authoritative Base58 +
// network validation happens in the FFI/Rust layer — any rejection is
// surfaced in the error UI. On success the Rust persister callback
// deducts this identity's `PersistentIdentity.balance`, so the parent
// view's `@Query` refreshes the displayed balance automatically — this
// view returns nothing from the SDK call.
//
// On the L1 side there is NO immediate transaction id: Platform
// withdrawals are pooled and processed asynchronously by the network,
// and the withdraw FFI path returns only the void / new balance. The
// success screen therefore shows the destination address, the amount, the
// Core fee that comes out of it and what arrives, and
// a "View withdrawals" link to `IdentityWithdrawalsView`, this
// identity's withdrawal history as the withdrawals system contract
// records it; the new withdrawal appears there once Platform has
// recorded it. Platform state stores only the asset unlock index of
// the Core transaction, never its txid, so no txid is shown there
// either.

import SwiftUI
import SwiftDashSDK
import SwiftData

struct WithdrawCreditsView: View {
    /// Identity the credits are withdrawn from. The owning wallet (and
    /// thus the signer + the FFI handle) is derived from `identity.wallet`.
    let identity: PersistentIdentity

    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss
    /// The running or failed withdrawal of each identity. It is not this
    /// form's state: a form opened again reads the same slot.
    @ObservedObject private var withdrawals = IdentityPaymentSlots.withdrawals

    /// Credits per DASH (1e11) — same divisor `TransferCreditsView` and
    /// `PersistentIdentity.formattedBalance` use for credit amounts.
    private static let creditsPerDash: UInt64 = 100_000_000_000

    // MARK: - Selection state

    @State private var toAddress: String = ""
    /// Whether a contact is paid and not the typed address.
    @State private var paysContact = false
    @State private var contactId: Data?
    /// The wallet is asked for the contact's address: nothing runs yet, and a
    /// second tap would use up a second address.
    @State private var isReserving = false
    /// Where the submitted withdrawal goes.
    @State private var paidAddress = ""
    /// The identity's contact requests, both directions.
    @Query private var requestRows: [PersistentDashpayContactRequest]
    @State private var amountDash: String = ""

    // MARK: - Submit state

    @State private var submitError: SubmitError?
    @State private var didComplete = false
    /// What the submitted withdrawal pays out, for the success section.
    @State private var submittedPayout: WithdrawalPayout?

    init(identity: PersistentIdentity) {
        self.identity = identity
        _requestRows = Query(
            filter: PersistentDashpayContactRequest.predicate(ownerIdentityId: identity.identityId))
    }

    private struct SubmitError: Identifiable {
        let id = UUID()
        var title = "Withdrawal failed"
        let message: String
    }

    var body: some View {
        NavigationStack {
            Form {
                if didComplete {
                    successSection
                } else {
                    targetSection
                    addressSection
                    amountSection
                    submitSection
                }
            }
            .navigationTitle("Withdraw Credits")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSubmitting)
                }
            }
            .alert(item: $submitError) { err in
                Alert(
                    title: Text(err.title),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
        }
        // Block swipe-to-dismiss while the withdrawal is in flight — the
        // Cancel button is already disabled, but interactive dismissal
        // would otherwise let the user drop the sheet mid-broadcast,
        // reopen it, and fire a second withdrawal on this write path.
        .interactiveDismissDisabled(isSubmitting)
    }

    // MARK: - Sections

    private var targetSection: some View {
        Section {
            HStack {
                Label("Identity", systemImage: "person.text.rectangle")
                Spacer()
                Text(identity.displayName)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .foregroundColor(.secondary)
            }
            HStack {
                Label("Current Balance", systemImage: "dollarsign.circle")
                Spacer()
                Text(identity.formattedBalance)
                    .foregroundColor(.blue)
                    .fontWeight(.medium)
            }
        } header: {
            Text("From")
        }
    }

    @ViewBuilder
    private var addressSection: some View {
        Section {
            if managedWallet != nil {
                Picker("Pay", selection: $paysContact) {
                    Text("An address").tag(false).accessibilityIdentifier("withdrawCredits.to.address")
                    Text("A contact").tag(true).accessibilityIdentifier("withdrawCredits.to.contact")
                }
                .pickerStyle(.segmented)
                .disabled(isSubmitting)
                .accessibilityIdentifier("withdrawCredits.to")
            }
            if managedWallet != nil, paysContact {
                contactRows
            } else if managedWallet != nil {
                TextField("Dash address", text: $toAddress)
                    .textFieldStyle(.roundedBorder)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled(true)
                    .disabled(isSubmitting)
                    .accessibilityIdentifier("withdrawCredits.address")
                if !trimmedAddress.isEmpty && !isValidDestinationAddress {
                    Text("Not a valid \(identity.network.displayName) Dash address.")
                        .font(.caption)
                        .foregroundColor(.red)
                }
            } else {
                Text("The wallet that owns this identity isn't loaded.")
                    .font(.subheadline)
                    .foregroundColor(.red)
            }
        } header: {
            Text(paysContact ? "Destination Contact" : "Destination L1 Address")
        } footer: {
            Text(paysContact
                ? "The withdrawal goes to a Core address of this contact, which the wallet gives when you submit. It needs no Core balance. The contact's wallet shows the funds as received; your list of payments to them does not."
                : "Enter a Dash (Layer 1) address to receive the withdrawn funds. The address is validated against this wallet's network when you submit.")
        }
    }

    @ViewBuilder
    private var contactRows: some View {
        let contacts = contacts
        if contacts.isEmpty {
            Text("This identity has no contact that can be paid.")
                .font(.subheadline)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("withdrawCredits.noContact")
        } else {
            Picker("Contact", selection: $contactId) {
                Text("Choose…").tag(Data?.none)
                ForEach(contacts) { contact in
                    Text(contact.label)
                        .tag(Optional(contact.id))
                        .accessibilityIdentifier("withdrawCredits.contact.\(contact.id.toBase58String())")
                }
            }
            .accessibleFormPicker("withdrawCredits.contactPicker")
            .disabled(isSubmitting)
            if let chosenContact {
                Text("Identity \(chosenContact.toBase58String())")
                    .font(.caption.monospaced())
                    .foregroundColor(.secondary)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("withdrawCredits.contactId")
            }
        }
    }

    private var contacts: [PayableContact] {
        PayableContact.established(in: requestRows) { contactId in
            managedWallet.flatMap {
                dashPayCachedProfile(wallet: $0, ownerIdentityId: identity.identityId, contactId: contactId)
            }?.displayName
        }
    }

    private var chosenContact: Data? {
        contactId.flatMap { id in contacts.contains { $0.id == id } ? id : nil }
    }

    private var amountSection: some View {
        Section {
            HStack {
                TextField("Amount", text: $amountDash)
                    .keyboardType(.decimalPad)
                    .textFieldStyle(.roundedBorder)
                    .disabled(isSubmitting)
                Text("DASH")
                    .foregroundColor(.secondary)
            }
            if let credits = parsedCredits, credits > senderBalanceCredits {
                Text("Amount exceeds your balance.")
                    .font(.caption)
                    .foregroundColor(.red)
            }
            WithdrawalPayoutRows(amount: parsedCredits, identifier: "withdrawCredits")
        } header: {
            Text("Amount")
        } footer: {
            Text("Available: \(identity.formattedBalance). The amount entered here is deducted from this identity's credit balance and paid out to the destination address on Layer 1. \(WithdrawalPayoutText.coreFeeNote(coreFeePerByte: WithdrawalFees.defaultCoreFeePerByte))")
        }
    }

    private var submitSection: some View {
        Section {
            if let failure = withdrawals.failure(of: identity.identityId), failure.holdsSlot {
                heldFailureRows(failure)
            }
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView()
                            .controlSize(.small)
                            .tint(.white)
                        Text("Withdrawing…")
                    } else {
                        Text("Withdraw Credits")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(!canSubmit)
            .accessibilityIdentifier("withdrawCredits.submit")
        }
    }

    /// A withdrawal that may have gone through stays above the button, also
    /// in a form opened again, until the user releases it.
    @ViewBuilder
    private func heldFailureRows(_ failure: PaymentFailure) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Label(failure.title, systemImage: "exclamationmark.triangle.fill")
                .foregroundColor(.orange)
                .font(.headline)
            Text(failure.message)
                .font(.callout)
                .foregroundColor(.secondary)
            Text("You can close this form to check the withdrawal. Withdrawing stays off until you release it here.")
                .font(.caption)
                .foregroundColor(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("withdrawCredits.failure")
        ReleasePaymentHoldButton(failure: failure) {
            withdrawals.release(identity.identityId)
        }
    }

    private var successSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Withdrawal submitted", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                if let credits = parsedCredits {
                    HStack {
                        Text("Withdrawn:")
                            .foregroundColor(.secondary)
                        Text(Self.formatDash(raw: credits))
                            .fontWeight(.medium)
                            .monospacedDigit()
                    }
                }
                if let submittedPayout {
                    WithdrawalPayoutAmounts(
                        payout: submittedPayout, identifier: "withdrawCredits.submitted")
                }
                HStack(alignment: .top) {
                    Text("To:")
                        .foregroundColor(.secondary)
                    Text(paidAddress)
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .monospaced()
                        .textSelection(.enabled)
                        .accessibilityIdentifier("withdrawCredits.submitted.address")
                }
                // Platform withdrawals are pooled and broadcast to L1 by
                // the network asynchronously, so there is no immediate
                // L1 transaction id to show here; "View withdrawals" opens
                // this identity's withdrawal history, where the new one
                // appears once Platform has recorded it.
                // The credit-balance decrease reflects automatically via
                // the persister → SwiftData → @Query path.
                Text("The Layer 1 payout is processed asynchronously by the network and may take a while to appear on-chain. View withdrawals opens this identity's withdrawal history, where this withdrawal appears once Platform has recorded it.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                NavigationLink {
                    IdentityWithdrawalsView(identity: identity)
                } label: {
                    Label("View withdrawals", systemImage: "list.bullet.rectangle")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .padding(.top, 4)
                .accessibilityIdentifier("withdrawCredits.trackWithdrawal")
                Button {
                    dismiss()
                } label: {
                    Text("Done")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .padding(.top, 4)
            }
        }
    }

    // MARK: - Derived state

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    /// Destination address with surrounding whitespace removed. The
    /// authoritative Base58 + network check is performed in Rust.
    private var trimmedAddress: String {
        toAddress.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Parse the user's DASH input and scale it to credits. Mirrors
    /// `TransferCreditsView.parsedCredits`: require a finite, positive
    /// value, round to the nearest credit, and reject any result below
    /// 1 credit or beyond `UInt64.max`.
    private var parsedCredits: UInt64? {
        let trimmed = amountDash.trimmingCharacters(in: .whitespaces)
        guard let dash = Double(trimmed), dash.isFinite, dash > 0 else {
            return nil
        }
        let credits = (dash * Double(Self.creditsPerDash)).rounded()
        // Strict `<`: `Double(UInt64.max)` isn't exactly representable and
        // rounds up to 2^64, so a `<=` bound would admit 2^64 and trap on
        // the `UInt64(credits)` cast (this recomputes on every keystroke,
        // before submit-time re-validation). `<` keeps it in range.
        guard credits >= 1, credits < Double(UInt64.max) else { return nil }
        return UInt64(credits)
    }

    /// Source balance in credits. `PersistentIdentity.balance` is an
    /// `Int64`; clamp any (unexpected) negative value to zero.
    private var senderBalanceCredits: UInt64 {
        identity.balance < 0 ? 0 : UInt64(identity.balance)
    }

    /// Local pre-validation of the destination so the submit button
    /// doesn't light up for obviously malformed / wrong-network strings.
    /// Uses the existing `DashAddress.parse` bridge (Base58Check + network
    /// check in Rust); a `.core` result is a valid L1 address on this
    /// identity's network. Authoritative validation still happens in Rust
    /// on submit — this only tightens the UI.
    private var isValidDestinationAddress: Bool {
        guard !trimmedAddress.isEmpty else { return false }
        if case .core = DashAddress.parse(trimmedAddress, network: identity.network).type {
            return true
        }
        return false
    }

    private var isSubmitting: Bool { isReserving || withdrawals.isRunning(identity.identityId) }

    private var hasDestination: Bool { paysContact ? chosenContact != nil : isValidDestinationAddress }

    private var canSubmit: Bool {
        hasDestination
            && !isReserving
            && managedWallet != nil
            && (parsedCredits.map { $0 > 0 && $0 <= senderBalanceCredits } ?? false)
            && withdrawals.permitsPayment(from: identity.identityId)
    }

    // MARK: - Submit

    private func submit() {
        Keyboard.close()
        // Re-validate at submit time — the balance could have moved
        // (a concurrent sync) and the address/amount could have been
        // cleared between render and tap. Same shape as
        // `TransferCreditsView.submit`.
        let typedAddress = trimmedAddress
        let payee = paysContact ? chosenContact : nil
        guard
            !isReserving,
            let wallet = managedWallet,
            hasDestination,
            let credits = parsedCredits,
            credits > 0,
            credits <= senderBalanceCredits
        else {
            submitError = .init(message: "Amount or address is invalid, or the amount exceeds your balance.")
            return
        }

        // Fresh `KeychainSigner` per submit pass, same as
        // `TransferCreditsView`: the address signer trampoline derives
        // the identity-state-transition signing key on demand — no
        // bytes leave Rust.
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        // `Identifier` is a typealias for `Data`, so the 32-byte
        // `identityId` value passes straight through with no conversion.
        let fromId = identity.identityId

        Task { @MainActor in
            let address: String
            if let payee {
                isReserving = true
                defer { isReserving = false }
                do {
                    // Asked for each submission, also after one that sent
                    // nothing: which address of a contact is current is the
                    // wallet's to say.
                    address = try await wallet.reserveDashPayPaymentAddress(
                        fromIdentityId: fromId, toContactIdentityId: payee)
                } catch {
                    submitError = .init(
                        title: "Nothing was sent",
                        message: "The wallet gave no address of this contact: "
                            + PlatformRefusalText.describe(error))
                    return
                }
            } else {
                address = typedAddress
            }
            let result = await Self.withdrawOnce(from: fromId) {
                try await wallet.withdrawCredits(
                    identityId: fromId,
                    amount: credits,
                    toAddress: address,
                    signer: signer
                )
            }
            switch result {
            case nil:
                break
            case .success:
                // No new balance is returned — the Rust persister
                // callback deducts this identity's
                // `PersistentIdentity.balance`, which the parent
                // view's @Query reflects automatically.
                // Asked again: the withdrawal can learn a newer protocol
                // version, with other rules for the fee.
                paidAddress = address
                submittedPayout = try? walletManager.withdrawalPayout(ofAmount: credits)
                didComplete = true
            case .failure(let error):
                // Rust's class of the error says whether anything was
                // sent; the slot kept the failure when it is an SDK error.
                if let failure = withdrawals.failure(of: fromId) {
                    submitError = .init(title: failure.title, message: failure.message)
                } else {
                    submitError = .init(message: error.localizedDescription)
                }
            }
        }
    }

    /// One withdrawal of `identityId` in its withdrawal slot. `nil` when the
    /// slot refuses it (one runs, or one that may have gone through waits to
    /// be released): `send` is then not called, so nothing is signed.
    ///
    /// The slot keeps a failure that may have been sent (Rust's class
    /// `.maybeSent`, or an SDK error with no class) after the form is gone.
    /// The wallet alone does not stop a second withdrawal: it refuses one
    /// only while the first one's pending operation is open, and that
    /// operation closes by itself once the wallet proves it executed.
    @MainActor
    static func withdrawOnce(
        from identityId: Data,
        send: () async throws -> Void
    ) async -> Result<Void, Error>? {
        let withdrawals = IdentityPaymentSlots.withdrawals
        guard withdrawals.begin(identityId) else { return nil }
        do {
            try await send()
            withdrawals.succeed(identityId)
            return .success(())
        } catch {
            withdrawals.fail(identityId, error: error)
            return .failure(error)
        }
    }

    // MARK: - Helpers

    /// Format a raw credit amount as a `… DASH` string. Mirrors
    /// `TransferCreditsView.formatDash`.
    private static func formatDash(raw: UInt64) -> String {
        let dash = Double(raw) / Double(creditsPerDash)
        let fmt = NumberFormatter()
        fmt.minimumFractionDigits = 0
        fmt.maximumFractionDigits = 8
        fmt.numberStyle = .decimal
        fmt.groupingSeparator = ","
        fmt.decimalSeparator = "."
        return (fmt.string(from: NSNumber(value: dash)) ?? String(format: "%.8f", dash)) + " DASH"
    }
}
