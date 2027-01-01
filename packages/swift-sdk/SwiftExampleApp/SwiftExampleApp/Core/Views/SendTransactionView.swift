import SwiftUI
import SwiftData
import SwiftDashSDK

struct SendTransactionView: View {
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState
    let wallet: PersistentWallet

    @StateObject private var viewModel: SendViewModel
    /// Followed so that the form shows the wallet's hold as soon as it is read.
    @ObservedObject private var shieldedTransferHolds = ShieldedTransferHolds.shared

    /// Drives the camera QR scanner sheet launched from the recipient row.
    @State private var showQRScanner = false
    /// The account the user chose in the "Pay from" picker, if any.
    @State private var pickedPlatformSenderAccount: UInt32?

    /// The wallet's post-quantum (P2PQKH) address records as Rust holds
    /// them, read by `refreshPostQuantumRecords()`. They live in Rust, not
    /// in SwiftData, so no `@Query` follows them.
    @State private var postQuantumRecords: [ManagedPlatformAddressWallet.P2pqkhAddressRecord] = []

    @Environment(\.modelContext) private var modelContext

    /// BLAST-synced classical (P2PKH) platform-address balances for this
    /// wallet — same source `WalletDetailView` reads to populate its
    /// "Platform Balance" row. Without these the send screen used
    /// to fall through to `wallet.identities.balance` only, which
    /// is empty for wallets that hold credits at platform
    /// addresses (e.g. faucet-funded Platform Payment accounts)
    /// rather than at registered identities.
    @Query private var addressBalances: [PersistentPlatformAddress]

    /// Persisted BLAST sync watermarks — used to distinguish
    /// "BLAST hasn't synced yet, fall back to identities" from
    /// "BLAST synced and there genuinely are no platform-address
    /// credits".
    @Query private var syncStates: [PersistentPlatformAddressesSyncState]

    /// The network this screen signs on: the wallet's own, or the app's
    /// when the wallet row has none.
    private let network: Network

    /// `recipient`: the one this form is opened to pay, which cannot be changed.
    init(wallet: PersistentWallet, network: Network, recipient: FixedShieldedRecipient? = nil) {
        self.wallet = wallet
        self.network = network
        let walletId = wallet.walletId
        _viewModel = StateObject(wrappedValue: SendViewModel(
            network: network, walletId: walletId, recipient: recipient))
        _addressBalances = Query(
            filter: #Predicate<PersistentPlatformAddress> { $0.walletId == walletId }
        )
        _syncStates = Query(
            filter: #Predicate<PersistentPlatformAddressesSyncState> { $0.walletId == walletId }
        )
    }

    var body: some View {
        // Snapshot Core balance once per render — `coreBalance` goes
        // through a blocking FFI call (`accountBalances(for:)`); the
        // prior shape re-evaluated it for the summary row, the source
        // list, the per-source balance, and `availableSources`,
        // hitting the FFI repeatedly on a typing-heavy form.
        let coreBalance = coreBalanceSnapshot()
        let sources = availableSources(coreBalance: coreBalance)
        return NavigationStack {
            presentedForm(coreBalance: coreBalance, sources: sources)
                // A swipe-dismissed and reopened sheet would allow a second send.
                .interactiveDismissDisabled(viewModel.isSending)
                .onAppear {
                    // Resolve the version-locked output floor once from the
                    // wallet's current platform version (read Rust-side), the
                    // same accessor the dedicated TransferPlatformAddressView
                    // reads on appear. `platformMinOutputAmount` is pushed to
                    // the view model so `canSend` can reject a
                    // sub-`min_output_amount` platform transfer up front
                    // instead of after submit.
                    resolvePlatformLimits()
                    refreshPostQuantumRecords()
                    // Same push pattern for the consensus-pinned shielded fees:
                    // the estimator needs the manager handle (it resolves the
                    // network-tracked platform version), which the view model
                    // deliberately doesn't hold.
                    resolveShieldedFees()
                }
                // Covers a recipient change and a balance that gates a source
                // arriving later (the shielded balance comes from an async
                // local read), so the selection always matches what is offered.
                .onChange(of: sources, initial: true) { _, newSources in
                    viewModel.reconcileSource(available: newSources)
                }
                .onChange(of: platformState.platformProtocolVersion) { _, _ in
                    // The SDK learns the network's protocol version on a
                    // detached task after `AppState` publishes it; estimates
                    // resolved before that ratchet completed were computed at
                    // the seed version. Re-resolve so the preview matches the
                    // version the builders will read at submission time.
                    resolveShieldedFees()
                }
                // A manager swapped during an SDK rebuild: re-resolve against it
                // so a sheet opened meanwhile recovers without being dismissed.
                .onChange(of: ObjectIdentifier(walletManager)) { _, _ in
                    resolveShieldedFees()
                }
                .sheet(isPresented: $showQRScanner) {
                    qrScannerSheet
                }
        }
    }

    // MARK: - Form

    /// The form with its title, toolbar, sending overlay and result alerts,
    /// in the order `body` used to apply them. Split out of `body` so the
    /// type-checker solves the modifier chain in two smaller pieces.
    @ViewBuilder
    private func presentedForm(coreBalance: UInt64, sources: [FundSource]) -> some View {
        quotedForm(coreBalance: coreBalance, sources: sources)
            .navigationTitle("Send Dash")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { sendToolbar }
            .disabled(viewModel.isSending)
            .overlay { sendingOverlay }
            .modifier(SendResultAlerts(viewModel: viewModel, onDone: { dismiss() }))
            .readsShieldedTransferHold(of: wallet.walletId)
    }

    /// The form with the hooks that keep Rust's Platform preflights current:
    /// the funding account pushed into the view model, the transfer
    /// preflight for each new account, recipient or amount, and the shield
    /// preflight while that flow is shown.
    @ViewBuilder
    private func quotedForm(coreBalance: UInt64, sources: [FundSource]) -> some View {
        sendForm(coreBalance: coreBalance, sources: sources)
            .onChange(of: platformSenderAccountIndex, initial: true) { _, accountIndex in
                viewModel.platformSenderAccountIndex = accountIndex
            }
            .task(id: viewModel.platformTransferRequest) {
                await resolvePlatformTransferFee(debounce: true)
            }
            .task(id: platformShieldQuoteKey) {
                await resolvePlatformShieldFee()
            }
            .task(id: viewModel.shieldedSpendRequest) {
                await planShieldedSpend(debounce: true)
            }
            .onChange(of: viewModel.detectedAddressType, initial: true) { _, _ in resolveShieldRecipient() }
            .onChange(of: viewModel.detectedFlow) { _, _ in resolveShieldRecipient() }
    }

