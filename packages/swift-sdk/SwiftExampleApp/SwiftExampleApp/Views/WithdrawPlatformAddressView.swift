// WithdrawPlatformAddressView.swift
// SwiftExampleApp
//
// Production (wallet-signed) UI for ADDR-04 and ADDR-05: withdraw a
// Platform payment account's credits back to a Core L1 address. Mirrors
// `FundFromAssetLockPlatformAddressView`'s shape and drives
// `ManagedPlatformAddressWallet.withdrawWithP2pqkh(...)` with a
// `KeychainSigner`: Rust draws from the account's post-quantum (P2PQKH)
// addresses as well as its P2PKH ones, and refuses a fee above the one
// this sheet showed.
//
// With the amount field empty the FULL funded balance of the account is
// withdrawn (ADDR-04). With an amount entered, exactly that amount is
// withdrawn and Rust chooses the addresses to draw from (ADDR-05); the
// fee, the number of addresses and the allowed range shown here all come
// from the Rust preflight. The Core destination
// can be one of the wallet's own receive addresses ("My Wallet") or a
// pasted/scanned external address; the address is network-checked on
// the Rust side. No private keys are entered here — contrast with the
// raw `WithdrawAddressFundsView` debug form.

import SwiftUI
import SwiftDashSDK
import SwiftData

