// TransferPlatformAddressView.swift
// SwiftExampleApp
//
// Production (wallet-signed) UI for ADDR-02: transfer credits between
// Platform (DIP-17) addresses. Mirrors the shape of
// `FundFromAssetLockPlatformAddressView` (Source → Destination → Amount
// → Submit) and drives `ManagedPlatformAddressWallet.transferWithP2pqkh(...)`
// end-to-end with a `KeychainSigner`: Rust draws from the account's
// post-quantum (P2PQKH) addresses as well as its P2PKH ones. The fee shown
// is Rust's preflight (`preflightTransferWithP2pqkh`), and the transfer is
// refused when it would keep more.
//
// No private keys are ever entered here. Input selection (Auto),
// the `Σ inputs == Σ outputs` balancing, fee strategy, nonce
// selection, and signing all happen inside the Rust `platform-wallet`
// crate via the FFI wrapper — the only thing this view decides is the
// source account, the amount, and the destination address. The
// credit-balance model leaves surplus on the source addresses, so
// there is no change address to pick. Contrast with the raw
// `TransferAddressFundsView` debug form, which pastes a 64-char
// private key.

import SwiftUI
import SwiftDashSDK
import SwiftData

struct TransferPlatformAddressView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState
    @EnvironmentObject var platformBalanceSyncService: PlatformBalanceSyncService

    /// Wallet whose DIP-17 platform-payment accounts/addresses this
    /// transfer operates on.
    let wallet: PersistentWallet

    @Query private var allAccounts: [PersistentAccount]
    @Query private var allPlatformAddresses: [PersistentPlatformAddress]

    // MARK: - Selection state

    private enum DestinationMode: String, CaseIterable, Identifiable {
        case ownWallet = "My Wallet"
        case external = "External"
        var id: String { rawValue }
    }

    @State private var sourceAccountIndex: UInt32? = nil
    @State private var destinationMode: DestinationMode = .ownWallet
    /// Selected own-wallet recipient when mode == .ownWallet, as the
    /// address's storage bytes (21 for a P2PKH row, 33 for the wallet's own
    /// P2PQKH address).
    @State private var selectedRecipient: Data? = nil
    /// Pasted/scanned external recipient: a bech32m Platform address of any
    /// type, or a bare 20-byte P2PKH hash in hex.
    @State private var externalRecipientText: String = ""
    /// The wallet's own P2PQKH address to receive at in the source account,
    /// when Rust offers one: it does from protocol version 16, where credits
    /// can arrive at it. `nil` otherwise, and the picker then lists the
    /// P2PKH rows alone, as before.
    @State private var ownPostQuantumAddress: ManagedPlatformAddressWallet.P2pqkhAddress? = nil
    @State private var amountDash: String = "0.0001"

    /// Per-input minimum credit amount (`min_input_amount`) the chain
    /// enforces for address-funds transitions, resolved from the wallet's
    /// current platform version via
    /// `ManagedPlatformAddressWallet.minInputAmount()` once on appear. The
    /// Rust Auto selector drops any funded P2PKH address below this floor,
    /// so the classical part of the per-account total sums only balances
    /// `>=` it, and the collision check treats only those as inputs.
    ///
    /// `nil` until resolved (or if resolution fails). No numeric default
    /// stands in for it (that would mirror a protocol constant): the
    /// classical part then reads `0`. Whether the account can fund a
    /// transfer is the preflight's answer, not this figure's.
    @State private var minInputAmount: UInt64? = nil

    /// Per-output minimum credit amount (`min_output_amount`) the chain
    /// enforces for address-funds transitions, resolved from the wallet's
    /// current platform version via
    /// `ManagedPlatformAddressWallet.minOutputAmount()` once on appear. An
    /// address-funds transfer sends exactly one output, and DPP rejects any
    /// output below this floor (currently 500,000 credits), so a small amount
    /// that clears `parsedCredits > 0` would still fail structure validation
    /// after submit. The submit gate and the amount footer must enforce
    /// `credits >= this` so the button reflects what DPP will accept.
    ///
    /// `nil` until resolved (or if resolution fails). Same safe pattern as
    /// `minInputAmount`: an unresolved floor keeps the gate CLOSED
    /// (`canSubmit` requires it to be known) rather than substituting a
    /// numeric default — a fallback like `0` would re-open the gate for a
    /// sub-minimum amount DPP rejects, and hardcoding the `500_000` protocol
    /// constant would violate the no-Swift-mirror rule. This never
    /// *under*-gates: when unknown, submit simply stays disabled until the
    /// version-locked floor loads.
    @State private var minOutputAmount: UInt64? = nil

    /// The wallet's P2PQKH address records as Rust holds them, for the
    /// balances shown. Read on appear, after a sync and after a transfer.
    @State private var postQuantumRecords: [ManagedPlatformAddressWallet.P2pqkhAddressRecord] = []

    // MARK: - Preflight state

    /// Rust's preflight of the request in `preflightRequest`: the fee the
    /// transfer would keep, the most that could be sent, and the reason when
    /// the account cannot fund it. `nil` until one has answered.
    @State private var preflight: ManagedPlatformAddressWallet.TransferPreflight? = nil
    /// The request `preflight` (or `preflightError`) answered.
    @State private var preflightRequest: TransferRequest? = nil
    /// Why the preflight of `preflightRequest` could not run.
    @State private var preflightError: String? = nil
    /// The in-flight preflight, cancelled and replaced when the request
    /// changes, so a slow answer cannot land over a newer one.
    @State private var preflightTask: Task<Void, Never>? = nil
    @State private var isCheckingPreflight = false
    /// Shown after Rust refused a transfer whose fee rose above the one
    /// this sheet showed; the preflight then runs again for the new fee.
    @State private var feeNotice: String? = nil

    // MARK: - Submit state

    @State private var submitError: SubmitError? = nil
    /// A failed transfer as Rust classed it. While it says the payment may
    /// have gone through, the form offers no second transfer.
    @State private var paymentFailure: PaymentFailure? = nil
    @State private var isSubmitting = false
    @State private var didSucceed = false
    /// Non-fatal caveat shown on the success screen when the transfer
    /// succeeded on-chain but the local SwiftData balance write failed.
    /// The transfer itself is NOT a failure (the `performSync()` that runs
    /// right after corrects balances regardless), so this must not be
    /// surfaced as `submitError` — but it must not be silently swallowed
    /// either.
    @State private var saveWarning: String? = nil

    /// 1e11 credits per DASH. Matches `CreateIdentityView`. Integer so
    /// the amount→credits conversion is exact — binary floating point
    /// can't represent every credit value at the 1e11 boundary, and a
    /// value-transfer path must not round the user's intended amount.
    private static let creditsPerDash: UInt64 = 100_000_000_000
    /// Number of fractional decimal digits in one DASH worth of credits
    /// (1e11 = 11 zeros). Anything finer than 1e-11 DASH is sub-credit
    /// and rejected rather than truncated.
    private static let creditFractionDigits = 11

    var body: some View {
        NavigationStack {
            Form {
                if didSucceed {
                    successSection
                } else {
                    walletSection
                    sourceAccountSection
                    destinationSection
                    amountSection
                    reviewSection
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
            .navigationTitle("Transfer Platform Credits")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSubmitting)
                }
            }
            .alert(item: $submitError) { err in
                Alert(
                    title: Text("Could not transfer credits"),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
            .onAppear {
                resolveMinInputAmount()
                resolveMinOutputAmount()
                reloadPostQuantumRecords()
                autoSelectDefaults()
                recomputePreflight()
            }
            .task(id: sourceAccountIndex) {
                await loadOwnPostQuantumAddress()
            }
            // A refusal with nothing sent spoke for the request as it was;
            // it goes once the request changes. One that may have gone
            // through stays.
            .onChange(of: resolvedDestination) { _, _ in clearSettledFailure() }
            .onChange(of: externalRecipientText) { _, _ in clearSettledFailure() }
            .onChange(of: amountDash) { _, _ in clearSettledFailure() }
            // The preflight makes a proof query: ask again only when the
            // request itself changed, once typing has settled.
            .onChange(of: currentRequest) { _, _ in
                feeNotice = nil
                recomputePreflight(afterTypingSettles: true)
            }
            .onReceive(walletManager.$lastPlatformAddressSyncEvent) { event in
                // A sync may have changed what the P2PQKH addresses hold.
                guard event?.result(for: wallet.walletId)?.success == true else { return }
                reloadPostQuantumRecords()
            }
            .onDisappear {
                preflightTask?.cancel()
                preflightTask = nil
            }
            // Block swipe-to-dismiss while a transfer is in flight — only
            // the (disabled) Cancel button otherwise gates it, so a swipe
            // could tear the sheet down mid-submit.
            .interactiveDismissDisabled(isSubmitting)
        }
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
                .accessibilityIdentifier("transferPlatform.sourceAccountPicker")
                .onChange(of: sourceAccountIndex) { _, _ in
                    selectedRecipient = nil
                    ownPostQuantumAddress = nil
                    autoSelectRecipient()
                }
                if selectedSourcePostQuantumCredits > 0 {
                    HStack {
                        Label("Post-Quantum Part", systemImage: "lock.shield")
                        Spacer()
                        Text(formatCredits(selectedSourcePostQuantumCredits))
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("transferPlatform.postQuantumCredits")
                    }
                }
            }
        } header: {
            Text("Source Account")
        } footer: {
            Text("Platform Payment account funding the transfer. Picker shows its current credit balance, post-quantum addresses included.")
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
            .accessibilityIdentifier("transferPlatform.destinationModePicker")

            switch destinationMode {
            case .ownWallet:
                let options = ownWalletRecipientCandidates
                if options.isEmpty && ownPostQuantumAddress == nil {
                    Text("No other addresses available on this wallet to receive credits. Sync first or add funds.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                } else {
                    Picker("Recipient", selection: $selectedRecipient) {
                        Text("Select…").tag(Optional<Data>.none)
                        if let postQuantum = ownPostQuantumAddress {
                            Text("Post-quantum — \(postQuantum.bech32m.prefix(14))…")
                                .tag(Optional(postQuantum.destination.storageBytes))
                        }
                        ForEach(options, id: \.addressHash) { row in
                            Text("Addr #\(row.addressIndex) — \(row.address.prefix(12))…")
                                .tag(Optional(PlatformRecipientInput.p2pkhStorageBytes(hash: row.addressHash)))
                        }
                    }
                    .accessibilityIdentifier("transferPlatform.recipientPicker")
                }
            case .external:
                VStack(alignment: .leading, spacing: 4) {
                    TextField("Platform address, or a 20-byte hash in hex", text: $externalRecipientText)
                        .textFieldStyle(.roundedBorder)
                        .autocapitalization(.none)
                        .disableAutocorrection(true)
                        .monospaced()
                        .accessibilityIdentifier("transferPlatform.externalHashField")
                    if !externalRecipientText.isEmpty && parsedExternalRecipient == nil {
                        Text("Enter a Platform address of this network, or exactly 40 hexadecimal characters.")
                            .font(.caption)
                            .foregroundColor(.red)
                    }
                }
            }
        } header: {
            Text("Destination Address")
        } footer: {
            Text("Send to another address on this wallet, or paste a Platform address of any type (a bare 20-byte hash is read as P2PKH). From protocol version 16 only post-quantum addresses can be credited; the wallet refuses any other before anything is sent. Surplus stays on the source addresses — there's no change address to pick.")
        }
    }

    @ViewBuilder
    private var amountSection: some View {
        Section {
            HStack {
                TextField("Amount", text: $amountDash)
                    .keyboardType(.decimalPad)
                    .textFieldStyle(.roundedBorder)
                    .disabled(isSubmitting)
                    .accessibilityIdentifier("transferPlatform.amountField")
                Text("DASH")
                    .foregroundColor(.secondary)
                // The most Rust said this account can send to the
                // destination, the fee kept on top.
                Button("Max") {
                    if let maximum = shownMaxSendable {
                        amountDash = KeyLimitsFormatting.dashNumber(maximum)
                    }
                }
                .buttonStyle(.borderless)
                .disabled(isSubmitting || shownMaxSendable == nil)
                .accessibilityIdentifier("transferPlatform.maxButton")
            }
        } header: {
            Text("Amount")
        } footer: {
            amountFooter
        }
    }

    @ViewBuilder
    private var amountFooter: some View {
        if let credits = parsedCredits {
            // Only shown once the floor has resolved (`minOutputAmount`
            // non-nil) so we never claim a minimum we haven't read.
            if let minOutput = minOutputAmount, credits < minOutput {
                Text("Minimum transfer is \(formatCredits(minOutput)). Increase the amount to at least that.")
                    .foregroundColor(.red)
            } else {
                Text("\(formatCredits(credits)) will be transferred. The fee is taken from the source balance on top.")
            }
        } else {
            Text("Enter an amount in DASH.")
        }
    }

    /// What Rust's preflight said about the request as it stands: the fee
    /// and the limit, or why the account cannot fund it.
    @ViewBuilder
    private var reviewSection: some View {
        if currentRequest != nil {
            Section {
                if isCheckingPreflight {
                    HStack {
                        ProgressView()
                        Text("Checking the fee…")
                            .foregroundColor(.secondary)
                    }
                    .accessibilityIdentifier("transferPlatform.checkingPreflight")
                } else {
                    reviewRows
                }
            } header: {
                Text("Summary")
            } footer: {
                Text("The fee is the most this transfer can be charged. The wallet chooses which addresses to draw from.")
            }
        }
    }

    @ViewBuilder
    private var reviewRows: some View {
        if let preflight, review?.feeLimit(for: currentRequest) != nil {
            HStack {
                Label("Fee", systemImage: "minus.circle")
                Spacer()
                Text("up to \(KeyLimitsFormatting.dash(preflight.feeReserve))")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("transferPlatform.feeReserve")
            }
            HStack {
                Label("Addresses Used", systemImage: "number")
                Spacer()
                Text(inputCountText(preflight))
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("transferPlatform.inputCount")
            }
        } else if let reason = cantTransferReason {
            Label(reason, systemImage: "exclamationmark.triangle.fill")
                .font(.callout)
                .foregroundColor(.orange)
                .accessibilityIdentifier("transferPlatform.cantTransferReason")
        }
        if let maximum = shownMaxSendable {
            HStack {
                Label("Maximum", systemImage: "arrow.up.to.line")
                Spacer()
                Text(KeyLimitsFormatting.dash(maximum))
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("transferPlatform.maxSendable")
            }
        }
    }

    private func inputCountText(_ preflight: ManagedPlatformAddressWallet.TransferPreflight) -> String {
        preflight.p2pqkhInputCount > 0
            ? "\(preflight.inputCount) (\(preflight.p2pqkhInputCount) post-quantum)"
            : "\(preflight.inputCount)"
    }

    private func feeNoticeSection(_ notice: String) -> some View {
        Section {
            Label(notice, systemImage: "exclamationmark.circle.fill")
                .font(.callout)
                .foregroundColor(.orange)
                .accessibilityIdentifier("transferPlatform.feeChangedNotice")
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
                        Text("Transferring…")
                    } else {
                        Text("Transfer")
                    }
                    Spacer()
                }
                .foregroundColor(.white)
            }
            .frame(maxWidth: .infinity)
            .listRowBackground(Color.accentColor)
            .disabled(isSubmitting)
            .accessibilityIdentifier("transferPlatform.submitButton")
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
            .accessibilityIdentifier("transferPlatform.paymentFailure")
        }
    }

    private var successSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Credits transferred", systemImage: "checkmark.seal.fill")
                    .foregroundColor(.green)
                    .font(.headline)
                Text("The transfer was submitted and your balances are resyncing.")
                    .font(.callout)
                    .foregroundColor(.secondary)
                if let saveWarning {
                    Label(saveWarning, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("transferPlatform.saveWarning")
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

    /// What the preflight is asked for: the account, the destination's
    /// storage bytes and the credits to send.
    private struct TransferRequest: Equatable {
        let accountIndex: UInt32
        let destination: Data
        let credits: UInt64

        var destinations: [PlatformAddressDestinationCredit] {
            [
                PlatformAddressDestinationCredit(
                    destination: PlatformAddressDestination(storageBytes: destination),
                    credits: credits
                )
            ]
        }
    }

    /// Source accounts the transfer can spend from.
    ///
    /// Offers every DIP-17 platform-payment account (`accountType == 14`,
    /// key class 0) on this wallet, which is the account Rust resolves the
    /// chosen `accountIndex` to, and any account the wallet holds P2PQKH
    /// addresses in.
    ///
    /// The balance shown counts both address types (`OwnPlatformFunds`).
    /// The classical part sums the account's P2PKH rows that clear the
    /// per-input minimum (`balance >= threshold`), since Rust's Auto
    /// selector drops the rows below it; the post-quantum part is what the
    /// last proofs showed. It is for display and for the default selection
    /// only: what can be sent is the preflight's answer.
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

    private var selectedSourcePostQuantumCredits: UInt64 {
        guard let idx = sourceAccountIndex else { return 0 }
        return platformAccountOptions.first(where: { $0.accountIndex == idx })?.postQuantumCredits ?? 0
    }

    /// The request the form states now. `nil` while the account, the
    /// destination or the amount is missing, the amount is below the
    /// per-output minimum Rust reported, or the destination is one of the
    /// source account's funded P2PKH addresses.
    private var currentRequest: TransferRequest? {
        guard let accountIndex = sourceAccountIndex,
            let credits = parsedCredits,
            let minOutput = minOutputAmount, credits >= minOutput,
            let destination = resolvedDestination,
            !collidesWithSourceInput(destination)
        else { return nil }
        return TransferRequest(accountIndex: accountIndex, destination: destination, credits: credits)
    }

    /// The last preflight with the request it answered. Its fee is the
    /// transfer's limit for that request alone.
    private var review: PlatformSpendReview<TransferRequest>? {
        guard let preflight, let preflightRequest else { return nil }
        return PlatformSpendReview(
            request: preflightRequest,
            canSpend: preflight.canTransfer,
            feeCredits: preflight.feeReserve,
            reason: preflight.reason
        )
    }

    /// Why the request as it stands cannot be transferred: Rust's reason,
    /// or the error the preflight ended with. `nil` when it can, or nothing
    /// has answered for this request yet.
    private var cantTransferReason: String? {
        guard let request = currentRequest, request == preflightRequest else { return nil }
        if let preflightError { return preflightError }
        return review?.refusal(for: request, fallback: "This account can't fund this transfer right now.")
    }

    /// The most Rust said can be sent to the destination of the request as
    /// it stands. `nil` when Rust could not work it out: unknown, not zero.
    private var shownMaxSendable: UInt64? {
        guard !isCheckingPreflight, let request = currentRequest, request == preflightRequest else {
            return nil
        }
        return preflight?.maxSendable
    }

    /// Funded addresses on the selected source account for this wallet that
    /// the Rust Auto selector could actually consume as inputs.
    /// The `AddressFundsTransferTransition` protocol forbids any output
    /// address from also being an input, and the selector excludes recipient
    /// addresses from its input set, so a recipient that collides with a real
    /// source input would enable the button here, then come up short Rust-side
    /// once that input is excluded. Gate on this set so the collision is caught
    /// up front.
    ///
    /// Floors on `min_input_amount`, NOT `balance > 0`: Rust's Auto selector
    /// only treats an address as a candidate input when its balance reaches
    /// `min_input_amount` (`build_auto_select_candidates` drops everything
    /// below it). A dust source-account address is therefore NOT an input, so
    /// sending TO it is structurally fine — excluding it on the old `> 0`
    /// floor wrongly removed legitimate dust recipients from the picker and
    /// rejected them as pasted externals. We use the same resolved
    /// `minInputAmount` the spendable-total/submit gate reads so this set
    /// matches the input set Rust will actually consume.
    ///
    /// When `minInputAmount` is unresolved (`nil`) we fall back to the prior
    /// `balance > 0` floor: with an unknown per-input minimum we cannot tell
    /// dust from a real input, so we conservatively treat every funded row as
    /// a possible input rather than risk UNDER-excluding (and offering a real
    /// input as a recipient).
    ///
    /// Scoped to DIP-17 platform-payment accounts at key class 0
    /// (`account?.accountType == 14 && account?.keyClass == 0`), matching
    /// `platformAccountOptions`: Rust
    /// resolves the source via
    /// `platform_payment_managed_account_at_index(accountIndex)` (key
    /// class 0, account type 14) and only spends those rows, so a sibling
    /// row at the same `accountIndex` with a different account type or key
    /// class is not an input. Including it here would wrongly drop it as a
    /// destination candidate, blocking legitimate own-wallet/pasted
    /// recipients on multi-account-type / multi-key-class wallets.
    private var sourceInputHashes: Set<Data> {
        guard let acctIdx = sourceAccountIndex else { return [] }
        // Match Rust's candidate floor: an address is a possible input only
        // when its balance reaches `min_input_amount`. With the floor
        // unresolved, fall back to `> 0` so we never UNDER-exclude a real
        // input (offering it as a recipient would let Rust come up short).
        let isPossibleInput: (PersistentPlatformAddress) -> Bool = { addr in
            if let floor = minInputAmount {
                return addr.balance >= floor
            }
            return addr.balance > 0
        }
        return Set(
            allPlatformAddresses
                .filter {
                    $0.walletId == wallet.walletId
                        && $0.accountIndex == acctIdx
                        && isPossibleInput($0)
                        && $0.account?.accountType == 14
                        && $0.account?.keyClass == 0
                }
                .map { $0.addressHash }
        )
    }

    /// Own-wallet recipients: any address on the wallet that is NOT a
    /// funded source-account input. We surface unused (zero-balance)
    /// addresses on any platform-payment account so the user can send to a
    /// fresh address; the Rust Auto selector excludes recipients from its
    /// input set (DPP forbids the same address as both input and output),
    /// so a recipient that collides with a funded source input would be
    /// dropped from selection — we exclude those here so the button isn't
    /// enabled for a recipient Rust would refuse to fund against.
    ///
    /// Restricted to P2PKH rows (`addressType == 0`): the wallet derives no
    /// other kind as a `PersistentPlatformAddress`. Its own P2PQKH address is
    /// offered apart from these rows (`ownPostQuantumAddress`).
    private var ownWalletRecipientCandidates: [PersistentPlatformAddress] {
        let inputs = sourceInputHashes
        return allPlatformAddresses
            .filter { $0.walletId == wallet.walletId }
            .filter { $0.addressType == 0 }
            .filter { !inputs.contains($0.addressHash) }
            .sorted { ($0.accountIndex, $0.addressIndex) < ($1.accountIndex, $1.addressIndex) }
    }

    private var recipientNetwork: Network {
        wallet.network ?? platformState.currentNetwork
    }

    /// The pasted external recipient as storage bytes: a bech32m Platform
    /// address of any type, read by Rust, or a bare 20-byte P2PKH hash.
    private var parsedExternalRecipient: Data? {
        PlatformRecipientInput.storageBytes(from: externalRecipientText, network: recipientNetwork)
    }

    /// Resolved destination for the current mode, as the address's storage
    /// bytes. Which address types may be credited is Rust's decision at
    /// submit, not this view's.
    private var resolvedDestination: Data? {
        switch destinationMode {
        case .ownWallet:
            guard let selected = selectedRecipient else { return nil }
            if selected == ownPostQuantumAddress?.destination.storageBytes {
                return selected
            }
            // Scope by walletId AND hash: a stale selection must still name
            // one of this wallet's rows the picker offers.
            guard let hash = PlatformRecipientInput.p2pkhHash(ofStorageBytes: selected),
                ownWalletRecipientCandidates.contains(where: { $0.addressHash == hash })
            else { return nil }
            return selected
        case .external:
            return parsedExternalRecipient
        }
    }

    /// Whether `destination` is a funded address of the source account, which
    /// the transfer would use as an input. Only a P2PKH destination can be:
    /// the source rows are P2PKH addresses.
    private func collidesWithSourceInput(_ destination: Data) -> Bool {
        guard let hash = PlatformRecipientInput.p2pkhHash(ofStorageBytes: destination) else {
            return false
        }
        return sourceInputHashes.contains(hash)
    }

    /// Exact decimal→credits conversion. The amount is a value-transfer
    /// quantity, so it must NOT pass through `Double` (binary FP can't
    /// represent every credit value at the 1e11 boundary and would round
    /// the user's intended amount). Parse the decimal string directly:
    /// split on ".", require digits only, ≤11 fractional digits, then
    /// `whole * 1e11 + fractionalPaddedTo11` with overflow rejection.
    /// Returns nil for any malformed / zero / overflowing input.
    private var parsedCredits: UInt64? {
        let raw = amountDash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty else { return nil }

        let parts = raw.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count <= 2 else { return nil }
        let wholeStr = String(parts.first ?? "")
        let fracStr = parts.count == 2 ? String(parts[1]) : ""

        // Reject empty/sign/non-digit components. An empty whole part is
        // allowed only when there's a fractional part (".5" → "0.5").
        guard wholeStr.allSatisfy(\.isNumber), fracStr.allSatisfy(\.isNumber) else { return nil }
        guard !(wholeStr.isEmpty && fracStr.isEmpty) else { return nil }
        guard fracStr.count <= Self.creditFractionDigits else { return nil }

        let whole = wholeStr.isEmpty ? 0 : UInt64(wholeStr)
        guard wholeStr.isEmpty || whole != nil else { return nil }

        // whole * 1e11
        let scaled = (whole ?? 0).multipliedReportingOverflow(by: Self.creditsPerDash)
        guard !scaled.overflow else { return nil }

        // Pad the fractional part to 11 digits so it expresses credits
        // directly, then add. (".5" → "50000000000" credits.)
        let paddedFrac = fracStr.padding(
            toLength: Self.creditFractionDigits, withPad: "0", startingAt: 0
        )
        guard let fracCredits = paddedFrac.isEmpty ? 0 : UInt64(paddedFrac) else { return nil }

        let total = scaled.partialValue.addingReportingOverflow(fracCredits)
        guard !total.overflow, total.partialValue > 0 else { return nil }
        return total.partialValue
    }

    private var canSubmit: Bool {
        guard
            !isSubmitting,
            // While a preflight is in flight the figures shown may be stale.
            !isCheckingPreflight,
            // The request is complete (account, destination, an amount at or
            // above `min_output_amount`, no collision with a funded source
            // input), Rust's preflight said the account can fund it, and the
            // fee shown is the one of this very request: it is the limit the
            // transfer is given.
            let request = currentRequest,
            review?.feeLimit(for: request) != nil,
            // A transfer that may have gone through is never offered again
            // from this form.
            PaymentFailure.permitsFreshPayment(after: paymentFailure)
        else { return false }
        return true
    }

    // MARK: - Actions

    /// Resolve the chain's per-input minimum (`min_input_amount`) once from
    /// the wallet's current platform version (version-locked, read on the
    /// Rust side). Called on appear. On any failure we leave
    /// `minInputAmount == nil`, which keeps the classical spendable total
    /// shown at 0. Submit does not read it: Rust's preflight decides.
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

    /// Resolve the chain's per-output minimum (`min_output_amount`) once from
    /// the wallet's current platform version (version-locked, read on the
    /// Rust side). Called on appear. On any failure we leave
    /// `minOutputAmount == nil`, which keeps the submit gate closed until a
    /// later appearance resolves it — the same conservative fallback as
    /// `resolveMinInputAmount`, which never *under*-gates.
    private func resolveMinOutputAmount() {
        guard minOutputAmount == nil else { return }
        guard let managedHolder = walletManager.wallet(for: wallet.walletId) else { return }
        do {
            let addressWallet = try managedHolder.platformAddressWallet()
            minOutputAmount = try addressWallet.minOutputAmount()
        } catch {
            // Leave nil: gate stays closed until a later appearance resolves it.
            minOutputAmount = nil
        }
    }

    private func autoSelectDefaults() {
        if sourceAccountIndex == nil {
            sourceAccountIndex = platformAccountOptions
                .first(where: { $0.totalCredits > 0 })?.accountIndex
                ?? platformAccountOptions.first?.accountIndex
        }
        autoSelectRecipient()
    }

    /// Ask Rust what the request as it stands would cost and whether the
    /// account can fund it, with the addresses of both types counted. Makes
    /// one proof query; no mnemonic is read and nothing is signed.
    private func recomputePreflight(afterTypingSettles: Bool = false) {
        // Cancel any in-flight query so its result can't land after ours.
        preflightTask?.cancel()

        guard let request = currentRequest,
            let managedHolder = walletManager.wallet(for: wallet.walletId)
        else {
            preflightTask = nil
            isCheckingPreflight = false
            preflight = nil
            preflightRequest = nil
            preflightError = nil
            return
        }

        // The signer the transfer will be given: Rust asks it which P2PKH
        // addresses it can sign for.
        let signer = makeSigner()
        isCheckingPreflight = true
        preflightTask = Task { @MainActor in
            if afterTypingSettles {
                // The next change cancels this task during the wait.
                try? await Task.sleep(for: .milliseconds(350))
                guard !Task.isCancelled else { return }
            }
            var result: ManagedPlatformAddressWallet.TransferPreflight? = nil
            var failure: String? = nil
            do {
                let addressWallet = try managedHolder.platformAddressWallet()
                result = try await addressWallet.preflightTransferWithP2pqkh(
                    accountIndex: request.accountIndex,
                    destinations: request.destinations,
                    signer: signer
                )
            } catch {
                // Rust refused the request itself (a destination type the
                // network does not credit, a bad handle). Submit stays off.
                failure = PlatformRefusalText.describe(error)
            }
            guard !Task.isCancelled else { return }
            preflight = result
            preflightError = failure
            preflightRequest = request
            isCheckingPreflight = false
        }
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

    private func clearSettledFailure() {
        if let failure = paymentFailure, !failure.holdsSlot {
            paymentFailure = nil
        }
    }

    private func autoSelectRecipient() {
        guard destinationMode == .ownWallet, selectedRecipient == nil else { return }
        // The wallet's own post-quantum address leads when Rust offers one:
        // it is the address credits can arrive at there.
        selectedRecipient = ownPostQuantumAddress?.destination.storageBytes
            ?? ownWalletRecipientCandidates.first
                .map { PlatformRecipientInput.p2pkhStorageBytes(hash: $0.addressHash) }
    }

    /// Ask Rust for the wallet's own P2PQKH address to receive at in the
    /// source account. Rust offers one only where credits can arrive at it
    /// (from protocol version 16) and the wallet holds an unused one; any
    /// refusal leaves the picker with its P2PKH rows, and the wallet's
    /// Post-Quantum Addresses screen says why and derives more.
    private func loadOwnPostQuantumAddress() async {
        guard let accountIndex = sourceAccountIndex,
            let managedHolder = walletManager.wallet(for: wallet.walletId),
            let addressWallet = try? managedHolder.platformAddressWallet()
        else {
            ownPostQuantumAddress = nil
            return
        }
        let offered = try? await addressWallet.p2pqkhReceiveAddress(accountIndex: accountIndex)
        guard !Task.isCancelled, sourceAccountIndex == accountIndex else { return }
        let previous = ownPostQuantumAddress?.destination.storageBytes
        ownPostQuantumAddress = offered
        // An automatic P2PKH pick made before the answer arrived gives way to
        // the post-quantum address; a pick the person made after it stays.
        if let offered, previous == nil, destinationMode == .ownWallet,
            selectedRecipient == ownWalletRecipientCandidates.first
                .map({ PlatformRecipientInput.p2pkhStorageBytes(hash: $0.addressHash) })
        {
            selectedRecipient = offered.destination.storageBytes
        }
    }

    private func submit() {
        guard !isSubmitting else { return }
        guard PaymentFailure.permitsFreshPayment(after: paymentFailure) else { return }
        guard
            let sourceAccount = sourceAccountIndex,
            parsedCredits != nil,
            let dest = resolvedDestination
        else { return }

        guard !collidesWithSourceInput(dest) else {
            submitError = SubmitError(
                message: "The destination is a funded address on the source account, which the transfer uses as an input. Pick a different recipient."
            )
            return
        }
        guard
            let request = currentRequest,
            // The fee the user saw for this request; Rust refuses a transfer
            // that would keep more.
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
        let destinations = request.destinations

        isSubmitting = true
        paymentFailure = nil
        feeNotice = nil
        Task {
            defer { isSubmitting = false }
            do {
                // The typed transfer pays an address of any type and draws
                // from the account's addresses of both types. Rust refuses a
                // type the network does not credit, and a fee above the one
                // shown, before anything is sent, and says so in the error's
                // payment class.
                let updated = try await addressWallet.transferWithP2pqkh(
                    accountIndex: sourceAccount,
                    destinations: destinations,
                    maxFeeCredits: feeLimit,
                    signer: signer
                )
                // The transfer has ALREADY succeeded on-chain here.
                // Persist the post-transfer balances Rust reported BEFORE
                // the resync so SwiftData doesn't show spent inputs as
                // spendable in the gap before `performSync()` catches up.
                // Mirrors the BLAST persister callback's upsert shape.
                //
                // A local save failure must NOT mark the transfer as failed
                // (it succeeded; `performSync()` below corrects balances
                // regardless) — but it must not be swallowed either. Surface
                // it as a non-fatal caveat on the success screen rather than
                // the hard error alert.
                do {
                    try persistUpdatedBalances(updated)
                } catch {
                    saveWarning = "Submitted successfully, but local balances "
                        + "couldn't be updated — they'll refresh on the next "
                        + "sync: \(error.localizedDescription)"
                }
                // `updated` never names a P2PQKH address; read those again.
                reloadPostQuantumRecords()
                // Trigger a DIP-17 resync so balances + the unused-
                // address pool catch up after the transfer.
                await platformBalanceSyncService.performSync()
                reloadPostQuantumRecords()
                didSucceed = true
            } catch {
                showTransferFailure(error)
            }
        }
    }

    /// Present a failed transfer. A fee above the limit sent nothing: say so
    /// and ask Rust for the fee again, for the user to confirm. Any other
    /// SDK error is shown by Rust's payment class: only a refusal with
    /// nothing sent leaves the form free to transfer again.
    private func showTransferFailure(_ error: Error) {
        if PlatformSpendRefusal.isFeeAboveLimit(error) {
            feeNotice = PlatformRefusalText.describe(error)
            recomputePreflight()
        } else if let classified = PaymentFailure.ofPayment(error) {
            paymentFailure = classified
        } else {
            submitError = SubmitError(message: PlatformRefusalText.describe(error))
        }
    }

    /// Apply the per-address `UpdatedBalance`s from a transfer's Rust
    /// changeset to the matching `PersistentPlatformAddress` rows. Scoped
    /// to this wallet and matched by 20-byte `addressHash`, mirroring the
    /// BLAST `persistAddressBalances` callback so the row state is
    /// consistent whether it lands from here or from the next sync round.
    ///
    /// Throws the SwiftData `save()` error to the caller rather than
    /// swallowing it with `try?`. The caller has already confirmed the
    /// on-chain transfer succeeded, so it routes this to a non-fatal
    /// caveat (NOT the failure path) — the transfer stands and the next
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
        // Display only — the Double divide here never feeds a transfer
        // amount, so the FP imprecision the parse path avoids is fine.
        let dash = Double(credits) / Double(Self.creditsPerDash)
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
