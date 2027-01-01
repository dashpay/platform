import SwiftData
import SwiftDashSDK
import SwiftUI

/// Developer screen: sign a Core payment now, then broadcast it or give its
/// coins back (CORE-40), with the outputs a cross-chain deposit asks for
/// (CORE-39). The Send flow signs and broadcasts in one step.
struct SignedPaymentView: View {
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var platformState: AppState
    @Query(sort: \PersistentWallet.createdAt) private var wallets: [PersistentWallet]
    @State private var selectedWalletId: Data?

    private var visibleWallets: [PersistentWallet] {
        wallets.filter { $0.networkRaw == platformState.currentNetwork.rawValue }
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
                    .accessibilityIdentifier("signedPayment.wallet")
                }
                SignedPaymentForm(
                    walletId: walletId,
                    network: platformState.currentNetwork,
                    model: SignedPaymentModel.of(walletId)
                )
                .id(walletId)
            } else {
                Text("There is no wallet on \(platformState.currentNetwork.displayName).")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("signedPayment.noWallet")
            }
        }
        .navigationTitle("Signed Payment")
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct SignedPaymentForm: View {
    let walletId: Data
    let network: Network
    @ObservedObject var model: SignedPaymentModel

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @State private var address = ""
    @State private var amount = ""
    @State private var opReturnText = ""
    @State private var preservesOutputOrder = false
    @State private var sendsChangeToFirstInput = false
    @State private var spendable: UInt64?

    var body: some View {
        paymentSection
        depositSection
        statusSection
    }

    private var request: SignedPaymentRequest? {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty, let duffs = parseTokenAmount(amount, decimals: 8), duffs > 0 else { return nil }
        return SignedPaymentRequest(
            address: address, amountDuffs: duffs, opReturnText: opReturnText,
            preservesOutputOrder: preservesOutputOrder, sendsChangeToFirstInput: sendsChangeToFirstInput)
    }

    private var paymentSection: some View {
        Section {
            TextField("Dash address", text: $address)
                .machineTextEntry()
                .accessibilityIdentifier("signedPayment.address")
            TextField("Amount (DASH)", text: $amount)
                .keyboardType(.decimalPad)
                .accessibilityIdentifier("signedPayment.amount")
            LabeledContent("Spendable", value: spendable.map(Self.dash) ?? "Unknown")
                .accessibilityIdentifier("signedPayment.spendable")
        } header: {
            Text("Payment")
        }
        .onAppear(perform: readBalance)
        .onChange(of: model.work) { _, _ in readBalance() }
    }

    private var depositSection: some View {
        Section {
            PlainTextField(
                placeholder: "OP_RETURN text (optional)", text: $opReturnText,
                accessibilityIdentifier: "signedPayment.opReturn")
            Toggle("Keep the order of the outputs", isOn: $preservesOutputOrder)
                .accessibilityIdentifier("signedPayment.preserveOutputOrder")
            Toggle("Change to the first input's address", isOn: $sendsChangeToFirstInput)
                .accessibilityIdentifier("signedPayment.changeToFirstInput")
            Button("Sign Without Sending", action: build)
                .disabled(!model.canBuild || request == nil)
                .accessibilityIdentifier("signedPayment.build")
        } header: {
            Text("Deposit Options")
        } footer: {
            Text("A cross-chain deposit asks for all three. The OP_RETURN output is sure to follow the payment only with the order kept; otherwise the wallet may sort the outputs.")
        }
    }

    private var statusSection: some View {
        Section {
            HStack {
                Text(model.statusText)
                    .accessibilityIdentifier("signedPayment.status")
                Spacer()
                if model.work != nil { ProgressView() }
            }
            if let payment = model.payment {
                ForEach(SignedPaymentText.lines(payment.request), id: \.self) { Text($0).font(.footnote) }
                    .accessibilityIdentifier("signedPayment.request")
                MasternodeCopyRow(label: "Transaction id", value: payment.txid)
                    .accessibilityIdentifier("signedPayment.txid")
                LabeledContent("Fee", value: Self.dash(payment.feeDuffs))
                    .accessibilityIdentifier("signedPayment.fee")
                MasternodeCopyRow(label: "Signed transaction", value: payment.rawTransaction.toHexString())
                    .accessibilityIdentifier("signedPayment.raw")
            }
            if let errorText = model.errorText {
                Text(errorText)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("signedPayment.error")
            }
            Button(model.stage == .signed ? "Broadcast" : "Broadcast Again") {
                Task { await model.broadcast() }
            }
            .disabled(!model.canBroadcast)
            .accessibilityIdentifier("signedPayment.broadcast")
            Button("Release Coins") { Task { await model.release() } }
                .disabled(!model.canRelease)
                .accessibilityIdentifier("signedPayment.release")
            if let failure = model.failure {
                ReleasePaymentHoldButton(failure: failure) { model.releaseHold() }
            }
        } header: {
            Text("Signed Payment")
        } footer: {
            Text("This is what is sent, whatever the form above holds now. A signed payment is kept until the app closes, which gives its coins back. One that was broadcast or released is used up: the wallet refuses to broadcast it again and sends nothing.")
        }
    }

    private func build() {
        guard let request, let wallet = walletManager.wallet(for: walletId) else { return }
        Keyboard.close()
        let network = network
        Task { await model.build { try await wallet.signPayment(request, network: network) } }
    }

    private func readBalance() {
        spendable = (try? walletManager.wallet(for: walletId)?.balance())?.spendable
    }

    private static func dash(_ duffs: UInt64) -> String { "\(formatTokenAmount(duffs, decimals: 8)) DASH" }
}

/// What a signed payment pays, for the section that broadcasts it.
enum SignedPaymentText {
    static func lines(_ request: SignedPaymentRequest) -> [String] {
        var lines = ["Pays \(formatTokenAmount(request.amountDuffs, decimals: 8)) DASH to \(request.address)"]
        if !request.opReturnText.isEmpty { lines.append("OP_RETURN: \(request.opReturnText)") }
        if request.preservesOutputOrder { lines.append("Keeps the order of the outputs") }
        if request.sendsChangeToFirstInput { lines.append("Change to the first input's address") }
        return lines
    }
}