struct WithdrawPlatformAddressView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState
    @EnvironmentObject var platformBalanceSyncService: PlatformBalanceSyncService

    let wallet: PersistentWallet

    @Query private var allAccounts: [PersistentAccount]
    @Query private var allPlatformAddresses: [PersistentPlatformAddress]

    // MARK: - Selection state

    private enum DestinationMode: String, CaseIterable, Identifiable {
        case myWallet = "My Wallet"
        case external = "External"
        var id: String { rawValue }
    }

    @State private var sourceAccountIndex: UInt32? = nil
    /// Amount to withdraw, in DASH. Empty means the full balance.
    @State private var amountDash: String = ""
    @State private var destinationMode: DestinationMode = .myWallet
    /// Core L1 address derived from this wallet's Core receive pool
    /// (mode == .myWallet). Resolved lazily in `resolveMyWalletAddress`.
    @State private var myWalletAddress: String? = nil
    /// Pasted/scanned external Core address (mode == .external).
    @State private var externalAddress: String = ""
    /// Selected Core L1 fee rate (duffs/byte). Constrained by the picker
    /// to a protocol-valid value (see `validFeeRates`); defaults to the
    /// SDK's `WithdrawalFees.defaultCoreFeePerByte`.
    @State private var coreFeePerByte: UInt32 = WithdrawalFees.defaultCoreFeePerByte

    /// Per-input minimum credit amount (`min_input_amount`) the chain
    /// enforces for address-funds transitions, resolved from the wallet's
    /// current platform version via
    /// `ManagedPlatformAddressWallet.minInputAmount()` once on appear. The
    /// Rust withdraw selector (`select_withdrawable_inputs`) keeps only
    /// addresses whose balance reaches this floor and returns
    /// `OnlyDustInputs` when none do, so the "Total to Withdraw" figure and
    /// the submit gate must sum only balances `>=` it to reflect the
    /// *withdrawable* balance Rust will actually take.
    ///
    /// `nil` until resolved (or if resolution fails). We treat an
    /// unresolved floor as a closed gate (`canSubmit` requires it to be
    /// known) rather than substituting a numeric default: a fallback like
    /// `0` would re-introduce the over-permissive behavior this fixes (every
    /// dust row counted) and let the button enable a dust-only withdrawal
    /// Rust would reject, while hardcoding the `100_000` protocol constant
    /// would violate the no-Swift-mirror rule. The view still renders fully
    /// when it's `nil`; only the withdrawable total reads `0` and submit
    /// stays disabled until the version-locked floor loads.
    @State private var minInputAmount: UInt64? = nil

    /// Rust-owned withdrawal preflight for the selected source account at the
    /// current fee rate. Computed by `ManagedPlatformAddressWallet
    /// .preflightWithdrawal(...)`, which runs the **same** planning phase the
    /// real withdraw path executes (dust filter → fee estimate → fee
    /// reservation → minimum-withdrawal check). This is the authoritative
    /// submit gate: it inherently accounts for dust + the transition fee + the
    /// minimum withdrawal amount, so a small-but-non-dust account that can't
    /// cover the fee reports `canWithdraw == false` here instead of failing
    /// after sign (the bug this fixes).
    ///
    /// `nil` until first computed (or if the computation throws). We treat an
    /// unresolved/failed preflight as a CLOSED gate — `canSubmit` requires
    /// `canWithdraw == true` — so the button never enables on a guess, never
    /// *under*-gating. Recomputed only when the selected account or fee rate
    /// changes (and on appear), never on a hot per-render path.
    @State private var preflight: ManagedPlatformAddressWallet.WithdrawalPreflight? = nil

    /// The in-flight preflight task, so a new input change can cancel-and-
    /// replace a still-running one. `preflightWithdrawal` now issues a DAPI
    /// proof query (see its doc), so responses can arrive out of order: without
    /// cancel-and-replace, a slow response for account A could land after — and
    /// clobber — a newer result for account B. `recomputePreflight` cancels
    /// this before launching the next, and the launched task ignores its own
    /// result when `Task.isCancelled`.
    @State private var preflightTask: Task<Void, Never>? = nil

    /// `true` while a preflight query is in flight. Keeps `canSubmit` closed
    /// (so we never enable on a stale result mid-refresh) and lets the summary
    /// show a neutral "Checking…" instead of flashing a false can't-fund
    /// reason before the fresh result lands.
    @State private var isCheckingPreflight: Bool = false

    /// The request `preflight` was asked for. The fee it shows is passed on
    /// as the withdrawal's limit only for this request.
    @State private var preflightRequest: WithdrawRequest? = nil

    /// The wallet's P2PQKH address records as Rust holds them, for the
    /// balances shown. Read on appear, after a sync and after a withdrawal.
    @State private var postQuantumRecords: [ManagedPlatformAddressWallet.P2pqkhAddressRecord] = []

    // MARK: - Core readiness

    /// nil = not yet checked, true/false = Core wallet usable.
    @State private var coreReady: Bool? = nil
    @State private var coreNotReadyReason: String? = nil

    // MARK: - Submit state

    @State private var submitError: SubmitError? = nil
    /// A failed withdrawal as Rust classed it. While it says the payment may
    /// have gone through, the form offers no second withdrawal.
    @State private var paymentFailure: PaymentFailure? = nil
    /// Shown after Rust refused a withdrawal whose fee rose above the one
    /// this sheet showed; the preflight then runs again for the new fee.
    @State private var feeNotice: String? = nil
    @State private var isSubmitting = false
    @State private var didSucceed = false
    /// Non-fatal caveat shown on the success screen when the withdrawal
    /// succeeded on-chain but the local SwiftData balance write failed.
    /// The withdrawal itself is NOT a failure (the `performSync()` that
    /// runs right after corrects balances regardless), so this must not be
    /// surfaced as `submitError` — but it must not be silently swallowed
    /// either.
    @State private var saveWarning: String? = nil

    private static let creditsPerDash: Double = 100_000_000_000.0

    /// Upper bound on the Core L1 fee rate (duffs/byte). The SDK default
    /// is `WithdrawalFees.defaultCoreFeePerByte` (144). Because a
    /// withdrawal is full-balance with the fee deducted from inputs, a
    /// fat-fingered rate could eat the entire payout, so we cap well above
    /// any legitimate manual override (10_000, about 70× the default) while
    /// still rejecting obviously destructive values. From protocol version
    /// 14 the protocol also caps the rate (`max_core_fee_per_byte`, 6,765).
    private static let maxFeePerByte: UInt32 = 10_000

    /// The Core fee rates the protocol accepts, offered by the picker.
    ///
    /// DPP's `AddressCreditWithdrawalTransitionV0::validate_structure`
    /// rejects any `core_fee_per_byte` that is not a NON-ZERO Fibonacci
    /// number, so non-Fibonacci rates (4, 6, 7, 9, 10, 100, …)
    /// deterministically fail structure validation on submit. The set is
    /// generated by `WithdrawalCoreFeeRates` (a Fibonacci walk that mirrors
    /// the validator) and capped at the app-side `maxFeePerByte` ceiling.
    private static let validFeeRates: [UInt32] =
        WithdrawalCoreFeeRates.rates(upTo: maxFeePerByte)

    var body: some View {
        NavigationStack {
            Form {
                if didSucceed {
                    successSection
                } else if coreReady == false {
                    coreNotReadySection
                } else {
                    walletSection
                    sourceAccountSection
                    amountSection
                    destinationSection
                    feeSection
                    summarySection
                    if let feeNotice {
                        feeNoticeSection(feeNotice)
                    }
                    if let paymentFailure {
                        paymentFailureSection(paymentFailure)
                    }
                    if canSubmit {
                        submitSection
                    }
                }
            }
            .navigationTitle("Withdraw to Core")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSubmitting)
                }
            }
            .alert(item: $submitError) { err in
                Alert(
                    title: Text("Could not withdraw"),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
            .onAppear {
                checkCoreReady()
                resolveMinInputAmount()
                reloadPostQuantumRecords()
                autoSelectDefaults()
                // `autoSelectDefaults()` may have just picked the source
                // account, so run the preflight after it.
                recomputePreflight()
            }
            .onChange(of: destinationMode) { _, mode in
                if mode == .myWallet { resolveMyWalletAddress() }
            }
            // Recompute the Rust-owned preflight only when an input it depends
            // on actually changes — the selected source account or the fee
            // rate — never on a hot per-render path. The preflight now issues a
            // DAPI proof query (it reads authoritative on-chain balances), so it
            // runs off the main actor and is cancel-on-change: each call cancels
            // the previous one so a slow response can't clobber a newer input.
            .onChange(of: sourceAccountIndex) { _, _ in
                clearSettledFailure()
                recomputePreflight()
            }
            .onChange(of: coreFeePerByte) { _, _ in
                clearSettledFailure()
                recomputePreflight()
            }
            .onChange(of: amountDash) { _, _ in
                clearSettledFailure()
                // Typing changes the amount once per key; wait for it to
                // settle so each keystroke is not its own proof query.
                recomputePreflight(afterTypingSettles: true)
            }
            .onReceive(walletManager.$lastPlatformAddressSyncEvent) { event in
                // A sync may have changed what the P2PQKH addresses hold.
                guard event?.result(for: wallet.walletId)?.success == true else { return }
                reloadPostQuantumRecords()
            }
            .onDisappear {
                // Tear down any in-flight preflight when the sheet closes so a
                // late response can't touch a torn-down view's state.
                preflightTask?.cancel()
                preflightTask = nil
            }
            // Block swipe-to-dismiss while a withdrawal is in flight —
            // only the (disabled) Cancel button otherwise gates it, so a
            // swipe could tear the sheet down mid-submit.
            .interactiveDismissDisabled(isSubmitting)
        }
    }

    // MARK: - Sections

    private var coreNotReadySection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Core wallet not ready", systemImage: "exclamationmark.triangle.fill")
                    .foregroundColor(.orange)
                    .font(.headline)
                Text(coreNotReadyReason
                    ?? "The Core (SPV) wallet must be initialized before you can withdraw to an L1 address. Sync the Core wallet and try again.")
                    .font(.callout)
                    .foregroundColor(.secondary)
                Button("Close") { dismiss() }
                    .padding(.top, 4)
            }
        }
        .accessibilityIdentifier("withdrawPlatform.coreNotReadySection")
    }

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

    @ViewBuilder
    private var sourceAccountSection: some View {
        let options = platformAccountOptions
        Section {
            if options.isEmpty {
                Text("No DIP-17 Platform Payment accounts on this wallet yet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Picker("Source Account", selection: $sourceAccountIndex) {
                    Text("Select…").tag(Optional<UInt32>.none)
                    ForEach(options, id: \.accountIndex) { opt in
                        Text("Account #\(opt.accountIndex) — \(formatCredits(opt.totalCredits))")
                            .tag(Optional(opt.accountIndex))
                    }
                }
                .accessibilityIdentifier("withdrawPlatform.sourceAccountPicker")
            }
        } header: {
            Text("Source Account")
        } footer: {
            Text("Credits are withdrawn from this account's addresses, post-quantum ones included.")
        }
    }

    @ViewBuilder
    private var amountSection: some View {
        Section {
            HStack {
                TextField("Full balance", text: $amountDash)
                    .keyboardType(.decimalPad)
                    .disabled(isSubmitting)
                    .accessibilityIdentifier("withdrawPlatform.amountField")
                Text("DASH")
                    .foregroundColor(.secondary)
                // The largest amount Rust reported for this account and fee
                // rate. An empty field stays the separate full-balance
                // withdrawal, which spends every address.
                Button("Max") {
                    // Rust's maximum for an amount, when the last answer has
                    // one; otherwise the empty field, which asks Rust for
                    // the whole balance.
                    if let maximum = shownMaxWithdrawable {
                        amountDash = KeyLimitsFormatting.dashNumber(maximum)
                    } else {
                        amountDash = ""
                    }
                }
                    .buttonStyle(.borderless)
                    .disabled(isSubmitting || (shownMaxWithdrawable == nil && amountDash.isEmpty))
                    .accessibilityIdentifier("withdrawPlatform.maxButton")
            }
            if case .invalid = amountInput {
                Text("Enter an amount in DASH, or leave the field empty.")
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("withdrawPlatform.amountInvalid")
            }
        } header: {
            Text("Amount")
        } footer: {
            Text("Leave empty to withdraw the full balance. With an amount, the wallet chooses which addresses to draw from, and Max fills in the largest amount it can pay.")
        }
    }

    @ViewBuilder
    private var destinationSection: some View {
        Section {
            Picker("Destination", selection: $destinationMode) {
                ForEach(DestinationMode.allCases) { mode in
                    Text(mode.rawValue).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("withdrawPlatform.destinationModePicker")

            switch destinationMode {
            case .myWallet:
                if let addr = myWalletAddress {
                    HStack {
                        Label("Receive Address", systemImage: "arrow.down.circle")
                        Spacer()
                        Text("\(addr.prefix(10))…\(addr.suffix(6))")
                            .font(.system(.body, design: .monospaced))
                            .foregroundColor(.secondary)
                    }
                } else {
                    Text("Resolving a Core receive address…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .external:
                VStack(alignment: .leading, spacing: 4) {
                    TextField("Core L1 address", text: $externalAddress)
                        .textFieldStyle(.roundedBorder)
                        .autocapitalization(.none)
                        .disableAutocorrection(true)
                        .monospaced()
                        .accessibilityIdentifier("withdrawPlatform.externalAddressField")
                    Text("The address is validated for this network on submit.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
        } header: {
            Text("Core L1 Destination")
        } footer: {
            Text("Withdraw to one of your own Core receive addresses, or paste an external Core address.")
        }
    }

    @ViewBuilder
    private var feeSection: some View {
        Section {
            Picker("Fee per byte", selection: $coreFeePerByte) {
                ForEach(Self.validFeeRates, id: \.self) { rate in
                    Text("\(rate) duffs/byte")
                        .tag(rate)
                        .accessibilityIdentifier("withdrawPlatform.feeRate.\(rate)")
                }
            }
            .disabled(isSubmitting)
            .accessibleFormPicker("withdrawPlatform.feePerBytePicker")
        } header: {
            Text("Core Fee Rate")
        } footer: {
            Text("Fee rate for the eventual L1 payout transaction. The protocol only accepts non-zero Fibonacci rates (1, 2, 3, 5, 8, …), so the picker offers exactly those. Default is \(WithdrawalFees.defaultCoreFeePerByte).")
        }
    }

    @ViewBuilder
    private var summarySection: some View {
        Section {
            // Account balance over both address types. Kept as
            // context, but the authoritative payout figure is the preflight's
            // net below.
            accountBalanceRows

            if isCheckingPreflight {
                // A preflight query is in flight (it reads on-chain balances
                // over DAPI). Show a neutral "checking" row rather than the
                // previous result's figures or a stale can't-fund reason, so we
                // never flash a false gate while the fresh answer is loading.
                HStack {
                    ProgressView()
                    Text("Checking withdrawable balance…")
                        .foregroundColor(.secondary)
                }
                .accessibilityIdentifier("withdrawPlatform.checkingPreflight")
            } else if let preflight, preflight.canWithdraw {
                // Rust-owned figures: the amount that leaves Platform for Core
                // and the transition fee reserved on the fee-source input.
                // From protocol version 14 the Core fee comes out of the
                // former, so neither is the L1 payout.
                HStack {
                    Label("Platform Fee (est.)", systemImage: "minus.circle")
                    Spacer()
                    Text(formatCredits(preflight.estimatedFee))
                        .foregroundColor(.secondary)
                }
                HStack {
                    Label("Sent to Core", systemImage: "dollarsign.circle")
                    Spacer()
                    Text(formatCredits(preflight.netWithdrawable))
                        .fontWeight(.semibold)
                        .accessibilityIdentifier("withdrawPlatform.netWithdrawable")
                }
                if let inputCount = preflight.inputCount {
                    HStack {
                        Label("Addresses Used", systemImage: "number")
                        Spacer()
                        Text("\(inputCount)")
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("withdrawPlatform.inputCount")
                    }
                }
                amountRangeRows(preflight)
            } else if sourceAccountIndex != nil, let reason = cantWithdrawReason {
                // A resolved preflight that can't fund (or couldn't confirm):
                // explain why and keep submit disabled. (`cantWithdrawReason` is
                // nil while the preflight is still unresolved, so we don't flash
                // a false negative before the first computation lands.)
                Label(reason, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("withdrawPlatform.cantWithdrawReason")
                if let preflight {
                    amountRangeRows(preflight)
                }
            }
        } header: {
            Text("Summary")
        } footer: {
            Text("The platform-side fee is deducted from these inputs. The amount sent to Core is converted to duffs and paid out on L1; from protocol version 14 the Core fee at \(coreFeePerByte) duffs/byte comes out of it.")
        }
    }

    /// The selected account's credits over both address types, and the
    /// post-quantum part of them when it holds any.
    @ViewBuilder
    private var accountBalanceRows: some View {
        HStack {
            Label("Account Balance", systemImage: "creditcard")
            Spacer()
            Text(formatCredits(selectedSourceAccountCredits))
                .foregroundColor(.secondary)
                .accessibilityIdentifier("withdrawPlatform.accountBalance")
        }
        if selectedSourcePostQuantumCredits > 0 {
            HStack {
                Label("Post-Quantum Part", systemImage: "lock.shield")
                Spacer()
                Text(formatCredits(selectedSourcePostQuantumCredits))
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("withdrawPlatform.postQuantumCredits")
            }
        }
    }

    private func feeNoticeSection(_ notice: String) -> some View {
        Section {
            Label(notice, systemImage: "exclamationmark.circle.fill")
                .font(.callout)
                .foregroundColor(.orange)
                .accessibilityIdentifier("withdrawPlatform.feeChangedNotice")
        }
    }

    private func paymentFailureSection(_ failure: PaymentFailure) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                Label(failure.title, systemImage: "exclamationmark.triangle.fill")
                    .foregroundColor(failure.holdsSlot ? .orange : .red)
                    .font(.headline)
                Text(failure.message)
                    .font(.callout)
                    .foregroundColor(.secondary)
            }
            .accessibilityIdentifier("withdrawPlatform.paymentFailure")
            ReleasePaymentHoldButton(failure: failure) {
                paymentFailure = nil
            }
        }
    }

    /// The range Rust reported for a requested amount, at full credit
    /// precision so the text shown can be typed back into the field. Shown
    /// only when the amount preflight reported it.
    @ViewBuilder
    private func amountRangeRows(
        _ preflight: ManagedPlatformAddressWallet.WithdrawalPreflight
    ) -> some View {
        if let minimum = preflight.minWithdrawable {
            HStack {
                Label("Minimum", systemImage: "arrow.down.to.line")
                Spacer()
                Text(formatCreditsAsDash(minimum))
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("withdrawPlatform.minWithdrawable")
            }
        }
        if let maximum = preflight.maxWithdrawable {
            HStack {
                Label("Maximum", systemImage: "arrow.up.to.line")
                Spacer()
                Text(formatCreditsAsDash(maximum))
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("withdrawPlatform.maxWithdrawable")
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isSubmitting {
                        ProgressView()
                        Text("Withdrawing…")
                    } else {
                        Text("Withdraw")
                    }
                    Spacer()
                }
                .foregroundColor(.white)
            }
            .frame(maxWidth: .infinity)
            .listRowBackground(Color.accentColor)
            .disabled(isSubmitting)
            .accessibilityIdentifier("withdrawPlatform.submitButton")
        }
    }

    private var successSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Withdrawal submitted", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                Text("The withdrawal was submitted. Credits will arrive on L1 once the payout is processed; balances are resyncing.")
                    .font(.callout)
                    .foregroundColor(.secondary)
                if let saveWarning {
                    Label(saveWarning, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("withdrawPlatform.saveWarning")
                }
                Button {
                    dismiss()
                } label: {
                    Text("Done").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .padding(.top, 4)
            }
        }
    }

    // MARK: - Derived

    private struct PlatformAccountOption {
        let accountIndex: UInt32
        let totalCredits: UInt64
        /// The part of `totalCredits` proven on P2PQKH addresses.
        let postQuantumCredits: UInt64
    }

    /// What `preflight` is asked for: the account, the amount field and the
    /// Core fee rate.
    private struct WithdrawRequest: Equatable {
        let accountIndex: UInt32
        let amount: AmountInput
        let coreFeePerByte: UInt32
    }

    /// Source accounts: the DIP-17 PlatformPayment (`accountType == 14`)
    /// accounts on the **default key class** (`keyClass == 0`), which is the
    /// account Rust resolves the withdraw source to, and any account the
    /// wallet holds P2PQKH addresses in.
    ///
    /// The balance shown counts both address types (`OwnPlatformFunds`).
    /// The classical part sums the account's P2PKH rows that clear the
    /// chain's per-input minimum (`balance >= threshold`), since Rust drops
    /// the rows below it; the post-quantum part is what the last proofs
    /// showed. It is for display and for the default selection only: what
    /// can be withdrawn is the preflight's answer.
    private var platformAccountOptions: [PlatformAccountOption] {
        // With the floor unresolved (`nil`) no classical row is counted: an
        // unknown floor is not a numeric default.
        let threshold = minInputAmount ?? UInt64.max
        let accountIndexes = Set(
            allAccounts
                .filter { $0.wallet.walletId == wallet.walletId }
                .filter { $0.accountType == 14 && $0.keyClass == 0 }
                .map(\.accountIndex)
        )
        let classical: [OwnPlatformFunds.Entry] = allPlatformAddresses
            .filter {
                $0.walletId == wallet.walletId
                    && accountIndexes.contains($0.accountIndex)
                    && $0.account?.keyClass == 0
                    && $0.balance >= threshold
            }
            .map { (accountIndex: $0.accountIndex, credits: $0.balance) }
        let funds = OwnPlatformFunds.byAccount(
            classical: classical,
            postQuantum: OwnPlatformFunds.postQuantumEntries(postQuantumRecords)
        )
        return accountIndexes.union(funds.keys).sorted().map { accountIndex in
            PlatformAccountOption(
                accountIndex: accountIndex,
                totalCredits: funds[accountIndex]?.total ?? 0,
                postQuantumCredits: funds[accountIndex]?.postQuantum ?? 0
            )
        }
    }

    private var selectedSourceAccountCredits: UInt64 {
        guard let idx = sourceAccountIndex else { return 0 }
        return platformAccountOptions.first(where: { $0.accountIndex == idx })?.totalCredits ?? 0
    }

    private var selectedSourcePostQuantumCredits: UInt64 {
        guard let idx = sourceAccountIndex else { return 0 }
        return platformAccountOptions.first(where: { $0.accountIndex == idx })?.postQuantumCredits ?? 0
    }

    /// The request the form states now, `nil` without a source account or
    /// with an amount that is not one.
    private var currentRequest: WithdrawRequest? {
        guard let accountIndex = sourceAccountIndex else { return nil }
        let amount = amountInput
        guard amount != .invalid else { return nil }
        return WithdrawRequest(accountIndex: accountIndex, amount: amount, coreFeePerByte: coreFeePerByte)
    }

    /// The last preflight with the request it answered. Its fee is the
    /// withdrawal's limit for that request alone.
    /// Rust's maximum for the account and fee rate the form shows now;
    /// `nil` while the last answer is for another account or rate.
    private var shownMaxWithdrawable: UInt64? {
        guard let preflight, let preflightRequest, let currentRequest,
              preflightRequest.accountIndex == currentRequest.accountIndex,
              preflightRequest.coreFeePerByte == currentRequest.coreFeePerByte
        else { return nil }
        return preflight.maxWithdrawable
    }

    private var review: PlatformSpendReview<WithdrawRequest>? {
        guard let preflight, let preflightRequest else { return nil }
        return PlatformSpendReview(
            request: preflightRequest,
            canSpend: preflight.canWithdraw,
            feeCredits: preflight.estimatedFee,
            reason: preflight.reason
        )
    }

    /// The fee rate to submit. The picker constrains `coreFeePerByte` to a
    /// protocol-valid (non-zero Fibonacci) value within the app ceiling, so
    /// this is always non-nil; kept Optional so `canSubmit`/`submit()` read
    /// unchanged and stay robust if the binding is ever widened.
    private var parsedFeePerByte: UInt32? {
        Self.validFeeRates.contains(coreFeePerByte) ? coreFeePerByte : nil
    }

    /// What the amount field asks for.
    private enum AmountInput: Equatable {
        /// Empty field: withdraw the full balance.
        case fullBalance
        /// Exactly this many credits.
        case credits(UInt64)
        /// Not a positive DASH amount.
        case invalid
    }

    /// Exact decimal → credits conversion of the amount field, without
    /// passing through `Double`; "." and the locale's decimal separator are
    /// both read. Whether the amount can be withdrawn is Rust's call (the
    /// preflight).
    private var amountInput: AmountInput {
        let raw = amountDash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty else { return .fullBalance }
        guard let credits = KeyLimitsFormatting.credits(fromDash: raw), credits > 0 else {
            return .invalid
        }
        return .credits(credits)
    }

    /// Resolved Core destination address for the current mode.
    private var resolvedCoreAddress: String? {
        switch destinationMode {
        case .myWallet:
            return myWalletAddress
        case .external:
            let trimmed = externalAddress.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
    }

    private var canSubmit: Bool {
        guard
            !isSubmitting,
            // While a preflight is in flight the current `preflight` may be
            // stale (a previous account/fee), so keep the gate closed until the
            // fresh result lands — otherwise a fast tap during a refresh could
            // submit against outdated figures.
            !isCheckingPreflight,
            coreReady == true,
            sourceAccountIndex != nil,
            // The authoritative gate: the Rust-owned preflight must have
            // resolved AND reported the account can fund the withdrawal. This
            // supersedes the old raw `selectedSourceAccountCredits > 0` check —
            // it inherently accounts for dust + the transition fee + the
            // minimum withdrawal amount, so a small-but-non-dust account that
            // can't cover the fee (the bug this fixes) never enables submit.
            // An unresolved or thrown preflight (`nil`) keeps the gate closed,
            // so we never *under*-gate.
            preflight?.canWithdraw == true,
            // The fee shown must be the one of the request as it stands: it
            // is the limit the withdrawal is given.
            review?.feeLimit(for: currentRequest) != nil,
            // A withdrawal that may have gone through is never offered again
            // from this form.
            PaymentFailure.permitsFreshPayment(after: paymentFailure),
            parsedFeePerByte != nil,
            let addr = resolvedCoreAddress, !addr.isEmpty
        else { return false }
        return true
    }

    /// Human-readable reason the selected account can't withdraw right now, or
    /// `nil` when the preflight is unresolved or the account CAN withdraw. Used
    /// only for display; the authoritative gate is `preflight?.canWithdraw`.
    ///
    /// The reason is the Rust side's own message, surfaced verbatim through
    /// `WithdrawalPreflight.reason`. Rust is the single source of the
    /// classification — both the permanent can't-fund cases (dust-only,
    /// fee/minimum headroom, too many inputs, above the maximum withdrawal) and
    /// the transient "couldn't confirm balances right now" network/proof case,
    /// which is retryable. Swift must NOT re-derive it from balances, which
    /// would mean mirroring protocol decisions on the wrong side of the FFI
    /// boundary. The generic fallback covers only the unexpected case where a
    /// `canWithdraw == false` result arrives without a message.
    private var cantWithdrawReason: String? {
        guard let preflight, !preflight.canWithdraw else { return nil }
        return preflight.reason ?? "This account can't withdraw right now."
    }

    // MARK: - Actions

    private func autoSelectDefaults() {
        if sourceAccountIndex == nil {
            sourceAccountIndex = platformAccountOptions
                .first(where: { $0.totalCredits > 0 })?.accountIndex
                ?? platformAccountOptions.first?.accountIndex
        }
        if destinationMode == .myWallet {
            resolveMyWalletAddress()
        }
    }

    /// Gate the whole flow on the Core (SPV) wallet being usable.
    ///
    /// This must be a NON-mutating probe: it runs on every sheet open, so
    /// anything with a side effect would churn wallet state just from the
    /// user glancing at the sheet. `coreWallet()` (`platform_wallet_get_core`)
    /// already throws if the Core side isn't initialized, and `network()` is
    /// a lock-free read that succeeds whenever the handle is live — together
    /// they confirm the Core wallet is acquirable and answering without
    /// touching the BIP-44 receive pool.
    ///
    /// The earlier implementation probed `nextReceiveAddress`, but that FFI
    /// passes `advance = true` (`CoreWallet::next_receive_address_for_account`,
    /// rs-platform-wallet/src/wallet/core/wallet.rs:103), so every readiness
    /// check ADVANCED the external pool — opening the sheet repeatedly burned
    /// receive addresses. The Core wallet FFI surface has no non-advancing
    /// "peek" or "is account present" call, so we gate on `network()` here
    /// and only consume an address when the user actually needs a My-Wallet
    /// destination (see `resolveMyWalletAddress`, which caches its one fetch).
    private func checkCoreReady() {
        guard let managedHolder = walletManager.wallet(for: wallet.walletId) else {
            coreReady = false
            coreNotReadyReason = "Wallet handle not found in the wallet manager."
            return
        }
        do {
            let core = try managedHolder.coreWallet()
            _ = try core.network()
            coreReady = true
        } catch {
            coreReady = false
            coreNotReadyReason = "Core wallet is not ready: \(error.localizedDescription)"
        }
    }

    /// Resolve the chain's per-input minimum (`min_input_amount`) once from
    /// the wallet's current platform version (version-locked, read on the
    /// Rust side). Called on appear. On any failure we leave
    /// `minInputAmount == nil`, which keeps the withdrawable total at 0 and
    /// the submit gate closed — a deliberately conservative fallback that
    /// never *under*-gates (see the `minInputAmount` doc comment).
    private func resolveMinInputAmount() {
        guard minInputAmount == nil else { return }
        guard let managedHolder = walletManager.wallet(for: wallet.walletId) else { return }
        do {
            let addressWallet = try managedHolder.platformAddressWallet()
            minInputAmount = try addressWallet.minInputAmount()
        } catch {
            // Leave nil: gate stays closed until a later appearance resolves it.
            minInputAmount = nil
        }
    }

    /// Recompute the Rust-owned withdrawal preflight for the currently selected
    /// source account at the current fee rate, storing it in `preflight`.
    ///
    /// Called on appear and whenever `sourceAccountIndex` / `coreFeePerByte`
    /// changes — never on a hot per-render path. `preflightWithdrawal` now
    /// issues a DAPI proof query to read authoritative on-chain balances (see
    /// its doc), so it is `async` and MUST run off the main actor; this method
    /// launches a `Task` that awaits it and assigns state back on the
    /// MainActor.
    ///
    /// **Cancel-and-replace.** Because responses can arrive out of order (the
    /// fee slider fires rapidly), we cancel any in-flight `preflightTask`
    /// before launching the next and ignore a task's own result once it's been
    /// cancelled — otherwise a slow response for the previous input could
    /// clobber a newer one. `isCheckingPreflight` keeps `canSubmit` closed and
    /// shows a neutral "checking" row while the fresh result loads, so we never
    /// enable submit against stale figures or flash a false can't-fund reason.
    ///
    /// When no source account is selected we clear the result (`nil`), which
    /// keeps `canSubmit` closed. A thrown preflight (bad handle / missing
    /// account — a structural failure, NOT a "can't fund") also clears it,
    /// resolving gracefully by leaving submit disabled rather than enabling on
    /// a guess. Both "can't fund" and a transient "can't confirm right now"
    /// (network/proof failure) are normal non-throwing results with
    /// `canWithdraw == false` and a `reason`.
    private func recomputePreflight(afterTypingSettles: Bool = false) {
        // Cancel any in-flight query so its result can't land after ours.
        preflightTask?.cancel()

        // No source account, or an amount that is not one (the amount
        // section says why): nothing to ask Rust about.
        guard let request = currentRequest,
            let managedHolder = walletManager.wallet(for: wallet.walletId)
        else {
            preflightTask = nil
            isCheckingPreflight = false
            preflight = nil
            preflightRequest = nil
            return
        }

        // The signer the withdrawal will be given: Rust asks it which P2PKH
        // addresses it can sign for.
        let signer = makeSigner()
        isCheckingPreflight = true
        preflightTask = Task { @MainActor in
            if afterTypingSettles {
                // The next keystroke cancels this task during the wait.
                try? await Task.sleep(for: .milliseconds(350))
                guard !Task.isCancelled else { return }
            }
            let result: ManagedPlatformAddressWallet.WithdrawalPreflight?
            do {
                let addressWallet = try managedHolder.platformAddressWallet()
                result = try await Self.runPreflight(addressWallet, request: request, signer: signer)
            } catch {
                // Structural failure (bad handle / missing account): leave
                // submit disabled (don't under-gate). Transient network/proof
                // errors don't reach here — the FFI reports those as a
                // non-throwing `canWithdraw == false` with a reason.
                result = nil
            }
            // A newer input change already superseded this query; drop the
            // result so it can't clobber the fresher one still in flight.
            guard !Task.isCancelled else { return }
            preflight = result
            preflightRequest = result == nil ? nil : request
            isCheckingPreflight = false
        }
    }

    /// The Rust preflight for what the amount field asks for: the full
    /// balance, or a requested amount, with the addresses of both types
    /// counted. No mnemonic is read.
    private static func runPreflight(
        _ addressWallet: ManagedPlatformAddressWallet,
        request: WithdrawRequest,
        signer: KeychainSigner
    ) async throws -> ManagedPlatformAddressWallet.WithdrawalPreflight {
        if case .credits(let credits) = request.amount {
            return try await addressWallet.preflightWithdrawalWithP2pqkh(
                accountIndex: request.accountIndex,
                amountCredits: credits,
                coreFeePerByte: request.coreFeePerByte,
                signer: signer
            )
        }
        return try await addressWallet.preflightWithdrawalWithP2pqkh(
            accountIndex: request.accountIndex,
            coreFeePerByte: request.coreFeePerByte,
            signer: signer
        )
    }

    private func makeSigner() -> KeychainSigner {
        KeychainSigner(
            modelContainer: modelContext.container,
            network: wallet.network ?? platformState.currentNetwork
        )
    }

    /// Read the wallet's P2PQKH records again for the balances shown. No
    /// network call and no mnemonic.
    private func reloadPostQuantumRecords() {
        postQuantumRecords = OwnPlatformFunds.postQuantumRecords(
            walletManager: walletManager, walletId: wallet.walletId)
    }

    /// A refusal with nothing sent spoke for the request as it was; it goes
    /// once the request changes. One that may have gone through stays.
    private func clearSettledFailure() {
        feeNotice = nil
        if let failure = paymentFailure, !failure.holdsSlot {
            paymentFailure = nil
        }
    }

    /// Resolve a Core receive address for the "My Wallet" destination and
    /// cache it in `myWalletAddress` for the sheet's lifetime.
    ///
    /// `core.nextReceiveAddress(accountIndex:)` ADVANCES the BIP-44 external
    /// pool (`advance = true` on the Rust side), so it must be called at most
    /// once per sheet session and only when the user actually needs a
    /// My-Wallet destination — never as a readiness probe (see
    /// `checkCoreReady`). The `myWalletAddress == nil` guard makes repeated
    /// calls (e.g. toggling the destination segment back to My Wallet)
    /// no-ops, so open/cancel/toggle consumes exactly one receive address,
    /// not one per interaction. Only invoked from `autoSelectDefaults`
    /// (when the default My-Wallet mode is active) and the destination-mode
    /// `onChange` when switching back to My Wallet.
    private func resolveMyWalletAddress() {
        guard myWalletAddress == nil else { return }
        guard let managedHolder = walletManager.wallet(for: wallet.walletId) else { return }
        do {
            let core = try managedHolder.coreWallet()
            myWalletAddress = try core.nextReceiveAddress(accountIndex: 0)
        } catch {
            // Leave nil; the destination section shows the resolving
            // placeholder and Core-readiness gating handles the rest.
            myWalletAddress = nil
        }
    }

    private func submit() {
        guard !isSubmitting else { return }
        guard PaymentFailure.permitsFreshPayment(after: paymentFailure) else { return }
        Keyboard.close()
        guard
            parsedFeePerByte != nil,
            let coreAddress = resolvedCoreAddress,
            let request = currentRequest,
            let confirmed = preflight,
            // The fee the user saw for this request; Rust refuses a
            // withdrawal that would keep more.
            let feeLimit = review?.feeLimit(for: request)
        else { return }

        let managedHolder = walletManager.wallet(for: wallet.walletId)
        guard let managedHolder else {
            submitError = SubmitError(message: "Wallet handle not found in the wallet manager.")
            return
        }
        let addressWallet: ManagedPlatformAddressWallet
        do {
            addressWallet = try managedHolder.platformAddressWallet()
        } catch {
            submitError = SubmitError(message: "Couldn't acquire platform-address wallet: \(error.localizedDescription)")
            return
        }

        let signer = makeSigner()

        isSubmitting = true
        paymentFailure = nil
        feeNotice = nil
        Task {
            defer { isSubmitting = false }
            // Consent guard: the figures on this sheet come from the last
            // `preflight`, but balances can change while the sheet is open
            // (the background address sync), and the withdrawal re-plans
            // against CURRENT balances. Re-run the same Rust preflight now
            // and require it to match what the user confirmed; on drift,
            // refresh the display and block instead of withdrawing an amount
            // the user never saw. Nothing is signed here, so a failure of
            // this step is not a failed payment.
            let latest: ManagedPlatformAddressWallet.WithdrawalPreflight
            do {
                latest = try await Self.runPreflight(addressWallet, request: request, signer: signer)
            } catch {
                submitError = SubmitError(message: PlatformRefusalText.describe(error))
                return
            }
            guard latest.canWithdraw,
                latest.netWithdrawable == confirmed.netWithdrawable,
                latest.estimatedFee == confirmed.estimatedFee
            else {
                // The pickers stay live while this runs: keep the figures
                // only if they are still for what the form asks.
                if request == currentRequest {
                    preflightTask?.cancel()
                    preflight = latest
                    preflightRequest = request
                }
                submitError = SubmitError(
                    message: "The withdrawable balance changed while this sheet was open. "
                        + "Review the updated amount, then tap Withdraw again."
                )
                return
            }
            do {
                let updated = try await Self.runWithdrawal(
                    addressWallet,
                    request: request,
                    coreAddress: coreAddress,
                    maxFeeCredits: feeLimit,
                    signer: signer
                )
                // The withdrawal has ALREADY succeeded on-chain here.
                // Persist the drained balances Rust just reported BEFORE
                // the resync so SwiftData stops showing the consumed
                // inputs as spendable in the gap before `performSync()`
                // catches up. Mirrors the BLAST persister callback's
                // upsert shape (`persistAddressBalances`).
                //
                // A local save failure must NOT mark the withdrawal as
                // failed (it succeeded; `performSync()` below corrects
                // balances regardless) — but it must not be swallowed
                // either. Surface it as a non-fatal caveat on the success
                // screen rather than the hard error alert.
                do {
                    try persistUpdatedBalances(updated)
                } catch {
                    saveWarning = "Submitted successfully, but local balances "
                        + "couldn't be updated — they'll refresh on the next "
                        + "sync: \(error.localizedDescription)"
                }
                // `updated` never names a P2PQKH address; read those again.
                reloadPostQuantumRecords()
                await platformBalanceSyncService.performSync()
                reloadPostQuantumRecords()
                didSucceed = true
            } catch {
                showWithdrawalFailure(error)
            }
        }
    }

    /// The withdrawal the request asks for, refused by Rust when its fee
    /// would be above `maxFeeCredits`.
    private static func runWithdrawal(
        _ addressWallet: ManagedPlatformAddressWallet,
        request: WithdrawRequest,
        coreAddress: String,
        maxFeeCredits: UInt64,
        signer: KeychainSigner
    ) async throws -> [ManagedPlatformAddressWallet.UpdatedBalance] {
        if case .credits(let credits) = request.amount {
            return try await addressWallet.withdrawWithP2pqkh(
                accountIndex: request.accountIndex,
                coreAddress: coreAddress,
                amountCredits: credits,
                coreFeePerByte: request.coreFeePerByte,
                maxFeeCredits: maxFeeCredits,
                signer: signer
            )
        }
        return try await addressWallet.withdrawWithP2pqkh(
            accountIndex: request.accountIndex,
            coreAddress: coreAddress,
            coreFeePerByte: request.coreFeePerByte,
            maxFeeCredits: maxFeeCredits,
            signer: signer
        )
    }

    /// Present a failed withdrawal. A fee above the limit sent nothing: say
    /// so and ask Rust for the fee again, for the user to confirm. Any other
    /// SDK error is shown by Rust's payment class, which also decides
    /// whether the form may withdraw again.
    private func showWithdrawalFailure(_ error: Error) {
        if PlatformSpendRefusal.isFeeAboveLimit(error) {
            feeNotice = PlatformRefusalText.describe(error)
            recomputePreflight()
        } else if let classified = PaymentFailure.ofPayment(error) {
            paymentFailure = classified
        } else {
            submitError = SubmitError(message: PlatformRefusalText.describe(error))
        }
    }

    /// Apply the per-address `UpdatedBalance`s from a withdrawal's Rust
    /// changeset to the matching `PersistentPlatformAddress` rows. Scoped
    /// to this wallet and matched by 20-byte `addressHash`, mirroring the
    /// BLAST `persistAddressBalances` callback so the row state is
    /// consistent whether it lands from here or from the next sync round.
    ///
    /// Throws the SwiftData `save()` error to the caller rather than
    /// swallowing it with `try?`. The caller has already confirmed the
    /// on-chain withdrawal succeeded, so it routes this to a non-fatal
    /// caveat (NOT the failure path) — the withdrawal stands and the next
    /// sync reconciles balances regardless.
    private func persistUpdatedBalances(
        _ updated: [ManagedPlatformAddressWallet.UpdatedBalance]
    ) throws {
        guard !updated.isEmpty else { return }
        let walletId = wallet.walletId
        for entry in updated {
            let hash = entry.hash
            let descriptor = FetchDescriptor<PersistentPlatformAddress>(
                predicate: #Predicate {
                    $0.walletId == walletId && $0.addressHash == hash
                }
            )
            guard let row = try? modelContext.fetch(descriptor).first else { continue }
            row.balance = entry.balance
            row.nonce = entry.nonce
            if entry.balance > 0 || entry.nonce > 0 {
                row.isUsed = true
            }
            row.lastUpdated = Date()
        }
        try modelContext.save()
    }

    // MARK: - Helpers

    private func formatCredits(_ credits: UInt64) -> String {
        let dash = Double(credits) / Self.creditsPerDash
        return String(format: "%.6f DASH", dash)
    }

    private func hexShort(_ data: Data) -> String {
        let hex = data.map { String(format: "%02x", $0) }.joined()
        return hex.count > 12 ? "\(hex.prefix(6))…\(hex.suffix(6))" : hex
    }
}

// MARK: - Submit error wrapper

private struct SubmitError: Identifiable {
    let id = UUID()
    let message: String
}
