// FundFromAssetLockPlatformAddressView.swift
// SwiftExampleApp
//
// Stepped UI for funding a Platform payment address from a Core
// (SPV) wallet balance. Drives the new `ManagedPlatformAddressWallet
// .fundFromAssetLock(...)` end-to-end:
//
//   1. Build an asset-lock tx from the chosen Core BIP44 account.
//   2. Wait for the IS-lock (or fall back to ChainLock on timeout).
//   3. Submit an `AddressFundingFromAssetLockTransition` against the
//      proof to credit the destination platform address.
//   4. Mark the asset lock `Consumed` on success.
//
// It can also pay someone else's Platform address from such a lock
// (`fundFromAssetLockExternal(...)`): the recipient gets the typed amount and
// the rest comes back to this wallet.
//
// In resume mode it finishes a tracked lock instead: a lock that recorded
// who it pays is paid to exactly those recipients. Only when the network can
// no longer credit them, and the user confirmed that they will not be paid, is
// it given back to this wallet.
//
// No private keys cross the FFI boundary on this path — both
// Core-side derivation (inside the wallet's asset-lock manager) and
// the outer state-transition signature route through a local
// `MnemonicResolver`, atomic per call.

import SwiftUI
import SwiftDashSDK
import SwiftData

struct FundFromAssetLockPlatformAddressView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState

    /// Wallet to fund a platform address on. Drives both the picker
    /// scope (Core BIP44 accounts and Platform addresses on this
    /// wallet only) and the managed-wallet lookup at submit time.
    let wallet: PersistentWallet

    /// Optional asset lock to resume from. When non-nil the view
    /// hides the Core-funding-account + amount sections (the asset
    /// lock already exists, those choices were made at original
    /// build time) and routes Submit to
    /// `ManagedPlatformAddressWallet.resumeFundFromAssetLock` instead
    /// of building a fresh lock. The user still picks the recipient
    /// platform address because the lock of a top-up doesn't carry that
    /// information — it's set at ST-submission time. A lock built to pay
    /// someone else recorded its recipients: they are shown instead, and
    /// `resumeFundFromAssetLockToRecordedRecipients` pays them, or
    /// `refundUnpayableExternalFunding` takes the money back when the network
    /// can no longer pay them.
    var resumeFromLock: PersistentAssetLock? = nil

    /// All persisted accounts. Filtered down to the wallet's Core
    /// BIP44 accounts inside `coreAccountOptions` and to its DIP-17
    /// platform-payment accounts inside `platformAccountOptions`.
    @Query private var allAccounts: [PersistentAccount]

    /// All persisted platform addresses. Filtered down to the
    /// chosen platform-payment account inside
    /// `recipientCandidates`.
    @Query private var allPlatformAddresses: [PersistentPlatformAddress]

    // MARK: - Selection state

    @State private var fundingCoreAccountIndex: UInt32? = nil
    @State private var platformAccountIndex: UInt32? = nil
    @State private var selectedRecipientHash: Data? = nil
    /// Which of the wallet's own addresses this funding credits, as Rust
    /// answered for the selected platform account: its P2PQKH receive address
    /// from protocol version 16, one of the P2PKH rows before it.
    @State private var ownRecipient: OwnFundingRecipient<ManagedPlatformAddressWallet.P2pqkhAddress> = .asking
    @State private var isDerivingRecipient = false
    @State private var amountDash: String = "0.001"

    // MARK: - Paying someone else

    /// Whether the new lock pays someone else's address and not this wallet's.
    @State private var paysOther = false
    @State private var otherAddress = ""
    /// What the recipient gets, in DASH of credits.
    @State private var otherAmountDash = ""
    /// The payment the user is asked to confirm: a wrong address cannot be undone.
    @State private var confirmingPayment: ExternalAddressPayment?
    /// A payment that waits for the user because earlier ones to the same address
    /// are unfinished, and the locks of those.
    @State private var paymentBesideEarlier: (payment: ExternalAddressPayment, locks: [String])?
    @State private var isCheckingEarlier = false

    // MARK: - Submit state

    /// Pre-submit error (e.g. KeychainSigner / handle lookup failed
    /// synchronously before the FFI call). In-flight failures land
    /// on the controller's `.failed` phase and are rendered by
    /// `AddressFundFromAssetLockProgressView`'s terminal section instead.
    @State private var submitError: SubmitError? = nil

    /// Controller for the in-flight funding attempt. Non-nil swaps
    /// the form for `AddressFundFromAssetLockProgressView`.
    /// Lifetime-owned by `walletManager.addressFundFromAssetLockCoordinator`
    /// so view dismissal mid-flight doesn't lose the work.
    @State private var activeController: AddressFundFromAssetLockController? = nil

    // MARK: - Resume state

    /// The recipients the resumed lock recorded, read from the wallet.
    @State private var recordedPayees: RecordedPayeesLoad = .loading
    /// Bumped by Retry to read them again.
    @State private var payeesReadAttempt = 0
    /// The user's word that a lock without recorded recipients was not a
    /// payment to someone else. Asked again each time the form opens.
    @State private var confirmedOwn = false
    /// Whether the shown payees can still be paid.
    @State private var payability: PaymentPayability = .checking
    /// Bumped by Retry to ask again.
    @State private var payabilityAttempt = 0
    /// The user's word that the shown payees will not be paid. Asked again
    /// each time the form opens.
    @State private var refundConfirmation: RefundConfirmation? = nil

    /// 1 DASH = 1e8 duffs (Core side). The asset-lock builder takes
    /// duffs; we convert here for display ergonomics only.
    private static let duffsPerDash: UInt64 = 100_000_000

    /// Conservative floor mirroring `CreateIdentityView` — the
    /// platform-side fee strategy `ReduceOutput(remainder_index)`
    /// also pays the on-chain fee out of the remainder, so the
    /// remainder needs to cover at least the asset-lock fee plus the
    /// platform-side fee. 1mDASH (~100k duffs) is well above both.
    private static let minDuffs: UInt64 = 100_000

    var body: some View {
        NavigationStack {
            if let controller = activeController {
                // The progress view observes the controller, which this
                // view's `@State` does not.
                AddressFundFromAssetLockProgressView(
                    controller: controller, onRefusedBeside: { warnAgain(controller, beside: $0) }
                ) {
                    // On successful funding, stamp the recipient hash
                    // onto the matching consumed asset-lock row so the
                    // storage explorer can show which address received
                    // the credits. The PersistentAssetLock row is
                    // written by the persister callback in response to
                    // Rust's changeset — for a top-up Rust doesn't record
                    // the recipient (it's chosen at ST-submit time), so we
                    // back-fill on the Swift side after the FFI returns.
                    backfillRecipientOnConsumedLock(of: controller)
                }
                .toolbar {
                    ToolbarItem(placement: .navigationBarLeading) {
                        LeaveFundingButton(controller: controller) { dismiss() }
                    }
                }
            } else {
                form
            }
        }
    }

    private var form: some View {
        Form {
            if resumeFromLock != nil {
                // Resume mode: the asset lock + amount + Core
                // funding account were all decided at original
                // build time.
                walletSection
                resumeFromAssetLockSection
                if isPaymentToSomeoneElse {
                    recordedPayeesSection
                    payabilitySection
                } else {
                    unrecordedRecipientSection
                    if confirmedOwn {
                        // The user re-picks the recipient since the
                        // lock of a top-up doesn't carry that — it's
                        // set at ST-submit time.
                        platformAccountSection
                        recipientSection
                    }
                }
                if canSubmit {
                    submitSection
                }
            } else {
                Group {
                    walletSection
                    payeeSection
                    coreFundingSection
                    if paysOther { otherRecipientSection }
                    platformAccountSection
                    recipientSection
                    amountSection
                }
                .disabled(isCheckingEarlier)
                earlierPaymentSection
                if canSubmit {
                    submitSection
                }
            }
        }
        .navigationTitle(
            isPaymentToSomeoneElse || paysOther ? "Payment to Someone Else" : "Top Up Platform Address")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .navigationBarLeading) {
                Button("Cancel") { dismiss() }
                    .disabled(isCheckingEarlier)
            }
        }
        // A payment the user confirmed starts when the check is over: until then
        // the form neither closes nor changes.
        .interactiveDismissDisabled(isCheckingEarlier)
        .alert(item: $submitError) { err in
            Alert(
                title: Text(alertTitle),
                message: Text(err.message),
                dismissButton: .default(Text("OK"))
            )
        }
        .onAppear(perform: autoSelectDefaults)
        .task(id: platformAccountIndex) {
            await loadOwnRecipient()
        }
        .task(id: PayeesRead(walletLoaded: isWalletLoaded, attempt: payeesReadAttempt)) {
            await loadRecordedPayees()
        }
        .task(id: PayabilityCheck(payeesShown: recordedPayees.payees != nil, attempt: payabilityAttempt)) {
            await checkPayability()
        }
    }

    private var alertTitle: String {
        if paysOther { return "Could not start the payment" }
        guard isPaymentToSomeoneElse else { return "Could not top up address" }
        return payability == .unpayable ? "Could not take the money back" : "Could not finish the payment"
    }

    // MARK: - Sections

    private var walletSection: some View {
        Section {
            HStack {
                Label("Wallet", systemImage: "wallet.pass")
                Spacer()
                Text(wallet.name ?? hexShort(wallet.walletId))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .foregroundColor(.secondary)
            }
        } header: {
            Text("Source")
        }
    }

    private var payeeSection: some View {
        Section {
            Picker("Pay", selection: $paysOther) {
                Text("My address").tag(false).accessibilityIdentifier("fundExternalAddress.mode.own")
                Text("Someone else's").tag(true).accessibilityIdentifier("fundExternalAddress.mode.other")
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("fundExternalAddress.mode")
        } header: {
            Text("Pay")
        }
    }

    private var payingNetwork: Network { wallet.network ?? platformState.currentNetwork }

    private var otherRecipientSection: some View {
        Section {
            TextField("Platform address", text: $otherAddress, axis: .vertical)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.system(.caption, design: .monospaced))
                .accessibilityIdentifier("fundExternalAddress.address")
            if !otherAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
               PlatformRecipientInput.storageBytesOfFullAddress(from: otherAddress, network: payingNetwork) == nil {
                Text("This is no Platform address on this network.")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("fundExternalAddress.addressProblem")
            }
            HStack {
                TextField("The recipient gets", text: $otherAmountDash)
                    .keyboardType(.decimalPad)
                    .accessibilityIdentifier("fundExternalAddress.amount")
                Text("DASH")
                    .foregroundColor(.secondary)
            }
        } header: {
            Text("Recipient")
        } footer: {
            Text("The recipient gets exactly this amount as Platform credits. Check the address: a payment "
                + "cannot be taken back.")
        }
    }

    /// Shown in place of a payment the wallet may have made already.
    @ViewBuilder
    private var earlierPaymentSection: some View {
        if isCheckingEarlier {
            HStack(spacing: 10) {
                ProgressView()
                Text("Looking for an unfinished payment to this address…")
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("fundExternalAddress.checking")
        } else if paysOther, let waiting = paymentBesideEarlier, waiting.payment == otherPayment {
            Section {
                Label("An earlier payment to this address is unfinished", systemImage: FailureMark.unsettled.icon)
                    .foregroundColor(FailureMark.unsettled.tint)
                    .font(.headline)
                    .accessibilityIdentifier("fundExternalAddress.earlier")
                ForEach(waiting.locks, id: \.self) { lock in
                    Text(lock)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundColor(.secondary)
                        .textSelection(.enabled)
                }
                SecondPaymentRow(
                    coordinator: walletManager.addressFundFromAssetLockCoordinator,
                    walletId: wallet.walletId, recipient: waiting.payment.recipient
                ) {
                    pay(waiting.payment, besideEarlier: waiting.locks)
                }
            } footer: {
                Text("Nothing was sent now. The earlier payment pays this address, or its recipients cannot be read, "
                    + "and it may still go through. Close this form and finish it under Unfinished Payments to "
                    + "Others. Pay a second time only if the recipient is to get both.")
            }
        }
    }

    /// The payment the form describes, nil while it is not complete.
    private var otherPayment: ExternalAddressPayment? {
        ExternalAddressPayment(
            address: otherAddress, amount: otherAmountDash, lock: amountDash, network: payingNetwork)
    }

    /// The reserve Rust keeps for the fee of a payment with its two outputs.
    private var otherFeeReserve: UInt64? {
        try? walletManager.estimateAddressFundingFee(inputCount: 0, outputCount: 2)
    }

    private var otherAmountFooter: String {
        let least = ExternalAddressPayment.leastLock(amount: otherAmountDash, feeReserve: otherFeeReserve)
        return "This much is locked. What the payment and its fee leave comes back as credits to the address "
            + "above." + (least.map { " Lock at least \($0), and some more in case the fee is higher." } ?? "")
    }

    @ViewBuilder
    private var coreFundingSection: some View {
        let options = coreAccountOptions
        Section {
            if options.isEmpty {
                Text("No spendable Core (BIP44 standard) accounts on this wallet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Picker("Core Account", selection: $fundingCoreAccountIndex) {
                    Text("Select…").tag(Optional<UInt32>.none)
                    ForEach(options, id: \.accountIndex) { opt in
                        Text("Account #\(opt.accountIndex) — \(formatDuffs(opt.balanceDuffs))")
                            .tag(Optional(opt.accountIndex))
                    }
                }
            }
        } header: {
            Text("Core Source")
        } footer: {
            Text("The selected Core account's UTXOs are locked into an asset lock; the locked DASH becomes Platform credits on the destination address.")
        }
    }

    @ViewBuilder
    private var platformAccountSection: some View {
        let options = platformAccountOptions
        Section {
            if options.isEmpty {
                Text("No DIP-17 Platform Payment accounts on this wallet yet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Picker("Platform Account", selection: $platformAccountIndex) {
                    Text("Select…").tag(Optional<UInt32>.none)
                    ForEach(options, id: \.accountIndex) { opt in
                        Text("Account #\(opt.accountIndex) — \(formatCredits(opt.totalCredits))")
                            .tag(Optional(opt.accountIndex))
                    }
                }
                .onChange(of: platformAccountIndex) { _, _ in
                    selectedRecipientHash = nil
                    ownRecipient = .asking
                    autoSelectRecipient()
                }
            }
        } header: {
            Text(paysOther ? "Change Account" : "Destination Account")
        } footer: {
            Text(paysOther
                ? "Platform Payment account of this wallet that gets the rest."
                : "Platform Payment account that owns the destination address. Picker shows current credit balance.")
        }
    }

    @ViewBuilder
    private var recipientSection: some View {
        Section {
            switch ownRecipient {
            case .asking:
                HStack {
                    ProgressView()
                    Text("Asking the wallet which address to fund…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .postQuantum(let address):
                VStack(alignment: .leading, spacing: 4) {
                    Label("Post-quantum address", systemImage: "lock.shield")
                    Text(address.bech32m)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundColor(.secondary)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("fundPlatformAddress.postQuantumRecipient")
                }
            case .classical:
                let options = recipientCandidates
                if options.isEmpty {
                    Text("No unused addresses available on this platform account. Sync first.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                } else {
                    Picker("Recipient", selection: $selectedRecipientHash) {
                        Text("Select…").tag(Optional<Data>.none)
                        ForEach(options, id: \.addressHash) { row in
                            Text("Addr #\(row.addressIndex) — \(row.address.prefix(12))…")
                                .tag(Optional(row.addressHash))
                        }
                    }
                }
            case .unavailable(let message, let canDerive):
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("fundPlatformAddress.recipientError")
                if canDerive {
                    Button(isDerivingRecipient ? "Deriving…" : "Derive post-quantum addresses") {
                        Task { await deriveOwnRecipient() }
                    }
                    .disabled(isDerivingRecipient)
                    .accessibilityIdentifier("fundPlatformAddress.deriveRecipient")
                }
                Button("Ask again") {
                    Task { await loadOwnRecipient() }
                }
                .disabled(isDerivingRecipient)
                .accessibilityIdentifier("fundPlatformAddress.retryRecipient")
            }
        } header: {
            Text(paysOther ? "Change Address (this wallet's)" : "Destination Address")
        } footer: {
            switch ownRecipient {
            case .postQuantum:
                Text("The wallet's next unused post-quantum address on the selected platform account. From protocol version 16 only post-quantum addresses can be credited. Transfer, Withdraw, Send, identity registration and top-up, and shielding spend from them; see Post-Quantum Addresses for the balance.")
            case .classical:
                Text("Defaults to the lowest-index unused address on the selected platform account.")
            case .asking, .unavailable:
                Text("The wallet decides which of its addresses the network credits.")
            }
        }
    }

    @ViewBuilder
    private var amountSection: some View {
        Section {
            HStack {
                TextField("Amount", text: $amountDash)
                    .keyboardType(.decimalPad)
                    .textFieldStyle(.roundedBorder)
                    .disabled(activeController != nil)
                    .accessibilityIdentifier(
                        paysOther ? "fundExternalAddress.lock" : "fundPlatformAddress.amount")
                Text("DASH")
                    .foregroundColor(.secondary)
            }
        } header: {
            Text(paysOther ? "Lock in Total" : "Amount")
        } footer: {
            if paysOther {
                Text(otherAmountFooter)
            } else if let amount = parsedDuffs {
                Text("\(formatDuffs(amount)) duffs will be locked. Minimum: \(formatDuffs(Self.minDuffs)).")
            } else {
                Text("Minimum: \(formatDuffs(Self.minDuffs)) duffs.")
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                if paysOther {
                    Keyboard.close()
                    confirmingPayment = otherPayment
                } else {
                    submit()
                }
            } label: {
                HStack {
                    Text(submitTitle)
                    Spacer()
                }
                .foregroundColor(.white)
            }
            .frame(maxWidth: .infinity)
            .listRowBackground(Color.accentColor)
            .accessibilityIdentifier(paysOther ? "fundExternalAddress.submit" : "fundPlatformAddress.submit")
            .confirmationDialog(
                confirmingPayment.map(confirmationText) ?? "",
                isPresented: Binding(
                    get: { confirmingPayment != nil },
                    set: { if !$0 { confirmingPayment = nil } }),
                titleVisibility: .visible,
                presenting: confirmingPayment
            ) { payment in
                Button("Pay") { pay(payment, besideEarlier: []) }
                    .accessibilityIdentifier("fundExternalAddress.confirm")
            }
        }
    }

    private func confirmationText(_ payment: ExternalAddressPayment) -> String {
        "Pay \(formatCreditsAsDash(payment.credits)) to "
            + addressText(PlatformAddressDestination(storageBytes: payment.recipient))
            + "? It cannot be taken back."
    }

    /// Read-only summary of the asset lock the user is resuming.
    /// Replaces both `coreFundingSection` (the lock already exists
    /// against a specific account) and `amountSection` (the locked
    /// amount is whatever the original build chose).
    @ViewBuilder
    private var resumeFromAssetLockSection: some View {
        if let lock = resumeFromLock {
            Section {
                HStack {
                    Label("Asset Lock", systemImage: "lock.fill")
                    Spacer()
                    Text(lock.shortOutPointDisplay)
                        .font(.system(.body, design: .monospaced))
                        .foregroundColor(.secondary)
                }
                HStack {
                    Label("Amount Locked", systemImage: "dollarsign.circle")
                    Spacer()
                    Text(formatDuffs(UInt64(bitPattern: Int64(lock.amountDuffs))))
                        .foregroundColor(.secondary)
                }
                HStack {
                    Label("Status", systemImage: "info.circle")
                    Spacer()
                    Text(lock.statusLabel)
                        .foregroundColor(.secondary)
                }
            } header: {
                Text("Resuming")
            } footer: {
                Text(PersistentAssetLock.resumeExplanation(statusRaw: lock.statusRaw))
            }
        }
    }

    /// Who a payment to someone else pays, before the user confirms it: each
    /// full address with its exact credits, so they can be compared with the
    /// original request.
    private var recordedPayeesSection: some View {
        Section {
            switch recordedPayees {
            case .loading:
                HStack {
                    ProgressView()
                    Text("Reading the recipients this lock recorded…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .loaded(let payees):
                ForEach(Array(payees.enumerated()), id: \.offset) { _, payee in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(addressText(payee.destination))
                            .font(.system(.caption, design: .monospaced))
                            .textSelection(.enabled)
                        Text(payee.credits.map { "\($0) credits (≈ \(formatCredits($0)))" }
                            ?? (payability == .unpayable
                                ? "The rest, to this address of this wallet"
                                : "The rest, back to this wallet"))
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .textSelection(.enabled)
                    }
                }
            case .failed(let message):
                Label("Could not read the recipients: \(message)", systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("fundPlatformAddress.payeesError")
                Button("Retry") {
                    recordedPayees = .loading
                    payeesReadAttempt += 1
                }
                .accessibilityIdentifier("fundPlatformAddress.retryPayees")
            }
        } header: {
            Text(payability == .unpayable ? "Recipients Who Will Not Be Paid" : "Recipients")
        } footer: {
            Text(payability == .unpayable
                ? "This lock was built to pay someone else. None of these addresses receives anything from it."
                : "This lock was built to pay someone else. Finishing it pays exactly these recipients.")
        }
    }

    /// Shown only when the payment can no longer be made, or that could not be
    /// checked.
    @ViewBuilder
    private var payabilitySection: some View {
        switch payability {
        case .checking, .payable:
            EmptyView()
        case .checkFailed(let message):
            Section {
                Label(
                    "Could not check whether this payment can still be made: \(message)",
                    systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("fundPlatformAddress.payabilityError")
                Button("Check Again") {
                    payability = .checking
                    payabilityAttempt += 1
                }
                .accessibilityIdentifier("fundPlatformAddress.retryPayability")
            } footer: {
                Text("You can still try to finish it. If the network no longer credits a recorded address, the payment will be refused.")
            }
        case .unpayable:
            Section {
                Toggle("I understand that these recipients will not be paid", isOn: refundConfirmed)
                    .accessibilityIdentifier("fundPlatformAddress.confirmRefund")
            } header: {
                Text("This Payment Can No Longer Be Made")
            } footer: {
                Text("The network no longer credits one or more of these addresses, and this lock can pay nobody else. You can take the locked money back: all of it, less the network fee, goes to a post-quantum address of this wallet. To pay these recipients, ask them for a new address.")
            }
        }
    }

    /// Turning the switch on keeps the payees that are on screen now.
    private var refundConfirmed: Binding<Bool> {
        Binding(
            get: { refundConfirmation != nil },
            set: { isOn in
                guard isOn, let lock = resumeFromLock, let payees = recordedPayees.payees else {
                    refundConfirmation = nil
                    return
                }
                refundConfirmation = RefundConfirmation(lock: lock.outPointHex, payees: payees)
            }
        )
    }

    /// A lock that does not say who it pays. Nothing is credited to this
    /// wallet until the user confirms it was not someone else's payment.
    private var unrecordedRecipientSection: some View {
        Section {
            Toggle("This was not a payment to someone else", isOn: $confirmedOwn)
                .accessibilityIdentifier("fundPlatformAddress.confirmOwn")
        } header: {
            Text("Recipient Not Recorded")
        } footer: {
            Text("The lock does not say who it pays, as every top-up of your own address. Resuming credits all of it to this wallet, so a payment to someone else could then no longer be finished.")
        }
    }

    // MARK: - Derived

    private struct CoreAccountOption {
        let accountIndex: UInt32
        let balanceDuffs: UInt64
    }

    private struct PlatformAccountOption {
        let accountIndex: UInt32
        let totalCredits: UInt64
    }

    private var coreAccountOptions: [CoreAccountOption] {
        // Surface Core BIP44 standard accounts with spendable
        // balance only. The compound filter
        // `typeTag == 0 && standardTag == 0` matches BIP44
        // (Standard, BIP44-tagged) — `standardTag` alone would
        // include PlatformPayment / CoinJoin / Identity* accounts
        // because those leave `standardTag` at its `0` default,
        // surfacing duplicate "Account #0" rows.
        //
        // Balance reads from the live FFI (`accountBalances(for:)`)
        // not `PersistentAccount.balanceConfirmed` — the SwiftData
        // field is populated by the persister callback and lags
        // the in-memory Rust state, so a freshly-synced wallet
        // would show zero here even with spendable Core funds.
        //
        // Zero-balance accounts are excluded so the picker can't
        // present a submit path that's guaranteed to fail at the
        // Rust-side UTXO selection stage.
        walletManager.accountBalances(for: wallet.walletId)
            .filter { $0.typeTag == 0 && $0.standardTag == 0 && $0.confirmed > 0 }
            .sorted { $0.index < $1.index }
            .map {
                CoreAccountOption(
                    accountIndex: $0.index,
                    balanceDuffs: $0.confirmed
                )
            }
    }

    /// Confirmed balance of the currently-selected Core funding
    /// account, or `0` if no account is selected. Used by
    /// `canSubmit` to gate submission on `balance >= parsedDuffs`.
    private var selectedCoreAccountBalanceDuffs: UInt64 {
        guard let idx = fundingCoreAccountIndex else { return 0 }
        return coreAccountOptions.first(where: { $0.accountIndex == idx })?.balanceDuffs ?? 0
    }

    private var platformAccountOptions: [PlatformAccountOption] {
        // DIP-17 platform payment accounts. `accountType == 14` is
        // the PlatformPayment discriminant on PersistentAccount.
        let accounts = allAccounts
            .filter { $0.wallet.walletId == wallet.walletId }
            .filter { $0.accountType == 14 }
            .sorted { $0.accountIndex < $1.accountIndex }
        return accounts.map { acct in
            let total = allPlatformAddresses
                .filter {
                    $0.walletId == wallet.walletId && $0.accountIndex == acct.accountIndex
                }
                .reduce(into: UInt64(0)) { acc, addr in acc &+= addr.balance }
            return PlatformAccountOption(accountIndex: acct.accountIndex, totalCredits: total)
        }
    }

    private var recipientCandidates: [PersistentPlatformAddress] {
        guard let acctIdx = platformAccountIndex else { return [] }
        return allPlatformAddresses
            .filter { $0.walletId == wallet.walletId && $0.accountIndex == acctIdx && !$0.isUsed && $0.balance == 0 }
            .sorted { $0.addressIndex < $1.addressIndex }
    }

    private var parsedDuffs: UInt64? {
        let raw = amountDash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let dash = Double(raw), dash > 0 else { return nil }
        let duffsDouble = dash * Double(Self.duffsPerDash)
        guard duffsDouble.isFinite, duffsDouble <= Double(UInt64.max) else { return nil }
        return UInt64(duffsDouble.rounded(.toNearestOrAwayFromZero))
    }

    /// The address this funding credits: its hash and storage type byte, by
    /// which the app tracks the funding, and the destination handed to Rust.
    private struct ResolvedRecipient {
        let hash: Data
        let type: UInt8
        let destination: PlatformAddressDestination
        let isPostQuantum: Bool
    }

    private var resolvedRecipient: ResolvedRecipient? {
        switch ownRecipient {
        case .asking, .unavailable:
            return nil
        case .postQuantum(let address):
            // The type byte is read off the storage bytes Rust wrote, not
            // restated here.
            guard let type = address.destination.storageBytes.first else { return nil }
            return ResolvedRecipient(
                hash: address.hash, type: type, destination: address.destination,
                isPostQuantum: true)
        case .classical:
            guard let hash = selectedRecipientHash,
                let row = recipientCandidates.first(where: { $0.addressHash == hash })
            else { return nil }
            return ResolvedRecipient(
                hash: row.addressHash,
                type: row.addressType,
                destination: PlatformAddressDestination(
                    storageBytes: Data([row.addressType]) + row.addressHash),
                isPostQuantum: false)
        }
    }

    /// Whether the form resumes a lock that was built to pay someone else.
    private var isPaymentToSomeoneElse: Bool {
        resumeFromLock?.paysSomeoneElse ?? false
    }

    private var isWalletLoaded: Bool {
        walletManager.wallet(for: wallet.walletId) != nil
    }

    /// What the button resumes, `nil` while the form is not ready for it. The
    /// lock + amount + funding account are fixed by the original build.
    private var resumeAction: PlatformAddressLockResume? {
        guard let lock = resumeFromLock else { return nil }
        return PlatformAddressLockResume(
            lock: lock.outPointHex,
            recordsPayees: isPaymentToSomeoneElse,
            payees: recordedPayees,
            payability: payability,
            refundConfirmation: refundConfirmation,
            confirmedOwn: confirmedOwn,
            hasOwnRecipient: platformAccountIndex != nil && resolvedRecipient != nil
        )
    }

    private var submitTitle: String {
        if paysOther { return "Pay" }
        if resumeFromLock == nil { return "Top Up" }
        switch resumeAction {
        case .takeBack: return "Take the Money Back"
        case .payRecordedPayees: return "Finish Payment"
        case .creditOwnAddress, nil: return "Resume Top Up"
        }
    }

    private var canSubmit: Bool {
        if resumeFromLock != nil {
            return resumeAction != nil && activeController == nil
        }
        if paysOther {
            guard let payment = otherPayment, !isCheckingEarlier,
                  !payment.isLockTooSmall(feeReserve: otherFeeReserve) else { return false }
            return fundingCoreAccountIndex != nil
                && platformAccountIndex != nil
                && resolvedRecipient != nil
                && selectedCoreAccountBalanceDuffs >= payment.lockDuffs
                && activeController == nil
        }
        let amount = parsedDuffs ?? 0
        return fundingCoreAccountIndex != nil
            && platformAccountIndex != nil
            && resolvedRecipient != nil
            && amount >= Self.minDuffs
            && selectedCoreAccountBalanceDuffs >= amount
            && activeController == nil
    }

    // MARK: - Actions

    private func autoSelectDefaults() {
        if fundingCoreAccountIndex == nil {
            fundingCoreAccountIndex = coreAccountOptions
                .first { $0.balanceDuffs > 0 }?.accountIndex
                ?? coreAccountOptions.first?.accountIndex
        }
        if platformAccountIndex == nil {
            platformAccountIndex = platformAccountOptions.first?.accountIndex
        }
        autoSelectRecipient()
    }

    private func autoSelectRecipient() {
        if ownRecipient == .classical, selectedRecipientHash == nil {
            selectedRecipientHash = recipientCandidates.first?.addressHash
        }
    }

    private func ownAddressWallet() throws -> ManagedPlatformAddressWallet {
        try Self.addressWallet(of: wallet.walletId, in: walletManager)
    }

    private static func addressWallet(
        of walletId: Data, in walletManager: PlatformWalletManager?
    ) throws -> ManagedPlatformAddressWallet {
        guard let managedHolder = walletManager?.wallet(for: walletId) else {
            throw PlatformWalletError.walletOperation("Wallet handle not found in the wallet manager.")
        }
        return try managedHolder.platformAddressWallet()
    }

    /// When to read the recorded recipients again: once the wallet is loaded,
    /// which can be after the form opened, and on Retry.
    private struct PayeesRead: Equatable {
        let walletLoaded: Bool
        let attempt: Int
    }

    private func loadRecordedPayees() async {
        guard let lock = resumeFromLock, isPaymentToSomeoneElse,
              let managed = walletManager.wallet(for: wallet.walletId) else { return }
        guard let outPoint = parseOutPoint(lock.outPointHex) else {
            recordedPayees = .failed("Could not parse asset lock outpoint: \(lock.outPointHex)")
            return
        }
        // The read waits for the wallet's state, so it runs off the main actor.
        let read = await Task.detached(priority: .userInitiated) {
            Result {
                try managed.assetLockPlatformAddressRecipients(txid: outPoint.txid, vout: outPoint.vout)
            }
        }.value
        guard !Task.isCancelled else { return }
        recordedPayees = RecordedPayeesLoad(read)
    }

    /// When to ask whether the payees can still be paid: once they are on
    /// screen, and on Check Again.
    private struct PayabilityCheck: Equatable {
        let payeesShown: Bool
        let attempt: Int
    }

    private func checkPayability() async {
        guard let lock = resumeFromLock, recordedPayees.payees != nil,
              let outPoint = parseOutPoint(lock.outPointHex) else { return }
        let isUnpayable: Result<Bool, Error>
        do {
            isUnpayable = .success(try await ownAddressWallet().externalFundingIsUnpayable(
                outPointTxid: outPoint.txid, outPointVout: outPoint.vout))
        } catch {
            isUnpayable = .failure(error)
        }
        guard !Task.isCancelled else { return }
        payability = PaymentPayability(isUnpayable)
        if case .checkFailed = payability,
           let lock = AssetLockBuiltOutPoint.resuming(txid: outPoint.txid, vout: outPoint.vout),
           let refund = walletManager.addressFundFromAssetLockCoordinator
               .refundToTryAgain(walletId: wallet.walletId, of: lock) {
            activeController = refund
        }
    }

    /// Ask Rust which of the wallet's own addresses to fund on the selected
    /// platform account. It may ask the network for its protocol version.
    private func loadOwnRecipient() async {
        // A payment to someone else credits no address picked here.
        guard !isPaymentToSomeoneElse else { return }
        guard let accountIndex = platformAccountIndex else {
            ownRecipient = .asking
            return
        }
        ownRecipient = .asking
        let offer: Result<ManagedPlatformAddressWallet.P2pqkhAddress, Error>
        var addressesToDerive: UInt64?
        do {
            offer = .success(
                try await ownAddressWallet().p2pqkhReceiveAddress(accountIndex: accountIndex))
        } catch {
            offer = .failure(error)
        }
        if case .unavailable = OwnFundingRecipient.resolved(offer: offer, addressesToDerive: nil) {
            addressesToDerive = try? await ownAddressWallet().p2pqkhAddressesToDerive()
        }
        guard !Task.isCancelled, platformAccountIndex == accountIndex else { return }
        ownRecipient = OwnFundingRecipient.resolved(
            offer: offer, addressesToDerive: addressesToDerive)
        autoSelectRecipient()
    }

    /// Have Rust derive the wallet's missing post-quantum addresses (it reads
    /// the mnemonic from the Keychain for the call), then ask again.
    private func deriveOwnRecipient() async {
        guard !isDerivingRecipient else { return }
        isDerivingRecipient = true
        defer { isDerivingRecipient = false }
        do {
            _ = try await ownAddressWallet().deriveP2pqkhAddresses()
        } catch {
            submitError = SubmitError(
                message: "Couldn't derive post-quantum addresses: \(error.localizedDescription)")
        }
        await loadOwnRecipient()
    }

    private func submit() {
        Keyboard.close()
        // A rebuild counts this funding before it stops SPV, so neither a
        // fresh nor a resumed funding may start once it has reserved its
        // slot: it would wait for a ChainLock that never comes.
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            submitError = SubmitError(message: refusal)
            return
        }
        if let lock = resumeFromLock {
            switch resumeAction {
            case .payRecordedPayees:
                payRecordedPayees(of: lock)
                return
            case .takeBack(let confirmed):
                takeBack(lock, confirmed: confirmed)
                return
            case .creditOwnAddress:
                break
            case nil:
                submitError = SubmitError(
                    message: "This lock is not ready to resume. Check its recipient and try again.")
                return
            }
        }
        guard let platformAcct = platformAccountIndex else { return }
        // Recipient resolution can race with SwiftData: between the
        // user tapping Fund Address and this body running, the
        // selected address may have flipped to `isUsed = true` (a
        // concurrent flow consumed it). Surface that as a fail-fast
        // error so the button isn't dead on tap.
        guard let recipient = resolvedRecipient else {
            submitError = SubmitError(
                message: "The selected recipient address is no longer available (it may have been used by another funding). Pick a fresh address and try again."
            )
            return
        }

        let addressWallet: ManagedPlatformAddressWallet
        do {
            addressWallet = try ownAddressWallet()
        } catch {
            submitError = SubmitError(message: "Couldn't acquire platform-address wallet: \(error.localizedDescription)")
            return
        }
        let signer = KeychainSigner(modelContainer: modelContext.container, network: wallet.network ?? platformState.currentNetwork)
        let walletId = wallet.walletId
        let recipientHash = recipient.hash
        let recipientType = recipient.type
        // The typed calls fund an address of either kind. Rust refuses a
        // type the network does not credit before any DASH is locked for a
        // fresh funding.
        let destinations = [
            PlatformAddressDestinationFunding(destination: recipient.destination, credits: nil)
        ]
        // The changeset a funding returns lists P2PKH addresses only, so the
        // new balance of a post-quantum recipient is read from the wallet,
        // which has recorded it by the time the call returns. The funding
        // has gone through by then: a read that fails shows no balance and
        // never turns the result into a failure.
        let recipientIsPostQuantum = recipient.isPostQuantum
        let newBalance: ([ManagedPlatformAddressWallet.UpdatedBalance]) -> UInt64? = { updates in
            guard recipientIsPostQuantum else {
                return updates.first(where: { $0.hash == recipientHash })?.balance
            }
            return (try? addressWallet.p2pqkhAddresses())?
                .first(where: { $0.address.hash == recipientHash })?.funds?.balance
        }

        // FFI closure — captured into the coordinator so the same
        // controller-lifetime guarantees apply to both fresh and
        // resume flows. Returning the proof-attested credit
        // balance of the recipient so the terminal section can
        // surface a meaningful number.
        let body: () async throws -> UInt64?
        var resuming: AssetLockBuiltOutPoint?
        // Ties a fresh lock's row to this attempt, whatever its outcome.
        let builtLock = BuiltOutPointRecorder()
        if let lock = resumeFromLock {
            // Resume path: outpoint is decoded from the persisted
            // `outPointHex` (canonical `<txid display hex>:<vout>`
            // shape produced by `PersistentAssetLock.encodeOutPoint`).
            guard let parsed = parseOutPoint(lock.outPointHex) else {
                submitError = SubmitError(
                    message: "Could not parse asset lock outpoint: \(lock.outPointHex)"
                )
                return
            }
            resuming = .resuming(txid: parsed.txid, vout: parsed.vout)
            body = {
                let updates = try await addressWallet.resumeFundFromAssetLock(
                    outPointTxid: parsed.txid,
                    outPointVout: parsed.vout,
                    platformAccountIndex: platformAcct,
                    destinations: destinations,
                    signer: signer
                )
                return newBalance(updates)
            }
        } else {
            // Fresh build path: needs the funding account + amount
            // gates that the resume path skips.
            guard
                let fundingAccountIndex = fundingCoreAccountIndex,
                let duffs = parsedDuffs
            else { return }
            body = {
                let updates = try await addressWallet.fundFromAssetLock(
                    amountDuffs: duffs,
                    fundingAccountIndex: fundingAccountIndex,
                    platformAccountIndex: platformAcct,
                    destinations: destinations,
                    signer: signer,
                    onAssetLockBuilt: { builtLock.record($0.outPointHex) }
                )
                return newBalance(updates)
            }
        }

        // Capture the set of currently-Consumed address-funding
        // outpoints on this wallet BEFORE the FFI fires. The
        // post-success back-fill uses the set-difference against
        // the new state to deterministically match this funding's
        // consumed lock — even when two concurrent fundings on the
        // same wallet land in close succession (the previous
        // newest-`updatedAt` heuristic mis-stamped in that race).
        let preSubmitOutpoints = capturePreSubmitConsumedOutpoints()

        // Single-flight gate via the coordinator. The same slot
        // re-presents the existing controller on a duplicate tap
        // so two FFI calls never race for the same asset lock.
        let coordinator = walletManager.addressFundFromAssetLockCoordinator
        let controller = coordinator.startFunding(
            walletId: walletId,
            destination: .ownAddress(
                platformAccountIndex: platformAcct, hash: recipientHash, type: recipientType),
            resuming: resuming,
            preSubmitConsumedOutpoints: preSubmitOutpoints,
            builtLock: builtLock,
            body: body
        )

        // Stash the controller; setting it flips the body to the
        // progress section in place of the form. The controller's
        // canonical lifetime owner is the coordinator — if the user
        // dismisses the sheet mid-flight, the same controller is
        // reachable via the "Pending Platform Top Ups" section on
        // the wallet detail screen.
        activeController = controller
    }

    /// Pay someone else from a new lock. The lock records whom it pays before it
    /// is sent, so an interrupted payment is finished from Unfinished Payments
    /// to Others and pays nobody else. `besideEarlier` are the unfinished payments
    /// to the address that the user was shown and pays beside.
    private func pay(_ payment: ExternalAddressPayment, besideEarlier shown: [String]) {
        guard !isCheckingEarlier, activeController == nil else { return }
        isCheckingEarlier = true
        Task {
            defer { isCheckingEarlier = false }
            let earlier: [String]
            do {
                earlier = try await unfinishedPayments(to: payment.recipient)
            } catch {
                submitError = SubmitError(
                    message: "Nothing was sent. Whether an earlier payment to this address is unfinished could not "
                        + "be checked: \(error.localizedDescription)")
                return
            }
            guard Set(earlier).isSubset(of: shown) else {
                paymentBesideEarlier = (payment, earlier)
                return
            }
            // Kept while it runs: Rust may still name another lock (`warnAgain`).
            paymentBesideEarlier = shown.isEmpty ? nil : (payment, shown)
            startPayment(payment, besideEarlier: shown)
        }
    }

    /// Back to the form and its warning after Rust refused the payment beside
    /// `locks`: the user was not shown one of them, or agreed to one that could
    /// not be acknowledged. Nothing was sent.
    private func warnAgain(_ controller: AddressFundFromAssetLockController, beside locks: [String]) {
        guard controller.destination.isSomeoneElse, let payment = otherPayment else { return }
        let shown = paymentBesideEarlier?.locks ?? []
        paymentBesideEarlier = (payment, shown + locks.filter { !shown.contains($0) })
        walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
        activeController = nil
    }

    /// The wallet's unfinished locks that pay `recipient`, from the stored rows,
    /// which outlive the app, and the payees the wallet recorded for each.
    private func unfinishedPayments(to recipient: Data) async throws -> [String] {
        let walletId = wallet.walletId
        let rows = try modelContext.fetch(FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate { $0.walletId == walletId && $0.fundingTypeRaw == 4 }))
        let locks = rows
            .filter { $0.paysSomeoneElse && PendingPlatformFundFromAssetLocksList.isResumableTopUp($0) }
            .map(\.outPointHex)
        guard !locks.isEmpty else { return [] }
        guard let managed = walletManager.wallet(for: walletId) else {
            throw PlatformWalletError.walletOperation("The wallet is not loaded.")
        }
        // The read waits for the wallet's state, so it runs off the main actor.
        return await Task.detached(priority: .userInitiated) {
            UnfinishedExternalPayments.paying(recipient, among: locks) { lock in
                guard let outPoint = AssetLockBuiltOutPoint(outPointHex: lock) else { return nil }
                return try managed.assetLockPlatformAddressRecipients(txid: outPoint.txid, vout: outPoint.vout)
            }
        }.value
    }

    private func startPayment(_ payment: ExternalAddressPayment, besideEarlier shown: [String]) {
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            submitError = SubmitError(message: refusal)
            return
        }
        guard let fundingAccountIndex = fundingCoreAccountIndex, let platformAccountIndex,
              let change = resolvedRecipient else {
            submitError = SubmitError(
                message: "The address for the change is no longer available. Pick another one and try again.")
            return
        }
        let addressWallet: ManagedPlatformAddressWallet
        do {
            addressWallet = try ownAddressWallet()
        } catch {
            submitError = SubmitError(message: "Couldn't acquire platform-address wallet: \(error.localizedDescription)")
            return
        }
        guard let managed = walletManager.wallet(for: wallet.walletId) else {
            submitError = SubmitError(message: "The wallet is not loaded.")
            return
        }
        let signer = KeychainSigner(modelContainer: modelContext.container, network: payingNetwork)
        let destinations = payment.destinations(change: change.destination)
        let builtLock = BuiltOutPointRecorder()
        activeController = walletManager.addressFundFromAssetLockCoordinator.startFunding(
            walletId: wallet.walletId,
            destination: .someoneElse(address: payment.recipient),
            builtLock: builtLock
        ) {
            try await UnfinishedExternalPayments.pay(
                beside: shown, acknowledge: managed.acknowledgeUnfinishedAssetLock(outPoint:)
            ) {
                _ = try await addressWallet.fundFromAssetLockExternal(
                    amountDuffs: payment.lockDuffs,
                    fundingAccountIndex: fundingAccountIndex,
                    platformAccountIndex: platformAccountIndex,
                    destinations: destinations,
                    signer: signer,
                    onAssetLockBuilt: { builtLock.record($0.outPointHex) })
            }
            // The result lists this wallet's change, not what the recipient got.
            return nil
        }
    }

    /// The lock as the coordinator names it, `nil` after telling the user that
    /// it cannot be read.
    private func outPoint(of lock: PersistentAssetLock) -> AssetLockBuiltOutPoint? {
        guard let parsed = parseOutPoint(lock.outPointHex),
              let outPoint = AssetLockBuiltOutPoint.resuming(txid: parsed.txid, vout: parsed.vout) else {
            submitError = SubmitError(message: "Could not parse asset lock outpoint: \(lock.outPointHex)")
            return nil
        }
        return outPoint
    }

    /// Take back a payment the network can no longer make. `confirmed` are the
    /// payees the user confirmed will not be paid.
    private func takeBack(_ lock: PersistentAssetLock, confirmed: [PlatformAddressDestinationFunding]) {
        guard let outPoint = outPoint(of: lock) else { return }
        let signer = KeychainSigner(
            modelContainer: modelContext.container, network: wallet.network ?? platformState.currentNetwork)
        let walletId = wallet.walletId
        // Weak: the manager holds the coordinator, which keeps this call for a
        // second try.
        activeController = walletManager.addressFundFromAssetLockCoordinator.startRefund(
            walletId: walletId, of: outPoint
        ) { [weak walletManager] in
            try await UnpayablePaymentRefund.run(
                findWallet: { try Self.addressWallet(of: walletId, in: walletManager) },
                deriveAddresses: { _ = try await $0.deriveP2pqkhAddresses() },
                refund: {
                    try await $0.refundUnpayableExternalFunding(
                        outPointTxid: outPoint.txid, outPointVout: outPoint.vout,
                        confirmedRecipients: confirmed, signer: signer)
                })
        }
    }

    /// Finish a payment to someone else: Rust pays exactly the recipients the
    /// lock recorded, so no account or address of this wallet is involved.
    private func payRecordedPayees(of lock: PersistentAssetLock) {
        guard let outPoint = outPoint(of: lock) else { return }
        let addressWallet: ManagedPlatformAddressWallet
        do {
            addressWallet = try ownAddressWallet()
        } catch {
            submitError = SubmitError(message: "Couldn't acquire platform-address wallet: \(error.localizedDescription)")
            return
        }
        let signer = KeychainSigner(
            modelContainer: modelContext.container, network: wallet.network ?? platformState.currentNetwork)
        activeController = walletManager.addressFundFromAssetLockCoordinator.startFunding(
            walletId: wallet.walletId,
            destination: .recordedPayees(of: outPoint),
            resuming: outPoint
        ) {
            try await addressWallet.resumeFundFromAssetLockToRecordedRecipients(
                outPointTxid: outPoint.txid, outPointVout: outPoint.vout, signer: signer)
            // The result lists this wallet's own change, not what the payees
            // received.
            return nil
        }
    }

    /// Snapshot every outpoint currently marked Consumed for this
    /// wallet's address-funding asset locks. Used by the post-
    /// success back-fill to compute the "new since submission"
    /// delta. Pure read; no writes.
    private func capturePreSubmitConsumedOutpoints() -> Set<String> {
        let walletId = wallet.walletId
        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate<PersistentAssetLock> { entry in
                entry.walletId == walletId
                    && entry.fundingTypeRaw == 4
                    && entry.statusRaw == 4
            }
        )
        let rows = (try? modelContext.fetch(descriptor)) ?? []
        return Set(rows.map { $0.outPointHex })
    }

    /// Parse `<txid display hex>:<vout>` back into (32-byte raw
    /// little-endian txid, vout). Inverse of
    /// `PersistentAssetLock.encodeOutPoint(rawBytes:)`'s display
    /// formatting. Returns `nil` on any malformed input.
    private func parseOutPoint(_ hex: String) -> (txid: Data, vout: UInt32)? {
        let parts = hex.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        let txidDisplay = String(parts[0])
        guard let vout = UInt32(parts[1]) else { return nil }
        // The display hex is reverse-of-wire order; flip to get the
        // raw 32-byte little-endian txid the FFI expects.
        guard txidDisplay.count == 64 else { return nil }
        var bytes = [UInt8]()
        bytes.reserveCapacity(32)
        var idx = txidDisplay.startIndex
        while idx < txidDisplay.endIndex {
            let next = txidDisplay.index(idx, offsetBy: 2)
            guard let b = UInt8(txidDisplay[idx..<next], radix: 16) else { return nil }
            bytes.append(b)
            idx = next
        }
        let txid = Data(bytes.reversed())
        return (txid, vout)
    }

    // MARK: - Helpers

    /// Stamp the recipient hash + type onto the asset-lock row this
    /// funding's FFI call just Consumed. Called from `.onChange`
    /// after the controller flips to `.completed`.
    ///
    /// Match strategy: a resume names its lock. For a fresh funding,
    /// set-difference against the pre-submit
    /// Consumed-outpoint snapshot captured at `submit()` time. The
    /// new Consumed outpoint that wasn't in the snapshot is ours.
    /// A payment to someone else stamps nothing, and its row is never
    /// stamped as this wallet's.
    ///
    /// Edge cases (`AddressFundFromAssetLockController.consumedOutPoint`):
    /// - `preSubmitConsumedOutpoints` missing on controller: fall
    ///   back to a newest-unrecipiented heuristic, which has a race
    ///   window when multiple flows complete concurrently.
    /// - Zero new outpoints: nothing to stamp; the funding
    ///   succeeded but no Consumed row appeared yet (persister
    ///   callback lag). The catch-up on the next funding will fix
    ///   it via the same delta logic.
    /// - Multiple new outpoints: two address-funding flows
    ///   completed Consumed in the same `.onChange` window.
    ///   Refuse to stamp either to avoid mis-attribution — better
    ///   to leave both showing "—" in the storage explorer than to
    ///   silently tag the wrong row.
    private func backfillRecipientOnConsumedLock(of controller: AddressFundFromAssetLockController) {
        guard case .ownAddress(_, let recipientHash, let recipientType) = controller.destination else { return }
        let walletId = wallet.walletId

        let descriptor = FetchDescriptor<PersistentAssetLock>(
            predicate: #Predicate<PersistentAssetLock> { entry in
                entry.walletId == walletId
                    && entry.fundingTypeRaw == 4
                    && entry.statusRaw == 4
                    && entry.recipientPlatformAddressHash == nil
            },
            sortBy: [SortDescriptor(\.updatedAt, order: .reverse)]
        )
        let matches: [PersistentAssetLock]
        do {
            matches = try modelContext.fetch(descriptor).filter { !$0.paysSomeoneElse }
        } catch {
            // The funding succeeded; this fetch only feeds the
            // storage-explorer recipient column. Match the
            // surrounding app's `print`-with-emoji logging idiom
            // rather than introducing an OSLog dependency just for
            // this one call site.
            print("⚠️ backfillRecipient: fetch failed: \(error)")
            return
        }

        guard let outPoint = controller.consumedOutPoint(among: matches.map(\.outPointHex)),
              let lock = matches.first(where: { $0.outPointHex == outPoint }) else {
            if controller.stampedOutPoint == nil {
                print("⚠️ backfillRecipient: no single Consumed outpoint matches this funding; skipping stamp")
            }
            return
        }
        lock.recipientPlatformAddressHash = recipientHash
        lock.recipientPlatformAddressType = recipientType
        // A funding stamped here only ever credits one of the wallet's OWN
        // platform addresses (`fundFromAssetLock`): a P2PKH one, which has a
        // `PersistentPlatformAddress` row (20-byte hash, type 0), or its
        // P2PQKH receive address (32-byte hash, type 2). Stamp
        // the discriminator explicitly rather than leaving it `nil`, so
        // consumers never have to fall back on the legacy
        // "populated hash implies own" reading.
        lock.recipientIsExternal = false
        do {
            try modelContext.save()
        } catch {
            // SwiftData save failure is rare (typically only on
            // disk-full / store-corruption) but worth visible
            // surfacing. The funding itself succeeded so we don't
            // alert the user — just log.
            print("⚠️ backfillRecipient: save failed: \(error)")
        }
        // Also after a failed save: the context keeps the unsaved stamp, so
        // the next fetch leaves this lock out and could offer another's.
        controller.stampedOutPoint = outPoint
    }

    private func formatDuffs(_ duffs: UInt64) -> String {
        let dash = Double(duffs) / Double(Self.duffsPerDash)
        return String(format: "%.8f DASH", dash)
    }

    private func formatCredits(_ credits: UInt64) -> String {
        // Credit divisor matches CreateIdentityView (1e11 credits/DASH).
        let dash = Double(credits) / 100_000_000_000.0
        return String(format: "%.6f DASH (credits)", dash)
    }

    /// The address as the network writes it, or its storage bytes in hex when
    /// the SDK cannot write it.
    private func addressText(_ destination: PlatformAddressDestination) -> String {
        let bytes = destination.storageBytes
        let text = bytes.first.flatMap {
            PlatformRecipientInput.displayAddress(
                type: $0, hash: Data(bytes.dropFirst()),
                network: wallet.network ?? platformState.currentNetwork)
        }
        return text ?? bytes.map { String(format: "%02x", $0) }.joined()
    }

    private func hexShort(_ data: Data) -> String {
        let hex = data.map { String(format: "%02x", $0) }.joined()
        return hex.count > 12 ? "\(hex.prefix(6))…\(hex.suffix(6))" : hex
    }
}

/// Offers a payment beside an unfinished one, or says that the app still holds
/// that one. It observes the coordinator, as the earlier payment can end while the
/// form is open, which the form itself does not see.
private struct SecondPaymentRow: View {
    @ObservedObject var coordinator: AddressFundFromAssetLockCoordinator
    let walletId: Data
    let recipient: Data
    let onPay: () -> Void

    var body: some View {
        if coordinator.startsNewPayment(walletId: walletId, to: recipient) {
            Button("Pay a second time", role: .destructive, action: onPay)
                .accessibilityIdentifier("fundExternalAddress.payAgain")
        } else {
            Text("This app is still holding that payment. Finish or release it first, under Unfinished "
                + "Payments to Others on the wallet screen.")
                .font(.callout)
                .accessibilityIdentifier("fundExternalAddress.earlierHeld")
        }
    }
}

/// Leaves the sheet once the funding ended; a failure that keeps its slot
/// offers no Dismiss of its own.
private struct LeaveFundingButton: View {
    @ObservedObject var controller: AddressFundFromAssetLockController
    let action: () -> Void

    var body: some View {
        Button("Cancel", action: action).disabled(controller.phase == .inFlight)
    }
}

// MARK: - Submit error wrapper

private struct SubmitError: Identifiable {
    let id = UUID()
    let message: String
}
