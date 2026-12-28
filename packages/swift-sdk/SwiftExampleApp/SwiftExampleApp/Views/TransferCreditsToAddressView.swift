import SwiftData
import SwiftDashSDK
import SwiftUI

/// Sends credits of `identity` to a Platform address of any type, signed by
/// the wallet that holds the identity.
///
/// Rust reads the address, picks the identity's key and judges the transfer.
/// There is no fee estimate for it in the SDK, so the form shows none.
struct TransferCreditsToAddressView: View {
    let identity: PersistentIdentity

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var transfers = IdentityPaymentSlots.transfersToAddress

    @State private var input = IdentityToAddressTransferInput()
    @State private var isLoadingOwnAddress = false
    /// An error that is not a payment's, such as an invalid identity id.
    @State private var inputError: String?
    @State private var completed: Completed?

    private struct Completed {
        let credits: UInt64
        let recipientText: String
        /// The identity's balance after the transfer, as Rust returned it.
        let remaining: UInt64
    }

    var body: some View {
        NavigationStack {
            Form {
                if let completed {
                    successSection(completed)
                } else {
                    sourceSection
                    recipientSection
                    amountSection
                    submitSection
                }
            }
            .navigationTitle("Transfer to Address")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Close") { dismiss() }
                        .disabled(isSubmitting)
                        .accessibilityIdentifier("transferToAddress.close")
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .onAppear { transfers.clearSettledFailure(of: identity.identityId) }
            .onChange(of: input) { _, _ in
                inputError = nil
                transfers.clearSettledFailure(of: identity.identityId)
            }
        }
    }

    // MARK: - Sections

    private var sourceSection: some View {
        Section("From") {
            LabeledContent("Identity") {
                Text(identity.displayName)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            LabeledContent("Current Balance", value: identity.formattedBalance)
                .accessibilityIdentifier("transferToAddress.balance")
        }
    }

    private var recipientSection: some View {
        Section("Recipient") {
            TextField("Platform address", text: $input.recipientText, axis: .vertical)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.callout.monospaced())
                .disabled(isSubmitting || isLoadingOwnAddress)
                .accessibilityIdentifier("transferToAddress.recipient")
            if input.hasRecipientProblem(on: identity.network) {
                problemText("This is not a Platform address on this network.")
                    .accessibilityIdentifier("transferToAddress.recipientProblem")
            }
            Button("Use this wallet's address") {
                Task { await useOwnAddress() }
            }
            .disabled(isSubmitting || isLoadingOwnAddress || managedWallet == nil)
            .accessibilityIdentifier("transferToAddress.useOwnAddress")
            if let notice = input.ownAddressNotice, input.recipientText.isEmpty {
                problemText(notice)
                    .accessibilityIdentifier("transferToAddress.ownAddressNotice")
            }
        }
    }

    private var amountSection: some View {
        Section {
            HStack {
                TextField("Amount", text: $input.amountText)
                    .keyboardType(.decimalPad)
                    .disabled(isSubmitting)
                    .accessibilityIdentifier("transferToAddress.amount")
                Text("DASH")
                    .foregroundColor(.secondary)
            }
            if let problem = input.amountProblem(balance: identity.balance) {
                problemText(problem.message)
                    .accessibilityIdentifier("transferToAddress.amountProblem")
            }
        } header: {
            Text("Amount")
        } footer: {
            Text("The address receives this amount. The network fee is taken from the identity's balance on top of it.")
        }
    }

    /// A failure shows right above the button, so it is on screen after a tap.
    private var submitSection: some View {
        Section {
            if managedWallet == nil {
                problemText("The wallet that owns this identity isn't loaded.")
            }
            if let failure = transfers.failure(of: identity.identityId) {
                failureRows(failure)
            } else if let inputError {
                problemText(inputError)
                    .accessibilityIdentifier("transferToAddress.failure")
            }
            Button(action: submit) {
                HStack {
                    if isSubmitting { ProgressView() }
                    Text(isSubmitting ? "Sending…" : "Send")
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(!canSubmit)
            .accessibilityIdentifier("transferToAddress.submit")
        }
    }

    @ViewBuilder
    private func failureRows(_ failure: PaymentFailure) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Label(failure.title, systemImage: "exclamationmark.triangle.fill")
                .foregroundColor(failure.holdsSlot ? .orange : .red)
                .font(.headline)
            Text(failure.message)
                .font(.callout)
                .foregroundColor(.secondary)
            if failure.holdsSlot {
                Text("You can close this form to check the balances. Sending stays off until you release it here.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("transferToAddress.failure")
        ReleasePaymentHoldButton(failure: failure) {
            transfers.release(identity.identityId)
        }
    }

    private func successSection(_ completed: Completed) -> some View {
        Section {
            Label("Transfer complete", systemImage: "checkmark.seal.fill")
                .foregroundColor(.green)
                .font(.headline)
                .accessibilityIdentifier("transferToAddress.success")
            LabeledContent("Transferred", value: KeyLimitsFormatting.dash(completed.credits))
            LabeledContent("To") {
                Text(completed.recipientText)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            LabeledContent("Identity balance", value: KeyLimitsFormatting.dash(completed.remaining))
            Button("Done") { dismiss() }
                .accessibilityIdentifier("transferToAddress.done")
        } footer: {
            Text("If the address belongs to this wallet, it shows the credits after the next Platform address sync.")
        }
    }

    private func problemText(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundColor(.red)
    }

    // MARK: - State

    private var managedWallet: ManagedPlatformWallet? {
        identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    private var isSubmitting: Bool { transfers.isRunning(identity.identityId) }

    private var request: IdentityToAddressTransferInput.Request? {
        input.request(on: identity.network, balance: identity.balance)
    }

    private var canSubmit: Bool {
        request != nil && managedWallet != nil && !isLoadingOwnAddress
            && transfers.permitsPayment(from: identity.identityId)
    }

    // MARK: - Actions

    /// Ask Rust for the wallet's own address to receive at, and fill it in.
    private func useOwnAddress() async {
        guard let wallet = managedWallet, !isLoadingOwnAddress else { return }
        isLoadingOwnAddress = true
        defer { isLoadingOwnAddress = false }
        input.useOwnAddress(.asking)
        let offer: Result<ManagedPlatformAddressWallet.P2pqkhAddress, Error>
        do {
            offer = .success(try await wallet.platformAddressWallet().p2pqkhReceiveAddress())
        } catch {
            offer = .failure(error)
        }
        input.useOwnAddress(
            OwnFundingRecipient.resolved(offer: offer, addressesToDerive: nil).map(\.bech32m))
    }

    private func submit() {
        let identityId = identity.identityId
        guard let request, let wallet = managedWallet, transfers.begin(identityId) else { return }
        inputError = nil
        let recipientText = input.recipientText.trimmingCharacters(in: .whitespacesAndNewlines)
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        Task { @MainActor in
            do {
                let remaining = try await wallet.transferCreditsToAddresses(
                    fromIdentityId: identityId,
                    destinations: [
                        PlatformAddressDestinationCredit(
                            destination: PlatformAddressDestination(storageBytes: request.recipient),
                            credits: request.credits
                        )
                    ],
                    signer: signer
                )
                transfers.succeed(identityId)
                completed = Completed(
                    credits: request.credits, recipientText: recipientText, remaining: remaining)
            } catch {
                transfers.fail(identityId, error: error)
                if transfers.failure(of: identityId) == nil {
                    inputError = PlatformRefusalText.describe(error)
                }
            }
        }
    }
}