    /// The send form's sections. `coreBalance` and `sources` are the
    /// once-per-render snapshots taken at the top of `body`.
    @ViewBuilder
    private func sendForm(coreBalance: UInt64, sources: [FundSource]) -> some View {
        if let refusal = viewModel.recipientRefusal {
            Form {
                Text(refusal.text)
                    .foregroundColor(FailureMark.failed.tint)
                    .accessibilityIdentifier(refusal.identifier)
            }
        } else {
            sendFields(coreBalance: coreBalance, sources: sources)
        }
    }

    @ViewBuilder
    private func sendFields(coreBalance: UInt64, sources: [FundSource]) -> some View {
        Form {
            heldShieldedTransferSection

            // Recipient
            recipientSection

            // Amount
            amountSection(coreBalance: coreBalance)

            // Additional recipients (Core → Core only). A standard
            // L1 tx can pay any number of outputs in one transaction;
            // the Rust coin-selector builds the multi-output tx, so
            // this is purely extra address/amount input rows. Hidden
            // for every other flow — shield / platform / unshield all
            // remain single-recipient. The primary row above still
            // drives `detectedFlow`, so this section only appears once
            // that row resolves to a Core address with a Core source.
            if viewModel.detectedFlow == .coreToCore {
                additionalRecipientsSection
            }

            // Memo. The on-chain note carries an optional 32-byte UTF-8
            // memo. A shield into this wallet has no memo parameter, so
            // showing the field there would silently drop the text. Count
            // UTF-8 bytes (not characters) so the limit matches Rust.
            if viewModel.carriesMemo {
                memoSection
            }

            // Fund Source
            sendFromSection(sources: sources, coreBalance: coreBalance)

            // Source identity (identity to shielded only).
            if viewModel.detectedFlow == .identityToShielded {
                identitySourceSection
            }

            // Transaction Type
            if let flow = viewModel.detectedFlow {
                transactionTypeSection(flow: flow)
            }

            // Per-output summary (Core → Core, multi-output only).
            // `coreRecipients` is the same ordered, fully-validated
            // list `executeSend` marshals, so the summary can't show
            // a row the send wouldn't include. Only rendered with >1
            // output — the single-output case is already covered by
            // the "Transaction Type" / "Estimated Fee" section above.
            if viewModel.detectedFlow == .coreToCore,
               let outputs = viewModel.coreRecipients, outputs.count > 1 {
                coreOutputsSummarySection(outputs: outputs)
            }

        }
    }

    // MARK: - Form sections

    /// What holds the wallet's shielded transfers, as the wallet reports it, at the top
    /// of the form whatever its route: a shielded transfer is off meanwhile, and the
    /// wallet refuses a payment into the pool for the same recipient, unless that is
    /// the wallet itself.
    @ViewBuilder
    private var heldShieldedTransferSection: some View {
        if viewModel.showsShieldedTransfer {
            Section { ShieldedTransferHoldRows(walletId: wallet.walletId, network: network) }
        }
    }

    @ViewBuilder
    private var recipientSection: some View {
        if let recipient = viewModel.fixedRecipient {
            Section("Recipient") {
                Text(recipient.name)
                    .accessibilityIdentifier("send.recipient.name")
                Text(recipient.address)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("send.recipient.address")
            }
        } else {
            typedRecipientSection
        }
    }

    @ViewBuilder
    private var typedRecipientSection: some View {
        Section("Recipient") {
            HStack(spacing: 8) {
                TextField("Recipient Address", text: $viewModel.recipientAddress)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("send.recipientField")
                Button {
                    showQRScanner = true
                } label: {
                    Image(systemName: "qrcode.viewfinder")
                        .font(.title3)
                        .foregroundColor(.accentColor)
                }
                // `.borderless` is REQUIRED: the default button
                // style inside a Form makes the whole row tappable,
                // which would swallow taps on the text field.
                .buttonStyle(.borderless)
                .accessibilityLabel("Scan recipient address QR code")
            }

            if !viewModel.recipientAddress.isEmpty {
                AddressTypeBadge(type: viewModel.detectedAddressType)
            }
        }
    }

    @ViewBuilder
    private func amountSection(coreBalance: UInt64) -> some View {
        Section("Amount") {
            HStack {
                TextField("0.00000000", text: $viewModel.amountString)
                    .keyboardType(.decimalPad)
                    .accessibilityIdentifier("send.amountField")
                Text("DASH")
                    .foregroundColor(.secondary)
            }

            if viewModel.isBelowPrivatePaymentFee {
                Text(FixedShieldedRecipient.belowFeeHint)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.detail.payPrivately.belowFee")
            }

            // A fixed recipient is paid from one source, which stands below
            if viewModel.fixedRecipient == nil {
                VStack(alignment: .leading, spacing: 4) {
                    BalanceInfoRow(
                        label: "Core:",
                        amount: coreBalance,
                        unit: .duffs,
                        color: .green
                    )
                    BalanceInfoRow(
                        label: "Shielded:",
                        amount: knownShieldedBalance,
                        unit: .credits,
                        color: .purple
                    )
                    heldShieldedRow
                    BalanceInfoRow(
                        label: "Platform:",
                        amount: platformBalance,
                        unit: .credits,
                        color: .blue
                    )
                }
            }
        }
    }

    /// What unsettled payments hold of the shielded balance, beside it wherever
    /// the form shows it.
    @ViewBuilder
    private var heldShieldedRow: some View {
        if heldShieldedCredits > 0 {
            BalanceInfoRow(
                label: "Shielded, held by an unsettled payment:",
                amount: heldShieldedCredits,
                unit: .credits,
                color: .orange
            )
            .accessibilityIdentifier("send.shieldedHeld")
        }
    }

    @ViewBuilder
    private var memoSection: some View {
        Section("Memo (optional)") {
            TextField("Note for the recipient", text: $viewModel.memoText)
                .textInputAutocapitalization(.sentences)
                .autocorrectionDisabled()
                .accessibilityIdentifier("send.memoField")
            HStack {
                Spacer()
                Text("\(viewModel.memoByteCount)/\(SendViewModel.memoByteLimit) bytes")
                    .font(.caption)
                    .foregroundColor(viewModel.isMemoOverLimit ? .red : .secondary)
            }
        }
    }

    /// The source picker when any source is available; otherwise only the
    /// unavailable-choice notice, and nothing when there is no notice.
    @ViewBuilder
    private func sendFromSection(sources: [FundSource], coreBalance: UInt64) -> some View {
        if viewModel.fixedRecipient != nil {
            // The one source, whatever its balance
            Section("Send From") {
                HStack {
                    Image(systemName: FundSource.shielded.iconName)
                        .foregroundColor(FundSource.shielded.color)
                        .frame(width: 24)
                    Text(FundSource.shielded.rawValue)
                    Spacer()
                    Text(knownShieldedBalance.map { formatBalance($0, unit: .credits) } ?? "Not known yet")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("send.source.shielded")
                heldShieldedRow
            }
        } else if !sources.isEmpty {
            Section("Send From") {
                ForEach(sources) { source in
                    Button {
                        viewModel.selectSource(source)
                    } label: {
                        HStack {
                            Image(systemName: source.iconName)
                                .foregroundColor(source.color)
                                .frame(width: 24)
                            Text(source.rawValue)
                                .foregroundColor(.primary)
                            Spacer()
                            Text(sourceBalanceText(source, coreBalance: coreBalance))
                                .font(.caption)
                                .foregroundColor(.secondary)
                            if viewModel.selectedSource == source {
                                Image(systemName: "checkmark")
                                    .foregroundColor(.accentColor)
                            }
                        }
                    }
                    .accessibilityIdentifier("send.source.\(source.rawValue.lowercased())")
                }
                if viewModel.chosenSourceUnavailable {
                    // The explicit choice is never swapped for
                    // another source; the user picks again.
                    Text("\(viewModel.selectedSource.rawValue) is not available right now. Pick another source to send.")
                        .font(.caption)
                        .foregroundColor(.orange)
                }
            }
        } else if viewModel.chosenSourceUnavailable {
            Section("Send From") {
                Text("\(viewModel.selectedSource.rawValue) is not available right now, and no other source is.")
                    .font(.caption)
                    .foregroundColor(.orange)
            }
        }
    }

    @ViewBuilder
    private func transactionTypeSection(flow: SendFlow) -> some View {
        Section("Transaction Type") {
            HStack {
                Image(systemName: flow.iconName)
                    .foregroundColor(flowColor(for: flow))
                Text(flow.displayName)
                    .fontWeight(.medium)
            }

            if viewModel.shieldsToSomeoneElse {
                Text("Pays someone else's shielded address straight from "
                    + (flow == .identityToShielded ? "the identity's credits" : "this wallet's Platform addresses")
                    + ". This wallet's own shielded balance does not change.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("shieldToRecipient.notice")
            } else if viewModel.shieldsToDefaultInstead {
                Text("This is one of this wallet's own fresh addresses. A shield into this wallet goes to its "
                    + "default shielded address, not to this one. To pay this address, send from the Shielded balance.")
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("shieldToRecipient.ownNotice")
            }

            if flow == .platformToPlatform {
                platformTransferFeeRows
            } else if flow == .platformToShielded {
                platformShieldFeeRows
            } else if flow.spendsShieldedNotes, viewModel.shieldedSpendRequest != nil {
                ShieldedSpendPlanRows(
                    plan: viewModel.activeShieldedSpendPlan,
                    isPlanning: viewModel.isPlanningShieldedSpend,
                    problem: viewModel.shieldedSpendPlanProblem,
                    onRefresh: { Task { await planShieldedSpend(debounce: false) } })
            } else if let fee = viewModel.estimatedFee {
                HStack {
                    // The identity shield's value is the exact
                    // consensus floor, not an estimate.
                    Text(flow == .identityToShielded ? "Minimum fee:" : "Estimated Fee:")
                    Spacer()
                    Text(flow == .identityToShielded
                         ? feeText(fee, flow: flow)
                         : "~\(feeText(fee, flow: flow))")
                        .foregroundColor(.secondary)
                }
            }

            if flow.spendsShieldedNotes {
                Button("Send the most the notes allow") {
                    Task { await planEverythingShielded() }
                }
                .buttonStyle(.borderless)
                .disabled(viewModel.isPlanningShieldedSpend)
                .accessibilityIdentifier("shieldedPlan.max")
                if viewModel.shieldedSpendRequest == nil, let problem = viewModel.shieldedSpendPlanProblem {
                    Text(problem)
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("shieldedPlan.error")
                }
            }

            if flow == .shieldedToCore {
                // The withdrawal pays the SDK's default Core fee rate (Rust
                // owns the value); from protocol version 14 that Core fee
                // comes out of the amount, so the L1 payout is lower.
                WithdrawalPayoutRows(amount: viewModel.amountCredits, identifier: "send")
                Text(WithdrawalPayoutText.coreFeeNote(
                    coreFeePerByte: WithdrawalFees.defaultCoreFeePerByte))
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    // MARK: - Platform fee rows

    /// Fee of a Platform → Platform transfer: the reserve Rust's preflight
    /// reported, and its reason when the transfer cannot go. No figure is
    /// shown before the preflight answered.
    @ViewBuilder
    private var platformTransferFeeRows: some View {
        if platformSenderAccountOptions.count > 1 {
            Picker(
                "Pay from",
                selection: Binding(
                    get: { platformSenderAccountIndex ?? 0 },
                    set: { pickedPlatformSenderAccount = $0 }
                )
            ) {
                ForEach(platformSenderAccountOptions, id: \.accountIndex) { funds in
                    Text("Account #\(funds.accountIndex) · \(KeyLimitsFormatting.dash(funds.total))")
                        .tag(funds.accountIndex)
                }
            }
            .accessibilityIdentifier("send.platformTransfer.account")
        }
        HStack {
            Text("Fee:")
            Spacer()
            Text(platformTransferFeeText)
                .foregroundColor(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("send.platformTransfer.fee")
        if let quote = viewModel.activePlatformTransferQuote, let refusal = quote.refusalText {
            Text(refusal)
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("send.platformTransfer.reason")
            if let maxSendable = quote.maxSendable {
                Text("The most this account can send to this address: \(KeyLimitsFormatting.dash(maxSendable)).")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("send.platformTransfer.maxSendable")
            }
            Button("Check again") {
                Task { await resolvePlatformTransferFee(debounce: false) }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("send.platformTransfer.recheck")
        } else if let problem = viewModel.platformTransferQuoteError {
            Text("The fee could not be worked out, so Send stays disabled. \(problem)")
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("send.platformTransfer.feeProblem")
            Button("Try again") {
                Task { await resolvePlatformTransferFee(debounce: false) }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("send.platformTransfer.feeRetry")
        }
    }

    private var platformTransferFeeText: String {
        if let fee = viewModel.activePlatformTransferQuote?.feeLimit {
            return "up to \(KeyLimitsFormatting.dash(fee))"
        }
        let waiting = viewModel.platformTransferRequest != nil
            && viewModel.activePlatformTransferQuote == nil
            && viewModel.platformTransferQuoteError == nil
        return waiting ? "Calculating…" : "—"
    }

    /// Fee reserve and maximum of a Platform → Shielded send, as Rust's
    /// shield preflight reported them for the payment account.
    @ViewBuilder
    private var platformShieldFeeRows: some View {
        if let quote = viewModel.platformShieldQuote, quote.canShield {
            HStack {
                Text("Fee reserve:")
                Spacer()
                Text("up to \(KeyLimitsFormatting.dash(quote.feeReserveCredits))")
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("send.platformShield.feeReserve")
            HStack {
                Text("Maximum:")
                Spacer()
                Text(KeyLimitsFormatting.dash(quote.maxShieldableCredits))
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("send.platformShield.max")
        } else {
            HStack {
                Text("Fee reserve:")
                Spacer()
                Text("—")
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("send.platformShield.feeReserve")
        }
        if let refusal = platformShieldRefusalText {
            Text(refusal)
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("send.platformShield.reason")
        }
    }

    /// Rust's reason when the account cannot shield, else why the typed
    /// amount is refused.
    private var platformShieldRefusalText: String? {
        guard let quote = viewModel.platformShieldQuote else { return nil }
        return quote.canShield ? viewModel.platformShieldRefusal : quote.refusal(forAmount: 0)
    }

    // MARK: - Toolbar, overlay and sheet

    @ToolbarContentBuilder
    private var sendToolbar: some ToolbarContent {
        ToolbarItem(placement: .navigationBarLeading) {
            Button("Cancel") { dismiss() }
        }
        ToolbarItem(placement: .navigationBarTrailing) {
            Button("Send") {
                sendTapped()
            }
            .disabled(!viewModel.canSend)
            .accessibilityIdentifier("send.submitButton")
        }
    }

    @ViewBuilder
    private var sendingOverlay: some View {
        if viewModel.isSending {
            ProgressView("Sending...")
                .padding()
                .background(Color.gray.opacity(0.9))
                .cornerRadius(10)
        }
    }

    @ViewBuilder
    private var qrScannerSheet: some View {
        // Same network the view model was built with (`network`), so
        // the scanner validates against the wallet's chain. Assigning
        // `recipientAddress` triggers the view model's `didSet`
        // address-type detection; the amount is only adopted when the
        // user hasn't already typed one.
        QRScannerView(network: network) { payment in
            viewModel.recipientAddress = payment.address
            if let amount = payment.amount, viewModel.amountString.isEmpty {
                viewModel.amountString = amount
            }
        }
    }

    // MARK: - Send action

    /// The "Send" button's action. Everything before the `Task` runs
    /// synchronously at the tap.
    private func sendTapped() {
        Keyboard.close()
        // The estimator reads the SDK's live platform
        // version on every call, and the SDK can ratchet
        // that version from ANY proof-verified query's
        // response metadata without `AppState` publishing
        // again — so a read taken here, immediately
        // before `executeSend`, is the only one
        // guaranteed to agree with the version the
        // shielded builders carve their fee at.
        resolveShieldedFees()
        // The route and recipient the user confirmed by
        // tapping. The handler below is asynchronous;
        // `executeSend` refuses if either changed in
        // between.
        let tappedFlow = viewModel.detectedFlow
        let tappedRecipient = viewModel.recipientAddress
        let tappedIdentityId = viewModel.selectedIdentityId
        let tappedAmountText = viewModel.amountString
        let tappedPlan = viewModel.activeShieldedSpendPlan
        Task {
            guard let sdk = platformState.sdk else { return }
            // Look up the managed wallet by the
            // `PersistentWallet` we were handed,
            // not the "active" manager slot —
            // the Rust manager holds all wallets
            // and this view's `wallet` may not
            // be the one that was last created.
            let managed = walletManager.wallet(for: wallet.walletId)
            let platformAddressWallet = try? managed?.platformAddressWallet()
            // The account that funds a platform → platform transfer is
            // the one the fee was preflighted for. Rust selects the inputs
            // within that single account, over both address types. Every
            // other flow ignores `senderAccountIndex`, so the prior
            // "first key-class-0 positive balance, else 0" behaviour is
            // preserved for them.
            let senderAccountIndex: UInt32
            if viewModel.detectedFlow == .platformToPlatform {
                guard let resolved = viewModel.platformSenderAccountIndex else {
                    viewModel.error = "No Platform Payment account has credits for this transfer."
                    return
                }
                senderAccountIndex = resolved
            } else {
                senderAccountIndex = addressBalances
                    .filter { $0.account?.keyClass == 0 }
                    .first(where: { $0.balance > 0 })?
                    .accountIndex ?? 0
            }
            // Input selection and surplus handling are owned
            // by the Rust Auto path (surplus stays on the
            // source addresses in the credit-balance model),
            // so there's no change address to pick here.
            let signer = KeychainSigner(
                modelContainer: modelContext.container,
                network: network
            )
            await viewModel.executeSend(
                sdk: sdk,
                walletManager: walletManager,
                platformState: platformState,
                wallet: wallet,
                platformWallet: managed,
                platformAddressWallet: platformAddressWallet,
                signer: signer,
                senderAccountIndex: senderAccountIndex,
                modelContext: modelContext,
                tappedFlow: tappedFlow,
                tappedRecipient: tappedRecipient,
                tappedIdentityId: tappedIdentityId,
                tappedAmountText: tappedAmountText,
                tappedPlan: tappedPlan
            )
            // A plan the wallet refused is gone: show the new one.
            if viewModel.error != nil, viewModel.activeShieldedSpendPlan == nil {
                await planShieldedSpend(debounce: false)
            }
            // A spend moved credits Rust holds for the P2PQKH addresses.
            refreshPostQuantumRecords()
        }
    }

    // MARK: - Identity source (identity to shielded)

    /// Picker over the wallet's identities with a positive balance. The
    /// selection binds straight to the view model; the balance is pushed
    /// by `syncSelectedIdentity()` so the Send gate tracks the live row.
    @ViewBuilder
    private var identitySourceSection: some View {
        let identities = eligibleIdentities
        Section {
            Picker("Identity", selection: $viewModel.selectedIdentityId) {
                Text("Select…")
                    .tag(Optional<Data>.none)
                    .accessibilityIdentifier("send.identitySource.none")
                ForEach(identities, id: \.identityId) { identity in
                    Text(identityOptionLabel(identity))
                        .tag(Optional(identity.identityId))
                        .accessibilityIdentifier("send.identitySource.identity.\(identity.identityIdBase58)")
                }
            }
            .accessibleFormPicker("send.identitySourcePicker")
            // The identity that pays is captured at the tap; no new pick
            // while a send runs.
            .disabled(viewModel.isSending)
            if viewModel.identityShieldAmountTooPrecise {
                Text("Use at most 11 decimal places: the smallest amount is 0.00000000001 DASH.")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("send.identitySource.amountProblem")
            }
            if viewModel.shieldedFeeEstimates[.shieldFromIdentity] == nil {
                Text("The fee floor is not available yet, so Send stays disabled.")
                    .font(.caption)
                    .foregroundColor(.orange)
            }
        } header: {
            Text("Source Identity")
        } footer: {
            Text(
                "The identity's transfer key signs. It must hold the amount "
                + "plus the estimated fee. The note goes to the recipient: this "
                + "wallet's own shielded balance, or someone else's shielded address."
            )
        }
        .onAppear { syncSelectedIdentity() }
        .onChange(of: viewModel.selectedIdentityId) { _, _ in syncSelectedIdentity() }
        .onChange(of: identityBalancesById) { _, _ in syncSelectedIdentity() }
    }

    private func identityOptionLabel(_ identity: PersistentIdentity) -> String {
        let balance = formatIdentityBalanceAsDash(identity.balance)
        return "\(identity.displayName): \(balance)"
    }

    /// `PersistentIdentity.balance` is `Int64`; clamp a negative to zero
    /// (same as `TransferCreditsView`).
    private static func clampedBalance(_ identity: PersistentIdentity) -> UInt64 {
        identity.balance < 0 ? 0 : UInt64(identity.balance)
    }

    /// This wallet's identities that can fund an identity shield.
    private var eligibleIdentities: [PersistentIdentity] {
        wallet.identities
            .filter { Self.clampedBalance($0) > 0 }
            .sorted { $0.identityIndex < $1.identityIndex }
    }

    /// Largest single identity balance: one identity funds the shield.
    private var largestIdentityBalance: UInt64 {
        eligibleIdentities.map(Self.clampedBalance).max() ?? 0
    }

    private var identityBalancesById: [Data: Int64] {
        Dictionary(
            wallet.identities.map { ($0.identityId, $0.balance) },
            uniquingKeysWith: { first, _ in first }
        )
    }

    /// Push the selected identity's current balance into the view model,
    /// and drop a selection whose identity no longer has a positive balance.
    private func syncSelectedIdentity() {
        guard let selectedId = viewModel.selectedIdentityId else {
            viewModel.selectedIdentityBalance = 0
            return
        }
        if let identity = eligibleIdentities.first(where: { $0.identityId == selectedId }) {
            viewModel.selectedIdentityBalance = Self.clampedBalance(identity)
        } else {
            viewModel.selectedIdentityId = nil
            viewModel.selectedIdentityBalance = 0
        }
    }

    // MARK: - Multi-recipient sections (Core → Core)

    /// The extra-output input rows plus the "Add recipient" button.
    /// Split out of `body` so the type-checker doesn't have to solve the
    /// whole Form in one pass — the per-row editor is a separate
    /// `CoreRecipientRow` subview for the same reason. Iterates over a
    /// `$`-binding so each row's edits flow straight back into
    /// `viewModel.additionalCoreRecipients`.
    @ViewBuilder
    private var additionalRecipientsSection: some View {
        Section("Additional Recipients") {
            ForEach($viewModel.additionalCoreRecipients) { $recipient in
                CoreRecipientRow(
                    recipient: $recipient,
                    network: network,
                    onRemove: { viewModel.removeCoreRecipient(recipient.id) }
                )
            }

            Button {
                viewModel.addCoreRecipient()
            } label: {
                Label("Add recipient", systemImage: "plus.circle.fill")
            }
            // `.borderless` so only the label is the tap target inside the
            // Form row, matching the QR button on the primary recipient.
            .buttonStyle(.borderless)
        }
    }

    /// Per-output breakdown + Total + Fee for a multi-output Core send.
    /// `outputs` is the already-validated `coreRecipients` list, so each
    /// row's amount is a real duffs value. Total is the sum of outputs;
    /// the fee reuses `viewModel.estimatedFee` rendered in the
    /// `.coreToCore` fee unit (duffs per `feeUnit(for:)`).
    @ViewBuilder
    private func coreOutputsSummarySection(
        outputs: [(address: String, amountDuffs: UInt64)]
    ) -> some View {
        Section("Outputs") {
            ForEach(Array(outputs.enumerated()), id: \.offset) { _, output in
                HStack {
                    Text(abbreviatedAddress(output.address))
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer()
                    Text(formatBalance(output.amountDuffs, unit: .duffs))
                        .font(.caption)
                }
            }

            HStack {
                Text("Total:")
                    .fontWeight(.medium)
                Spacer()
                Text(formatBalance(viewModel.coreSendTotalDuffs, unit: .duffs))
                    .fontWeight(.medium)
            }

            if let fee = viewModel.estimatedFee {
                HStack {
                    Text("Estimated Fee:")
                    Spacer()
                    // coreToCore fee is denominated in duffs (see
                    // feeUnit(for:)); reuse the same formatter as the
                    // single-output fee row.
                    Text("~\(formatBalance(fee, unit: .duffs))")
                        .foregroundColor(.secondary)
                }
            }
        }
    }

    /// Middle-truncate a Core address for the compact summary rows so a
    /// long base58 string doesn't blow out the row width. Short addresses
    /// (shouldn't happen for valid Core addresses, but be safe) are shown
    /// whole.
    private func abbreviatedAddress(_ address: String) -> String {
        guard address.count > 16 else { return address }
        return "\(address.prefix(8))…\(address.suffix(6))"
    }

    // MARK: - Computed

    /// Spendable Core balance, summed from Rust's in-memory per-account
    /// totals. The persisted `PersistentWallet.balanceConfirmed` field
    /// was removed; `accountBalances(for:)` is now the canonical
    /// source (same path `BalanceCardView` uses). Exposed as a
    /// function rather than a computed property so callers can
    /// snapshot once per render and thread the value through.
    private func coreBalanceSnapshot() -> UInt64 {
        walletManager.accountBalances(for: wallet.walletId)
            .reduce(0) { $0 + $1.confirmed }
    }

    /// What a shielded send from this screen can spend: account 0's
    /// spendable credits as Rust pushes them, because the send spends from
    /// account 0. Read per wallet from `walletManager.shieldedBalances`
    /// rather than the single-mirror `ShieldedService.shieldedBalance`, so
    /// it is correct for a non-`firstWallet` wallet. Not known yet counts
    /// as 0, so the shielded source is not offered.
    private var shieldedBalance: UInt64 {
        knownShieldedBalance ?? 0
    }

    /// Account 0's spendable credits, or `nil` while not known yet. The
    /// balance row shows nil as not known rather than as a zero.
    private var knownShieldedBalance: UInt64? {
        walletManager.spendableShieldedCredits(walletId: wallet.walletId, account: 0)
    }

    /// Account 0's credits held by payments that are not settled yet, which
    /// `knownShieldedBalance` leaves out.
    private var heldShieldedCredits: UInt64 {
        walletManager.heldShieldedCredits(walletId: wallet.walletId, account: 0)
    }

    /// Mirrors `WalletDetailView.platformBalance`: BLAST-synced
    /// address balances are the canonical source once a sync has
    /// landed; before that, fall back to summing identity credits
    /// so a freshly-restored wallet still shows something
    /// approximate.
    /// Display only: the Platform send source uses `platformAddressBalance`.
    private var platformBalance: UInt64 {
        let blastBalance = platformAddressBalance
        if blastBalance > 0 || !syncStates.isEmpty {
            return blastBalance
        }
        return wallet.identities.reduce(UInt64(0)) { $0 + UInt64(bitPattern: $1.balance) }
    }

    /// Resolve the chain's per-output (`min_output_amount`) credit floor
    /// once from the wallet's current platform version (version-locked, read
    /// on the Rust side), mirroring
    /// `TransferPlatformAddressView.resolveMinOutputAmount`. On failure
    /// `platformMinOutputAmount` stays `nil`, which keeps `canSend`'s
    /// `.platformToPlatform` branch CLOSED (never *under*-gates).
    private func resolvePlatformLimits() {
        guard let managed = walletManager.wallet(for: wallet.walletId) else { return }
        guard let addressWallet = try? managed.platformAddressWallet() else { return }
        if viewModel.platformMinOutputAmount == nil {
            viewModel.platformMinOutputAmount = try? addressWallet.minOutputAmount()
        }
    }

    /// Read the wallet's P2PQKH address records from Rust again. No network
    /// call and no mnemonic.
    private func refreshPostQuantumRecords() {
        let records = OwnPlatformFunds.postQuantumRecords(
            walletManager: walletManager, walletId: wallet.walletId)
        if records != postQuantumRecords { postQuantumRecords = records }
    }

    /// Ask Rust for the fee of the Platform → Platform transfer the form
    /// describes and push the answer into the view model. Each preflight
    /// makes one proof query, so typing waits for the amount to settle;
    /// `.task(id:)` cancels the wait when the request changes.
    private func resolvePlatformTransferFee(debounce: Bool) async {
        refreshPostQuantumRecords()
        guard let request = viewModel.platformTransferRequest else { return }
        if debounce {
            try? await Task.sleep(nanoseconds: 400_000_000)
            guard !Task.isCancelled else { return }
        }
        let managed = walletManager.wallet(for: wallet.walletId)
        guard let addressWallet = try? managed?.platformAddressWallet() else {
            viewModel.applyPlatformTransferQuoteFailure(
                "This wallet's Platform addresses are not loaded.", for: request
            )
            return
        }
        let signer = KeychainSigner(
            modelContainer: modelContext.container,
            network: network
        )
        await viewModel.resolvePlatformTransferQuote(addressWallet: addressWallet, signer: signer)
    }

    /// Have the wallet plan the shielded spend the form describes. Typing waits
    /// for the amount to settle; `.task(id:)` cancels the wait when the request
    /// changes. A plan in hand is kept until the user asks for another: the
    /// wallet refuses it if it no longer holds.
    private func planShieldedSpend(debounce: Bool) async {
        guard viewModel.shieldedSpendRequest != nil else { return }
        if debounce {
            guard viewModel.activeShieldedSpendPlan == nil else { return }
            try? await Task.sleep(nanoseconds: 400_000_000)
            guard !Task.isCancelled else { return }
        }
        await viewModel.planShieldedSpend(shieldedSpendPlanner)
    }

    private func planEverythingShielded() async {
        Keyboard.close()
        await viewModel.planEverythingShielded(shieldedSpendPlanner)
    }

    private var shieldedSpendPlanner: SendViewModel.ShieldedSpendPlanner {
        { [walletManager, walletId = wallet.walletId] request in
            try await walletManager.shieldedPlan(walletId: walletId, for: request)
        }
    }

    /// Ask the wallet whether a shielded recipient is its own, which decides
    /// whether a shield carries a memo and what the form says.
    private func resolveShieldRecipient() {
        guard case .orchard(let raw43) = viewModel.detectedAddressType else { return }
        viewModel.applyShieldRecipient(
            raw43,
            isOwn: (try? walletManager.isOwnShieldedAddress(walletId: wallet.walletId, raw43: raw43)) ?? nil,
            isDefault: (try? walletManager.shieldedDefaultAddress(walletId: wallet.walletId)) == raw43)
    }

    /// When the shield preflight is read again: the flow is shown, or the
    /// Platform balance it counts changed.
    private struct PlatformShieldQuoteKey: Equatable {
        let isShown: Bool
        let platformBalance: UInt64
    }

    private var platformShieldQuoteKey: PlatformShieldQuoteKey {
        PlatformShieldQuoteKey(
            isShown: viewModel.detectedFlow == .platformToShielded,
            platformBalance: platformAddressBalance
        )
    }

    /// Read Rust's shield preflight for the Platform → Shielded flow and
    /// push it into the view model. Cached balances only, no network call.
    private func resolvePlatformShieldFee() async {
        guard viewModel.detectedFlow == .platformToShielded else { return }
        refreshPostQuantumRecords()
        do {
            try await viewModel.resolvePlatformShieldQuote(
                walletManager: walletManager, walletId: wallet.walletId)
        } catch {
            viewModel.applyPlatformShieldQuote(nil)
        }
    }

    /// Resolve the consensus-pinned shielded fee estimates (2 Orchard
    /// actions — single-note spend with change) and push them into the
    /// view model, mirroring `resolvePlatformLimits()`. The estimator
    /// computes at the manager's network-tracked platform version, so a
    /// network still on an older protocol version quotes the fee its
    /// consensus gate actually validates. A kind that fails to resolve is
    /// simply absent — `estimateFee(for:)` falls back to the static
    /// placeholder.
    ///
    /// Runs on appear, whenever `platformState.platformProtocolVersion`
    /// publishes, and once more from the Send action: the startup refresh
    /// is async AND can fail (it then republishes the unchanged seed),
    /// while the SDK independently ratchets its version from any
    /// proof-verified query's response metadata without publishing at
    /// all. Only a read taken at submit time is guaranteed to match the
    /// version the builders carve with (the recompute is a pure handle
    /// lookup — no caching guard needed).
    private func resolveShieldedFees() {
        var fees: [PlatformWalletManager.ShieldedFeeKind: UInt64] = [:]
        for kind: PlatformWalletManager.ShieldedFeeKind in [
            .transfer, .unshield, .withdrawal, .shieldFromIdentity,
        ] {
            fees[kind] = try? walletManager.estimateShieldedFee(kind: kind, numActions: 2)
        }
        viewModel.shieldedFeeEstimates = fees
        // A flow detected before the push (e.g. a prefilled recipient)
        // computed its fee from the placeholder — recompute it.
        if viewModel.detectedFlow != nil {
            viewModel.updateFlow()
        }
    }

    /// Credits of each Platform payment account over both address types:
    /// the key-class-0 PlatformPayment (`accountType == 14`) rows, the only
    /// classical addresses Rust spends for an account index, and the proven
    /// balances of the wallet's P2PQKH addresses.
    private var platformFundsByAccount: [UInt32: PlatformAccountFunds] {
        let classical: [OwnPlatformFunds.Entry] = addressBalances.compactMap { row in
            guard let account = row.account,
                  account.accountType == 14,
                  account.keyClass == 0 else { return nil }
            return (accountIndex: row.accountIndex, credits: row.balance)
        }
        return OwnPlatformFunds.byAccount(
            classical: classical,
            postQuantum: OwnPlatformFunds.postQuantumEntries(postQuantumRecords)
        )
    }

    /// The Platform payment accounts the wallet holds addresses in, by
    /// index: what the "Pay from" picker lists when there is more than one.
    private var platformSenderAccountOptions: [PlatformAccountFunds] {
        platformFundsByAccount.values.sorted { $0.accountIndex < $1.accountIndex }
    }

    /// The Platform payment account that funds a platform → platform
    /// transfer: the one the user picked, else a default, `nil` when the
    /// wallet has no such account.
    ///
    /// Rust selects a transfer's inputs WITHIN one account and its
    /// preflight answers for that account alone, so the account is the
    /// user's choice. The default is only where the picker starts: an
    /// account whose shown credits reach the amount, else the largest.
    /// Whether the chosen account can pay, with the fee, the per-input
    /// floor and a recipient among its own addresses, is Rust's to say:
    /// Send stays closed until `preflightTransferWithP2pqkh` says it can.
    private var platformSenderAccountIndex: UInt32? {
        if let picked = pickedPlatformSenderAccount, platformFundsByAccount[picked] != nil {
            return picked
        }
        let candidates = platformFundsByAccount.values
            .map {
                PlatformPaymentAccountSelection.Candidate(
                    accountIndex: $0.accountIndex,
                    balance: $0.total
                )
            }
        switch PlatformPaymentAccountSelection.choose(
            from: candidates,
            amount: viewModel.amountCredits ?? 0,
            fee: 0
        ) {
        case .covering(let accountIndex):
            return accountIndex
        case .insufficient(let largestAccountIndex):
            return largestAccountIndex
        }
    }

    private func availableSources(coreBalance: UInt64) -> [FundSource] {
        viewModel.availableSources(SendSourceBalances(
            core: coreBalance,
            shielded: shieldedBalance,
            platformAddresses: platformAddressBalance,
            largestIdentity: largestIdentityBalance
        ))
    }

    /// Platform-address funds only, without `platformBalance`'s fallback to
    /// identity credits: what the Platform send source can actually spend,
    /// on the classical rows and on the P2PQKH addresses (their proven
    /// balances). Saturating.
    private var platformAddressBalance: UInt64 {
        let classical = addressBalances.map { $0.balance }
        let postQuantum = OwnPlatformFunds.postQuantumEntries(postQuantumRecords).map { $0.credits }
        return (classical + postQuantum).reduce(UInt64(0)) { sum, credits in
            let (total, overflow) = sum.addingReportingOverflow(credits)
            return overflow ? .max : total
        }
    }

    private func balance(for source: FundSource, coreBalance: UInt64) -> UInt64 {
        switch source {
        case .core: return coreBalance
        case .shielded: return shieldedBalance
        case .platform: return platformAddressBalance
        case .identity:
            // The selected identity once one is picked, else the largest.
            return viewModel.selectedIdentityId == nil
                ? largestIdentityBalance
                : viewModel.selectedIdentityBalance
        }
    }

    // MARK: - Helpers

    private func flowColor(for flow: SendFlow) -> Color {
        switch flow {
        case .coreToCore: return .green
        case .coreToShielded: return .purple
        case .platformToPlatform: return .blue
        case .platformToShielded: return .purple
        case .shieldedToShielded: return .purple
        case .shieldedToPlatform: return .blue
        case .shieldedToCore: return .green
        case .identityToShielded: return .purple
        }
    }

    /// Format a `UInt64` balance for display.
    ///
    /// `unit` controls the divisor — Core/duffs are 1e8 per DASH,
    /// Platform/shielded credits are 1e11 per DASH. Mixing the two
    /// would over-report Platform balances by 1000×.
    private func formatBalance(_ amount: UInt64, unit: SendBalanceUnit = .duffs) -> String {
        let dash = Double(amount) / unit.dashDivisor
        let formatter = NumberFormatter()
        formatter.minimumFractionDigits = 0
        formatter.maximumFractionDigits = 8
        formatter.numberStyle = .decimal
        formatter.groupingSeparator = ","
        formatter.decimalSeparator = "."
        if let formatted = formatter.string(from: NSNumber(value: dash)) {
            return "\(formatted) DASH"
        }
        return String(format: "%.8f DASH", dash)
    }

    /// Identity credits are shown exactly (one credit can decide whether an
    /// identity shield fits); the other sources keep the screen's formatter.
    private func sourceBalanceText(_ source: FundSource, coreBalance: UInt64) -> String {
        let amount = balance(for: source, coreBalance: coreBalance)
        if source == .identity { return formatCreditsAsDash(amount) }
        return formatBalance(amount, unit: unit(for: source))
    }

    /// The identity shield's fee floor is shown exactly, since the Send gate
    /// compares it to the balance credit for credit.
    private func feeText(_ fee: UInt64, flow: SendFlow) -> String {
        if flow == .identityToShielded { return formatCreditsAsDash(fee) }
        return formatBalance(fee, unit: feeUnit(for: flow))
    }

    private func unit(for source: FundSource) -> SendBalanceUnit {
        switch source {
        case .core: return .duffs
        case .platform, .shielded, .identity: return .credits
        }
    }

    /// Settlement unit of a flow's *fee*, which can differ from the
    /// selected source's balance unit. `coreToShielded` spends Core
    /// duffs but its Type 18 pool fee is denominated in Platform
    /// credits, so the fee row must use credits even though the Core
    /// source row uses duffs. Behaviour-preserving for every other
    /// flow (their fee unit already matches their source unit).
    private func feeUnit(for flow: SendFlow) -> SendBalanceUnit {
        switch flow {
        case .coreToCore: return .duffs
        case .coreToShielded, .platformToPlatform, .platformToShielded,
             .shieldedToShielded, .shieldedToPlatform, .shieldedToCore,
             .identityToShielded:
            return .credits
        }
    }
}

// MARK: - Subviews

/// The send screen's four result alerts (error, success, submitted, and the
/// failure presented by Rust's payment class), in the order `body` used to
/// apply them. `onDone` is the screen's `dismiss`, passed in so the
/// alerts close the sheet exactly as before.
private struct SendResultAlerts: ViewModifier {
    @ObservedObject var viewModel: SendViewModel
    let onDone: () -> Void

    func body(content: Content) -> some View {
        content
            .alert("Error", isPresented: .constant(viewModel.error != nil)) {
                Button("OK") { viewModel.error = nil }
            } message: {
                if let error = viewModel.error {
                    Text(error)
                }
            }
            .alert("Success", isPresented: .constant(viewModel.successMessage != nil)) {
                Button("Done") { onDone() }
            } message: {
                if let msg = viewModel.successMessage {
                    Text(msg)
                }
            }
            .alert(
                viewModel.paymentFailure?.title ?? "",
                isPresented: .constant(viewModel.paymentFailure != nil)
            ) {
                // A failure that holds its slot closes the form (it may
                // have left the wallet, or holds a lock); a `.notSent` one
                // leaves it open for a corrected request.
                Button("OK") {
                    if viewModel.acknowledgePaymentFailure() { onDone() }
                }
            } message: {
                if let failure = viewModel.paymentFailure {
                    Text(failure.message)
                }
            }
    }
}

/// One extra Core output editor: an address field + amount field +
/// remove control, with a per-row Core badge / inline invalid hint that
/// mirrors the primary recipient's `AddressTypeBadge`. Factored out of
/// `SendTransactionView.body` to keep the Form's type-check tractable
/// (the surrounding view already drives the compiler hard). Holds no
/// state of its own — the `recipient` binding writes straight back into
/// the view model's `additionalCoreRecipients` array, and validity is
/// re-parsed here only for the inline hint (the authoritative gate is
/// the view model's `coreRecipients`).
private struct CoreRecipientRow: View {
    @Binding var recipient: CoreRecipient
    let network: Network
    let onRemove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                TextField("Recipient Address", text: $recipient.address)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                Button(role: .destructive, action: onRemove) {
                    Image(systemName: "minus.circle.fill")
                        .foregroundColor(.red)
                }
                // `.borderless` so the delete control doesn't make the
                // whole row tappable and swallow text-field taps — same
                // reason the primary row's QR button uses it.
                .buttonStyle(.borderless)
                .accessibilityLabel("Remove recipient")
            }

            HStack {
                TextField("0.00000000", text: $recipient.amountString)
                    .keyboardType(.decimalPad)
                Text("DASH")
                    .foregroundColor(.secondary)
            }

            // Inline validity hint: show the Core badge once the address
            // resolves on this network, otherwise a red hint so the user
            // sees *which* extra row is blocking Send. Empty address shows
            // nothing (the row is simply incomplete, not wrong).
            if !recipient.address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                if isCoreAddress {
                    AddressTypeBadge(type: .core(Data()))
                } else {
                    Text("Not a Core address on this network")
                        .font(.caption)
                        .foregroundColor(.red)
                }
            }
        }
    }

    /// Whether this row's trimmed address parses as a `.core` address on
    /// `network` — same `DashAddress.parse` the view model gates on, so
    /// the hint can't disagree with the Send button.
    private var isCoreAddress: Bool {
        let trimmed = recipient.address
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return false }
        if case .core = DashAddress.parse(trimmed, network: network).type {
            return true
        }
        return false
    }
}

private struct AddressTypeBadge: View {
    let type: DashAddressType

    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(badgeColor).frame(width: 8, height: 8)
            Text(badgeText)
                .font(.caption).fontWeight(.medium).foregroundColor(badgeColor)
        }
        .padding(.horizontal, 10).padding(.vertical, 4)
        .background(badgeColor.opacity(0.1))
        .cornerRadius(8)
    }

    private var badgeText: String {
        switch type {
        case .core: return "Core Address"
        case .platform: return "Platform Address"
        case .orchard: return "Shielded Address"
        case .unknown: return "Unknown Address"
        }
    }

    private var badgeColor: Color {
        switch type {
        case .core: return .green
        case .platform: return .blue
        case .orchard: return .purple
        case .unknown: return .red
        }
    }
}

/// Whether a `UInt64` balance reads as L1 duffs (1 DASH = 1e8) or
/// Platform / shielded credits (1 DASH = 1e11). The two scales
/// differ by 1000× — formatting Platform credits as duffs over-
/// reports balances by exactly that factor.
enum SendBalanceUnit {
    case duffs
    case credits

    fileprivate var dashDivisor: Double {
        switch self {
        case .duffs: return 100_000_000.0
        case .credits: return 100_000_000_000.0
        }
    }
}

private struct BalanceInfoRow: View {
    let label: String
    /// `nil` means the balance is not known yet.
    let amount: UInt64?
    var unit: SendBalanceUnit = .duffs
    var color: Color = .primary

    var body: some View {
        HStack {
            Text(label).font(.caption).foregroundColor(.secondary)
            Spacer()
            if let amount {
                Text(formatBalance(amount, unit: unit))
                    .font(.caption).foregroundColor(amount > 0 ? color : .secondary)
            } else {
                Text("Not known yet")
                    .font(.caption).foregroundColor(.secondary)
            }
        }
    }

    private func formatBalance(_ amount: UInt64, unit: SendBalanceUnit) -> String {
        let dash = Double(amount) / unit.dashDivisor
        let formatter = NumberFormatter()
        formatter.minimumFractionDigits = 0
        formatter.maximumFractionDigits = 8
        formatter.numberStyle = .decimal
        formatter.groupingSeparator = ","
        formatter.decimalSeparator = "."
        if let formatted = formatter.string(from: NSNumber(value: dash)) {
            return "\(formatted) DASH"
        }
        return String(format: "%.8f DASH", dash)
    }
}
