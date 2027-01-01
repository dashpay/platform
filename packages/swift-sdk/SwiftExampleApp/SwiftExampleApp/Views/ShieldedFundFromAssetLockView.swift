// ShieldedFundFromAssetLockView.swift
// SwiftExampleApp
//
// Hosts THREE shield-into-pool entry points behind one sheet, chosen
// with an in-view "Source" segmented picker (fresh-build flow only):
//
//   * Core Balance  → the Type 18 asset-lock flow described below
//     (build lock → wait IS-lock → Halo 2 proof → ShieldFromAssetLock).
//   * Platform Balance → a Type 15 shield
//     (`shieldedShieldWithP2pqkh(...)`) that spends Platform credits
//     from a DIP-17 Platform Payment account, from its addresses of
//     both types (P2PKH and P2PQKH), INTO this wallet's own shielded
//     pool (always shield-to-self; no recipient choice). Rust's
//     preflight (`shieldedShieldPreflightWithP2pqkh`) gives the fee
//     reserve and the maximum. Single awaited FFI call, no asset-lock
//     controller/coordinator — Halo 2 proof (~30s) runs inside.
//   * CoinJoin Balance → the Type 18 flow with a lock that takes every
//     final mixed coin of the CoinJoin account
//     (`shieldedFundFromCoinJoinDrain(...)`), so that none of them
//     passes through a transparent address. Same controller, progress
//     and resume as Core Balance.
//
// The resume-from-asset-lock path is Core-only and never shows the
// Source picker.
//
// Stepped UI for shielding credits from a Core (SPV) wallet balance
// into a wallet's Orchard (Type 18) pool. Drives
// `PlatformWalletManager.shieldedFundFromAssetLock(...)` end-to-end:
//
//   1. Build an asset-lock tx from the chosen Core BIP44 account.
//   2. Wait for the IS-lock (or fall back to ChainLock on timeout).
//   3. Build a Halo 2 proof (~30s) and submit a
//      `ShieldFromAssetLockTransition` against the asset-lock proof.
//   4. Mark the asset lock `Consumed` on success.
//
// No private keys cross the FFI boundary on this path — both the
// Core-side derivation (inside the wallet's asset-lock manager) and
// the outer state-transition signature route through a local
// `MnemonicResolver`, atomic per call.
//
// Differences vs. `FundFromAssetLockPlatformAddressView`:
//   * No platform-account picker — shielded recipients are external
//     Orchard payment addresses, not allocated from a wallet
//     account.
//   * The recipient defaults to the wallet's own bound shielded
//     default address (the natural demo case). The user can paste a
//     43-byte raw Orchard address (display hex) to override, except
//     for Max (always the wallet's own address) and for a resumed lock
//     that recorded its recipient (bound to that recipient).
//   * Only one number is exposed in the UI ("Amount" in DASH = L1
//     lock size) — same shape as the address-funding sibling and the
//     identity-funding flow. The Rust wallet derives the shielded
//     credit amount internally (`lock_value − protocol_min_fee`)
//     because Type 18's Orchard `value_balance` is baked into the
//     Halo 2 proof at build time and can't be derived by Platform.
//   * No post-success recipient back-fill — shielded asset-lock
//     rows don't carry a per-account recipient stamp (the recipient
//     is an external Orchard address, not allocated from the wallet).

import SwiftUI
import SwiftDashSDK
import SwiftData

struct ShieldedFundFromAssetLockView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState
    /// Followed so that the form shows the wallet's hold as soon as it is read.
    @ObservedObject private var shieldedTransferHolds = ShieldedTransferHolds.shared

    /// Wallet to shield from / to. Drives both the picker scope
    /// (Core BIP44 accounts on this wallet only) and the managed-
    /// wallet lookup at submit time. The recipient defaults to
    /// this wallet's own bound shielded default address.
    let wallet: PersistentWallet

    /// Optional asset lock to resume from. When non-nil the view
    /// hides the Core-funding-account + amount sections (the asset
    /// lock already exists, those choices were made at original
    /// build time) and routes Submit to
    /// `PlatformWalletManager.shieldedResumeFundFromAssetLock`
    /// instead of building a fresh lock. A lock that recorded its
    /// recipient (`shieldedRecipientRaw43`) pays that recipient and
    /// shows it read-only; for an older lock without one the user can
    /// still pick the recipient, set at ST-submission time.
    var resumeFromLock: PersistentAssetLock? = nil

    /// All persisted accounts. Filtered down to the wallet's DIP-17
    /// Platform Payment accounts inside `platformAccountOptions`
    /// (the Platform-source branch). Unused by the Core branch.
    @Query private var allAccounts: [PersistentAccount]

    /// All persisted (classical, P2PKH) platform addresses. Summed per
    /// Platform Payment account inside `platformAccountOptions`, with the
    /// P2PQKH balances, to show each account's credits in the picker.
    @Query private var allPlatformAddresses: [PersistentPlatformAddress]

    /// The wallet's post-quantum (P2PQKH) address records as Rust holds
    /// them, read by `refreshPostQuantumRecords()`.
    @State private var postQuantumRecords: [ManagedPlatformAddressWallet.P2pqkhAddressRecord] = []

    /// Rust's shield preflight for the selected Platform account
    /// (`shieldedShieldPreflightWithP2pqkh`): fee reserve and maximum.
    /// `nil` until it answered for that account.
    @State private var platformShieldQuote: PlatformShieldQuote? = nil
    /// Why the preflight gave no answer.
    @State private var platformShieldQuoteProblem: String? = nil

    // MARK: - Source selection

    /// Which balance the fresh-build flow shields from. Drives both
    /// the body branching and the live navigation title. The resume
    /// path ignores this (it's Core-only).
    private enum ShieldSource: String, CaseIterable, Identifiable {
        case coreBalance = "Core Balance"
        case platformBalance = "Platform Balance"
        case coinJoinBalance = "CoinJoin Balance"
        var id: String { rawValue }

        /// Short, as three segments share the row.
        var segmentLabel: String {
            switch self {
            case .coreBalance: return "Core"
            case .platformBalance: return "Platform"
            case .coinJoinBalance: return "CoinJoin"
            }
        }
    }
    @State private var source: ShieldSource = .coreBalance

    // MARK: - Selection state

    @State private var fundingCoreAccountIndex: UInt32? = nil
    /// DIP-17 Platform Payment account index the Platform branch
    /// spends credits from. `paymentAccount` arg to
    /// `shieldedShieldWithP2pqkh`.
    @State private var platformAccountIndex: UInt32? = nil
    /// 43-byte raw recipient Orchard address. Defaults to the
    /// wallet's bound shielded default in `autoSelectDefaults`.
    @State private var recipientRaw43: Data? = nil
    /// User-facing display hex for the recipient (86 chars). Bound
    /// to the override text field so the user can paste a different
    /// raw address. Kept separate from `recipientRaw43` so we don't
    /// fight the formatter on partial input.
    @State private var recipientHex: String = ""
    @State private var amountDash: String = "0.001"
    /// Platform-branch amount in DASH (parsed to credits, 1e11/DASH).
    /// Kept separate from `amountDash` so the Core (duffs) and
    /// Platform (credits) unit systems never share a text buffer.
    @State private var platformAmountDash: String = "0.001"
    /// Core branch "Max": sweep everything at the chosen account index
    /// through a wallet drain to the wallet's own shielded address. Rust
    /// picks the inputs and the amount; the view only shows its estimate.
    @State private var drainMax = false
    /// The estimate with the wallet and account index it was read for.
    @State private var drainQuote: WalletDrainQuote? = nil

    /// The user is asked before every mixed coin goes into one lock.
    @State private var confirmingCoinJoinDrain = false

    // MARK: - Submit state

    @State private var submitError: SubmitError? = nil
    @State private var activeController: ShieldedFundFromAssetLockController? = nil
    @State private var confirmingRelease = false
    /// `activeController.phase`, mirrored by `.onReceive` so the terminal
    /// section and the Cancel button re-render when the attempt ends: the
    /// controller itself sits in `@State`, which does not observe it.
    @State private var activePhase: ShieldedFundFromAssetLockController.Phase? = nil

    /// Platform-branch submit lifecycle. The Platform path does NOT
    /// go through the asset-lock controller/coordinator — it's a
    /// single awaited `shieldedShieldWithP2pqkh(...)` FFI call — so it tracks
    /// its own minimal phase here. Mirrors the Core controller's
    /// terminal-section shape visually only.
    private enum PlatformShieldPhase: Equatable {
        case idle
        case inFlight
        case completed
        /// `title` and `message` come from `PaymentFailure` for a failed
        /// payment, from the error itself when no payment was attempted.
        case failed(title: String, message: String)
    }
    @State private var platformShieldPhase: PlatformShieldPhase = .idle

    /// 1 DASH = 1e8 duffs (Core side).
    private static let duffsPerDash: UInt64 = 100_000_000
    /// 1 DASH = 1e11 Platform credits. The Platform branch types an
    /// amount in DASH but the shield takes credits, so the
    /// Platform path multiplies by this (vs. `duffsPerDash` on Core).
    private static let creditsPerDash: UInt64 = 100_000_000_000
    /// The asset-lock floor mirrors
    /// `FundFromAssetLockPlatformAddressView` (1mDASH).
    private static let minDuffs: UInt64 = 100_000

    var body: some View {
        NavigationStack {
            Form {
                if let controller = activeController {
                    // Core asset-lock flow in flight (Type 18).
                    ShieldedFundFromAssetLockProgressSection(controller: controller)
                        .onReceive(controller.$phase) { activePhase = $0 }
                    progressTerminalSection(controller: controller)
                } else if platformShieldPhase != .idle {
                    // Platform → pool flow in flight / terminal (Type
                    // 15). Single awaited call, so its progress lives
                    // entirely in `platformShieldPhase` — no controller.
                    platformShieldProgressSection
                } else if resumeFromLock != nil {
                    // Resume is Core-only and never shows the Source
                    // picker — the lock already exists.
                    shieldedTransferHoldSection
                    walletSection
                    resumeFromAssetLockSection
                    recipientSection
                    if canSubmit {
                        submitSection
                    }
                } else {
                    // Fresh build: the user first picks a Source, then
                    // sees the matching funding/amount sections.
                    shieldedTransferHoldSection
                    walletSection
                    sourcePickerSection
                    switch source {
                    case .coreBalance:
                        coreFundingSection
                        recipientSection
                        if drainMax {
                            WalletDrainPreviewSection(
                                walletId: wallet.walletId,
                                fundingAccountIndex: drainFundingAccountIndex,
                                quote: $drainQuote
                            )
                        } else {
                            amountSection
                        }
                    case .platformBalance:
                        platformAccountSection
                        platformAmountSection
                        platformRecipientSection
                    case .coinJoinBalance:
                        coinJoinSection
                        recipientSection
                    }
                    if canSubmit {
                        submitSection
                    }
                }
            }
            .navigationTitle(navTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(
                            activePhase == .inFlight
                                || platformShieldPhase == .inFlight
                        )
                }
            }
            .alert(item: $submitError) { err in
                Alert(
                    title: Text("Could not shield"),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
            .onAppear(perform: autoSelectDefaults)
            .onChange(of: platformState.currentNetwork, initial: true) { _, network in
                if !Self.isNewMaxAllowed(on: network) { drainMax = false }
            }
            .readsShieldedTransferHold(of: wallet.walletId)
            // A funding the wallet refused for an unsettled transfer says so
            // in its failure; the hold it met is read for the form behind it.
            .onChange(of: activePhase) { _, phase in
                guard case .failed = phase else { return }
                Task { await ShieldedTransferHolds.shared.read(wallet.walletId, from: walletManager) }
            }
        }
    }

    /// What holds the wallet's shielded transfers, as the wallet reports it.
    /// Shielding stays on: the wallet refuses it only when it pays the
    /// recipient of the unsettled transfer, and says so then.
    @ViewBuilder
    private var shieldedTransferHoldSection: some View {
        if shieldedTransferHolds.hold(of: wallet.walletId).isOn {
            Section {
                ShieldedTransferHoldRows(
                    walletId: wallet.walletId, network: wallet.network ?? platformState.currentNetwork)
            }
        }
    }

    /// Live navigation title. Resume is Core-only ("Shield from Asset
    /// Lock"); the fresh-build flow tracks the Source picker so the
    /// title flips between Core / Platform as the user toggles it.
    private var navTitle: String {
        if resumeFromLock != nil { return "Shield from Asset Lock" }
        switch source {
        case .coreBalance: return "Shield from Core Balance"
        case .platformBalance: return "Shield from Platform Balance"
        case .coinJoinBalance: return "Shield from CoinJoin Balance"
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
            Toggle("Max (everything at this account index)", isOn: $drainMax)
                .disabled(activeController != nil || !isNewMaxAllowed)
                .accessibilityIdentifier("shieldFromCore.maxToggle")
                .onChange(of: drainMax) { _, _ in drainQuote = nil }
        } header: {
            Text("Core Source")
        } footer: {
            if !isNewMaxAllowed {
                Text(
                    "The selected Core account's UTXOs are locked into an asset lock; "
                        + "the locked DASH becomes shielded credits on the destination "
                        + "Orchard address. " + Self.maxUnavailableOnMainnetText
                )
            } else if drainMax {
                Text(
                    "Max sweeps account index \(drainFundingAccountIndex): the BIP44 and BIP32 "
                        + "accounts at that index together with every DashPay receiving account. "
                        + "Standard funds at other account indices are not swept. "
                        + "The amount is set by the wallet, not typed here."
                )
            } else {
                Text(
                    "The selected Core account's UTXOs are locked into an asset lock; "
                        + "the locked DASH becomes shielded credits on the destination "
                        + "Orchard address."
                )
            }
        }
    }

    /// Account index for a Max drain. The picker lists only accounts with a
    /// confirmed BIP44 balance, while a drain also pools BIP32 and DashPay
    /// receiving funds, so an empty picker still drains index 0 (the SDK
    /// wrapper's default).
    private var drainFundingAccountIndex: UInt32 {
        fundingCoreAccountIndex ?? 0
    }

    /// Whether a NEW Max may start on `network`, asked of Rust
    /// (`WalletDrainRules.startOffered`). Not on mainnet until #5580 is
    /// fixed: Rust can record a drain as completed on an unauthenticated
    /// "already consumed" report. Recovery of existing Max transfers
    /// (`UnfinishedWalletDrainsList`) stays on every network.
    nonisolated static func isNewMaxAllowed(on network: Network) -> Bool {
        WalletDrainRules.startOffered(on: network)
    }

    private var isNewMaxAllowed: Bool {
        Self.isNewMaxAllowed(on: platformState.currentNetwork)
    }

    private static let maxUnavailableOnMainnetText =
        "Max is not available on mainnet until issue #5580 is fixed: the wallet could record "
            + "a Max transfer as finished from an unverified \"already consumed\" report. "
            + "Unfinished Max transfers can still be resumed from the wallet screen."

    /// The CoinJoin account the drain takes: the one that holds mixed coins,
    /// by Rust's in-memory balances.
    private var coinJoinAccount: PlatformWalletManager.AccountBalance? {
        walletManager.accountBalances(for: wallet.walletId)
            .filter { $0.typeTag == 1 && $0.confirmed > 0 }
            .min { $0.index < $1.index }
    }

    /// The mixed coins the drain takes. There is no amount to type: the wallet
    /// takes every final one.
    private var coinJoinSection: some View {
        Section {
            if let account = coinJoinAccount {
                LabeledContent("CoinJoin account #\(account.index)", value: formatDuffs(account.confirmed))
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("shieldFromCoinJoin.balance")
            } else {
                Text("This wallet has no mixed coins. This app does not mix; restore a wallet that holds some.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("shieldFromCoinJoin.empty")
            }
            Text(Self.coinJoinLimitText)
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("shieldFromCoinJoin.limit")
        } header: {
            Text("CoinJoin Source")
        } footer: {
            Text("Every final mixed coin goes into one asset lock, with no change and without passing through "
                + "a transparent address. The ordinary Core balance is not touched. What arrives is the locked "
                + "amount less the shielded pool fee.")
        }
    }

    static let coinJoinLimitText = "With more than 100 mixed coins this never completes: the network refuses the "
        + "lock, and the coins stay held by it (issue #5478)."

    /// Segmented source toggle (fresh-build flow only).
    /// Switching it re-renders the funding sections below and flips
    /// the navigation title via `navTitle`.
    private var sourcePickerSection: some View {
        Section {
            Picker("Source", selection: $source) {
                ForEach(ShieldSource.allCases) { src in
                    Text(src.segmentLabel).tag(src)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("shield.sourcePicker")
        } footer: {
            Text(
                "Core Balance locks L1 DASH into an asset lock (Type 18). "
                    + "Platform Balance spends existing Platform credits straight "
                    + "into your shielded pool (Type 15). "
                    + "CoinJoin Balance locks every mixed coin (Type 18)."
            )
        }
    }

    // MARK: - Platform-source sections

    /// Platform Payment account picker — the credit source for the
    /// Platform branch. Mirrors `FundFromAssetLockPlatformAddressView`'s
    /// `platformAccountSection`. The chosen index becomes the
    /// `paymentAccount` argument to `shieldedShieldWithP2pqkh`.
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
                        Text(platformAccountLabel(opt))
                            .tag(Optional(opt.accountIndex))
                    }
                }
                .accessibilityIdentifier("shieldFromPlatform.accountPicker")
                platformShieldQuoteRows
            }
        } header: {
            Text("Platform Source")
        } footer: {
            Text(
                "Platform Payment account whose credits are spent into the "
                    + "shielded pool, from its addresses of both types. The fee "
                    + "reserve and the maximum are the wallet's own figures."
            )
        }
        // Covers the first appearance and every account change.
        .task(id: platformAccountIndex) {
            await resolvePlatformShieldQuote()
        }
    }

    private func platformAccountLabel(_ option: PlatformAccountOption) -> String {
        let total = "Account #\(option.accountIndex) — \(formatCredits(option.funds.total))"
        guard option.funds.postQuantum > 0 else { return total }
        return "\(total), \(KeyLimitsFormatting.dash(option.funds.postQuantum)) post-quantum"
    }

    /// The preflight's fee reserve and maximum for the selected account,
    /// Rust's reason when it cannot shield, or why the typed amount is
    /// refused.
    @ViewBuilder
    private var platformShieldQuoteRows: some View {
        if let quote = selectedPlatformShieldQuote {
            if quote.canShield {
                platformShieldFigureRow(
                    "Fee reserve",
                    value: "up to \(KeyLimitsFormatting.dash(quote.feeReserveCredits))",
                    identifier: "shieldFromPlatform.feeReserve"
                )
                platformShieldFigureRow(
                    "Maximum",
                    value: KeyLimitsFormatting.dash(quote.maxShieldableCredits),
                    identifier: "shieldFromPlatform.max"
                )
            }
            if let refusal = quote.refusal(forAmount: platformAmountCredits ?? 0) {
                Text(refusal)
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("shieldFromPlatform.reason")
            }
        } else if let problem = platformShieldQuoteProblem {
            Text("The fee reserve could not be read, so Shield stays hidden. \(problem)")
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("shieldFromPlatform.quoteProblem")
        }
    }

    private func platformShieldFigureRow(
        _ label: String, value: String, identifier: String
    ) -> some View {
        HStack {
            Text(label)
            Spacer()
            Text(value)
                .foregroundColor(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(identifier)
    }

    /// Amount field for the Platform branch. The number is in DASH
    /// for display ergonomics but converts to *credits* (1e11/DASH)
    /// — distinct from the Core branch's duffs (1e8/DASH). A
    /// separate field from `amountDash` keeps the two unit systems
    /// from leaking into each other.
    @ViewBuilder
    private var platformAmountSection: some View {
        Section {
            HStack {
                TextField("Amount", text: $platformAmountDash)
                    .keyboardType(.decimalPad)
                    .textFieldStyle(.roundedBorder)
                    .disabled(platformShieldPhase == .inFlight)
                Text("DASH")
                    .foregroundColor(.secondary)
            }
        } header: {
            Text("Amount")
        } footer: {
            if let credits = platformAmountCredits {
                Text(
                    "\(formatCredits(credits)) will be moved from the selected "
                        + "Platform account into your shielded pool."
                )
            } else {
                Text("Amount in DASH; converted to Platform credits (1e11/DASH).")
            }
        }
    }

    /// Read-only recipient row for the Platform branch. The shield call
    /// has no recipient parameter — it always shields into this
    /// wallet's own shielded pool (account 0). We surface the actual
    /// default address when it's resolvable, falling back to a static
    /// "your shielded address" line.
    @ViewBuilder
    private var platformRecipientSection: some View {
        Section {
            HStack {
                Label("Recipient", systemImage: "lock.shield")
                Spacer()
                if let own = try? walletManager.shieldedDefaultAddress(walletId: wallet.walletId) {
                    Text(hexShort(own))
                        .font(.system(.body, design: .monospaced))
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                } else {
                    Text("your shielded address")
                        .foregroundColor(.secondary)
                }
            }
        } header: {
            Text("Destination")
        } footer: {
            Text(
                "Always shields to your own wallet's shielded pool (account 0). "
                    + "This path has no recipient choice."
            )
        }
    }

    /// Terminal/progress section for the Platform branch. Visual
    /// twin of `progressTerminalSection` but driven by
    /// `platformShieldPhase` (no controller). Dismiss on Done/Dismiss.
    @ViewBuilder
    private var platformShieldProgressSection: some View {
        switch platformShieldPhase {
        case .inFlight:
            Section {
                HStack(spacing: 12) {
                    ProgressView()
                    Text("Building proof (~30s)…")
                        .foregroundColor(.secondary)
                }
            }
        case .completed:
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label("Shielded", systemImage: "checkmark.seal.fill")
                        .foregroundColor(.green)
                        .font(.headline)
                    Text(
                        "The shielded note appears in your balance after the next "
                            + "sync pass."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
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
        case .failed(let title, let message):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(title, systemImage: "xmark.octagon.fill")
                        .foregroundColor(.red)
                        .font(.headline)
                    Text(message)
                        .font(.callout)
                        .foregroundColor(.primary)
                        .textSelection(.enabled)
                    Button {
                        dismiss()
                    } label: {
                        Text("Dismiss")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                    .padding(.top, 4)
                }
            }
        case .idle:
            EmptyView()
        }
    }

    @ViewBuilder
    private var recipientSection: some View {
        if isDrainMax {
            fixedRecipientSection(
                ownShieldedAddress,
                footer: "Max only shields to your own shielded address: it sweeps whatever is "
                    + "eligible when it runs, which can be more than the estimate."
            )
        } else if let bound = lockBoundRecipient {
            fixedRecipientSection(
                bound,
                footer: "This asset lock is bound to this recipient: it was recorded when the "
                    + "lock was built, and resuming can only pay it."
            )
        } else {
            editableRecipientSection
        }
    }

    /// Read-only recipient row for Max and for a lock with a recorded
    /// recipient: neither may be paid to a typed address.
    private func fixedRecipientSection(_ recipient: Data?, footer: String) -> some View {
        Section {
            HStack {
                Label("Recipient", systemImage: "lock.shield")
                Spacer()
                if let recipient {
                    Text(hexShort(recipient))
                        .font(.system(.body, design: .monospaced))
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                } else {
                    Text("Not available")
                        .foregroundColor(.secondary)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("shieldFromCore.fixedRecipient")
        } header: {
            Text("Destination Orchard Address")
        } footer: {
            Text(footer)
        }
    }

    /// The wallet's own shielded default address, read live.
    private var ownShieldedAddress: Data? {
        try? walletManager.shieldedDefaultAddress(walletId: wallet.walletId)
    }

    /// The recipient a resumed lock recorded when it was built. Rust pays
    /// it and refuses any other, so the view does not offer a choice.
    private var lockBoundRecipient: Data? {
        guard let recorded = resumeFromLock?.shieldedRecipientRaw43, recorded.count == 43 else {
            return nil
        }
        return recorded
    }

    private var editableRecipientSection: some View {
        Section {
            HStack {
                Label("Recipient", systemImage: "lock.shield")
                Spacer()
                if let r = recipientRaw43 {
                    Text(hexShort(r))
                        .font(.system(.body, design: .monospaced))
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                } else {
                    Text("None")
                        .foregroundColor(.secondary)
                }
            }
            TextField(
                "Recipient (86-char hex, leave blank for self)",
                text: $recipientHex
            )
            .font(.system(.caption, design: .monospaced))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled(true)
            .onChange(of: recipientHex) { _, newValue in
                recipientRaw43 = Self.recipient(typed: newValue, own: ownShieldedAddress)
            }
        } header: {
            Text("Destination Orchard Address")
        } footer: {
            Text(
                "Defaults to this wallet's own shielded default address (\"shield "
                    + "to self\"). Paste an 86-character raw hex Orchard address to send "
                    + "to a different recipient. Bech32m parsing isn't wired into the "
                    + "example app yet — use the raw shape that "
                    + "`platform_wallet_manager_shielded_default_address` returns."
            )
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
                Text("DASH")
                    .foregroundColor(.secondary)
            }
        } header: {
            Text("Amount")
        } footer: {
            if let lockDuffs = parsedDuffs {
                Text(
                    "\(formatDuffs(lockDuffs)) will be locked on L1. "
                        + "The shielded pool receives lock value minus the Platform "
                        + "minimum fee. Minimum lock: \(formatDuffs(Self.minDuffs))."
                )
            } else {
                Text("Minimum: \(formatDuffs(Self.minDuffs)).")
            }
        }
    }

    private var submitSection: some View {
        Section {
            Button {
                if isCoinJoinDrain {
                    confirmingCoinJoinDrain = true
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
            .accessibilityIdentifier("shieldFromCore.submitButton")
            .confirmationDialog(
                "Every mixed coin goes into one lock. \(Self.coinJoinLimitText)",
                isPresented: $confirmingCoinJoinDrain,
                titleVisibility: .visible
            ) {
                Button("Shield all mixed coins") { submit() }
                    .accessibilityIdentifier("shieldFromCoinJoin.confirm")
            }
        }
    }

    private var submitTitle: String {
        if resumeFromLock != nil { return "Resume Shield" }
        if isCoinJoinDrain { return "Shield All Mixed Coins" }
        return isDrainMax ? "Shield Max" : "Shield"
    }

    private var isCoinJoinDrain: Bool {
        resumeFromLock == nil && source == .coinJoinBalance
    }

    /// Max applies to the fresh-build Core branch only.
    private var isDrainMax: Bool {
        resumeFromLock == nil && source == .coreBalance && drainMax
    }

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
                // True at every resumable status, Built included: Rust
                // rebroadcasts or waits for a proof first when it has to.
                if lockBoundRecipient != nil {
                    Text(
                        "The asset lock was already built. Resuming finishes what is left "
                            + "(broadcast and the finality proof if still needed, then the shield) "
                            + "and pays its recorded recipient."
                    )
                } else {
                    Text(
                        "The asset lock was already built. Resuming finishes what is left "
                            + "(broadcast and the finality proof if still needed, then the shield). "
                            + "Pick a recipient to complete the funding."
                    )
                }
            }
        }
    }

    /// Inline terminal section that follows the controller's phase (read
    /// from `activePhase`, which re-renders this view when it changes).
    /// Same idea as the address-funding sibling's `progressTerminalSection`.
    @ViewBuilder
    private func progressTerminalSection(
        controller: ShieldedFundFromAssetLockController
    ) -> some View {
        switch activePhase {
        case .completed:
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label("Shielded", systemImage: "checkmark.seal.fill")
                        .foregroundColor(.green)
                        .font(.headline)
                    Text(
                        "The shielded note appears in your balance after the next "
                            + "sync pass."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                    Button {
                        walletManager.shieldedFundFromAssetLockCoordinator.dismiss(controller)
                        dismiss()
                    } label: {
                        Text("Done")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 4)
                }
            }
        case .failed(let failure):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(failure.title, systemImage: "xmark.octagon.fill")
                        .foregroundColor(.red)
                        .font(.headline)
                    Text(failure.message)
                        .font(.callout)
                        .foregroundColor(.primary)
                        .textSelection(.enabled)
                    // Only a failure that releases its slot
                    // (`PaymentFailure.holdsSlot`) offers Dismiss: one that
                    // may have left or holds a lock keeps the controller, so
                    // a fresh lock is never funded for this recipient (the
                    // coordinator refuses the same dismissal). Leaving the
                    // screen keeps it in the pending list.
                    if !failure.holdsSlot {
                        Button {
                            walletManager.shieldedFundFromAssetLockCoordinator.dismiss(controller)
                            dismiss()
                        } label: {
                            Text("Dismiss")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                        .padding(.top, 4)
                    }
                    // A hold without a lock to resume
                    // (`PaymentFailure.releasableAfterReconciliation`) is
                    // released only once the user confirmed the original
                    // payment in the history.
                    if failure.releasableAfterReconciliation {
                        Button {
                            confirmingRelease = true
                        } label: {
                            Text("Payment checked in history — release")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                        .padding(.top, 4)
                        .confirmationDialog(
                            "Release only after the transaction history shows this payment as completed or failed. A new payment for this slot may otherwise pay twice.",
                            isPresented: $confirmingRelease,
                            titleVisibility: .visible
                        ) {
                            Button("Release", role: .destructive) {
                                walletManager.shieldedFundFromAssetLockCoordinator.release(
                                    walletId: controller.walletId,
                                    recipientRaw43: controller.recipientRaw43
                                )
                                dismiss()
                            }
                        }
                    }
                }
            }
        case .idle, .inFlight, nil:
            EmptyView()
        }
    }

    // MARK: - Submit

    private func submit() {
        Keyboard.close()
        // Platform branch: a single awaited `shieldedShieldWithP2pqkh(...)`
        // that moves `credits` from the chosen Platform Payment account
        // (its addresses of both types) into this wallet's own shielded
        // pool (account 0). No recipient, no asset-lock
        // controller/coordinator — the Halo 2 proof runs inside the call.
        // Mirrors the `SendViewModel` self-shield path.
        if resumeFromLock == nil && source == .platformBalance {
            guard
                let paymentAccount = platformAccountIndex,
                let credits = platformAmountCredits
            else { return }
            let signer = KeychainSigner(modelContainer: modelContext.container, network: wallet.network ?? platformState.currentNetwork)
            let manager = walletManager
            let walletId = wallet.walletId
            platformShieldPhase = .inFlight
            Task { @MainActor in
                // The fee the screen showed is the shield's limit: Rust
                // plans the inputs again and refuses, before signing, a
                // shield that would keep more. The preflight is also read
                // again here, so the screen then shows the new fee and
                // nothing is sent when it refuses the amount. Its own
                // failure spent nothing and is not a payment failure.
                let shownFeeReserve = platformShieldQuote?.feeReserveCredits
                let quote: PlatformShieldQuote
                do {
                    quote = PlatformShieldQuote(
                        paymentAccount: paymentAccount,
                        preflight: try await manager.shieldedShieldPreflightWithP2pqkh(
                            walletId: walletId, paymentAccount: paymentAccount)
                    )
                } catch {
                    platformShieldPhase = .idle
                    submitError = SubmitError(
                        message: "The shield could not be checked, so nothing was sent: "
                            + PlatformRefusalText.describe(error)
                    )
                    return
                }
                platformShieldQuote = quote
                platformShieldQuoteProblem = nil
                if let refusal = quote.refusal(forAmount: credits) {
                    platformShieldPhase = .idle
                    submitError = SubmitError(message: "\(refusal) Nothing was sent.")
                    return
                }
                do {
                    try await manager.shieldedShieldWithP2pqkh(
                        walletId: walletId,
                        shieldedAccount: 0,
                        paymentAccount: paymentAccount,
                        amount: credits,
                        maxFeeCredits: shownFeeReserve ?? quote.feeReserveCredits,
                        addressSigner: signer
                    )
                    await MainActor.run { platformShieldPhase = .completed }
                } catch {
                    let failure = PaymentFailure.ofPayment(error)
                    await MainActor.run {
                        platformShieldPhase = .failed(
                            title: failure?.title ?? "Shield did not start",
                            message: failure?.message ?? error.localizedDescription
                        )
                    }
                }
            }
            return
        }

        if isDrainMax {
            submitDrainMax()
            return
        }

        // Same rule as Max: a resume is admitted by the manager, so it
        // must not start once a rebuild has reserved its slot.
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            submitError = SubmitError(message: refusal)
            return
        }

        // A resumed lock with a recorded recipient pays that one; Rust
        // refuses any other.
        guard let recipient = lockBoundRecipient ?? recipientRaw43 else { return }

        let walletId = wallet.walletId
        let manager = walletManager

        // The operation id carries the resumed lock's outpoint: resumable
        // locks default to the same wallet-owned shielded recipient, so
        // the coordinator's slot key alone cannot tell two locks apart
        // and would silently reuse the first lock's controller.
        // A fresh shield mints a NEW id per submission: the coordinator
        // retains a completed controller for ~30s, and a fixed marker
        // would match it and rebind — reopening the old result instead
        // of running this submission's body. Minted here, at submission
        // time, so dismissing a completed sheet and shielding again is
        // always a new operation ("resume:<outpoint>" stays stable so a
        // re-tap of the SAME lock still rebinds).
        let operationId: String
        var resuming: AssetLockBuiltOutPoint?
        let body: () async throws -> Void
        // Set for a fresh shield only: a resume names its lock in its id.
        var builtOutPoint: BuiltOutPointRecorder?
        if let lock = resumeFromLock {
            guard let parsed = parseOutPoint(lock.outPointHex) else {
                submitError = SubmitError(
                    message: "Could not parse asset lock outpoint: \(lock.outPointHex)"
                )
                return
            }
            operationId = "resume:\(lock.outPointHex)"
            resuming = .resuming(txid: parsed.txid, vout: parsed.vout)
            body = {
                try await manager.shieldedResumeFundFromAssetLock(
                    walletId: walletId,
                    outPointTxid: parsed.txid,
                    outPointVout: parsed.vout,
                    recipients: [
                        ShieldedFundFromAssetLockRecipient(recipientRaw43: recipient)
                    ]
                )
            }
        } else if isCoinJoinDrain {
            guard let account = coinJoinAccount else { return }
            operationId = "shield:\(UUID().uuidString)"
            let recorder = BuiltOutPointRecorder()
            builtOutPoint = recorder
            body = {
                try await manager.shieldedFundFromCoinJoinDrain(
                    walletId: walletId,
                    coinJoinAccountIndex: account.index,
                    recipients: [
                        ShieldedFundFromAssetLockRecipient(recipientRaw43: recipient)
                    ],
                    onAssetLockBuilt: { recorder.record($0.outPointHex) }
                )
            }
        } else {
            guard
                let fundingAccountIndex = fundingCoreAccountIndex,
                let duffs = parsedDuffs
            else { return }
            operationId = "shield:\(UUID().uuidString)"
            // A fresh lock carries no operation id, so its outpoint, which
            // the SDK reports before persisting the row, is the only thing
            // that ties the row to this attempt.
            let recorder = BuiltOutPointRecorder()
            builtOutPoint = recorder
            body = {
                try await manager.shieldedFundFromAssetLock(
                    walletId: walletId,
                    fundingAccountIndex: fundingAccountIndex,
                    amountDuffs: duffs,
                    recipients: [
                        ShieldedFundFromAssetLockRecipient(recipientRaw43: recipient)
                    ],
                    onAssetLockBuilt: { recorder.record($0.outPointHex) }
                )
            }
        }

        // Single-flight gate via the coordinator. Two levels:
        //   - Same operation (same recipient + operation id) +
        //     in-flight: returns the existing controller (the user
        //     sees the same progress view).
        //   - Any OTHER shielded funding in flight on this wallet —
        //     different recipient, or a different lock/fresh shield
        //     on the same recipient: surfaces a typed "wait" error
        //     pointing at the in-flight blocker. Mirrors the
        //     Rust-side `shield_guard` mutex that serializes all
        //     shield-class ops per wallet.
        let coordinator = walletManager.shieldedFundFromAssetLockCoordinator
        switch coordinator.startFunding(
            walletId: walletId,
            recipientRaw43: recipient,
            operationId: operationId,
            resuming: resuming,
            body: body
        ) {
        case .started(let controller, let bodyScheduled):
            // Only when this call's body runs: a re-presented controller
            // keeps the recorder of the body it ran. The body cannot have
            // started yet: the controller's task is scheduled on the main
            // actor, which this code holds until it returns.
            if bodyScheduled {
                // A resume builds nothing; its progress must not say it does.
                controller.isResumingExistingLock = resumeFromLock != nil
                if let builtOutPoint {
                    controller.builtOutPoint = builtOutPoint
                }
            }
            activeController = controller
            activePhase = controller.phase
        case .blockedByOtherWalletFunding(let blocker):
            submitError = SubmitError(
                message: "Another shielded funding is already in progress on this wallet "
                    + "(recipient \(hexShort(blocker.recipientRaw43))). Shield-class operations "
                    + "are serialised wallet-wide by the Rust runtime — try again after that "
                    + "one finishes."
            )
        }
    }

    /// Max: the drain coordinator stores the operation id before anything
    /// is called, then runs it through the shielded-funding coordinator, so
    /// the progress and terminal sections below are the sibling flow's.
    ///
    /// Shield-to-self only until the SDK can cap the swept amount (#5607):
    /// the drain sweeps whatever is eligible when it runs, which can exceed
    /// the estimate. The own address is read here, at submit, so neither a
    /// cached recipient nor the override text can be paid.
    private func submitDrainMax() {
        // Second boundary behind the disabled toggle: nothing is stored or
        // called for a new Max on mainnet.
        guard isNewMaxAllowed else {
            submitError = SubmitError(
                message: "Nothing was sent. " + Self.maxUnavailableOnMainnetText
            )
            return
        }
        // A rebuild stops SPV and then waits for the manager's fundings, so
        // a drain started now could wait for a ChainLock that never comes.
        // The rebuild refuses to start beside a funding; this is the other
        // side of that rule.
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            submitError = SubmitError(message: refusal)
            return
        }
        guard let quote = drainQuote,
              quote.matches(walletId: wallet.walletId, fundingAccountIndex: drainFundingAccountIndex),
              WalletDrainRules.previewAllowsStart(quote.preview.status)
        else { return }
        let ownAddress: Data?
        do {
            ownAddress = try walletManager.shieldedDefaultAddress(walletId: wallet.walletId)
        } catch {
            submitError = SubmitError(
                message: "Could not read this wallet's shielded address, so nothing was sent: "
                    + error.localizedDescription
            )
            return
        }
        guard let recipient = ownAddress, recipient.count == 43 else {
            submitError = SubmitError(
                message: "This wallet's shielded address is not available yet, so nothing was sent."
            )
            return
        }
        switch walletManager.walletDrainCoordinator.start(
            walletId: wallet.walletId,
            networkRaw: platformState.currentNetwork.rawValue,
            fundingAccountIndex: quote.fundingAccountIndex,
            recipientRaw43: recipient,
            minimumLockDuffs: quote.preview.estimatedLockDuffs,
            minimumRecipientCredits: quote.preview.estimatedRecipientCredits,
            walletManager: walletManager
        ) {
        case .started(let controller):
            activeController = controller
            activePhase = controller.phase
        case .blockedByOtherWalletFunding(let blocker):
            submitError = SubmitError(
                message: "Another shielded funding is already in progress on this wallet "
                    + "(recipient \(hexShort(blocker.recipientRaw43))). Shield-class operations "
                    + "are serialised wallet-wide by the Rust runtime, so try again after that "
                    + "one finishes."
            )
        case .markerWriteFailed(let message):
            submitError = SubmitError(message: message)
        }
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

    // MARK: - Derived

    private struct CoreAccountOption {
        let accountIndex: UInt32
        let balanceDuffs: UInt64
    }

    private struct PlatformAccountOption {
        let accountIndex: UInt32
        /// The account's credits over both address types.
        let funds: PlatformAccountFunds
    }

    /// DIP-17 Platform Payment accounts on this wallet with their
    /// credits over both address types. `accountType == 14` is the
    /// PlatformPayment discriminant; the classical part is summed from
    /// the wallet's `PersistentPlatformAddress` rows, the post-quantum
    /// part from the balances proven for its P2PQKH addresses. An account
    /// with only P2PQKH credits is listed too.
    private var platformAccountOptions: [PlatformAccountOption] {
        let walletId = wallet.walletId
        let classical: [OwnPlatformFunds.Entry] = allPlatformAddresses
            .filter { $0.walletId == walletId }
            .map { (accountIndex: $0.accountIndex, credits: $0.balance) }
        let funds = OwnPlatformFunds.byAccount(
            classical: classical,
            postQuantum: OwnPlatformFunds.postQuantumEntries(postQuantumRecords)
        )
        let persisted = allAccounts
            .filter { $0.wallet.walletId == walletId && $0.accountType == 14 }
            .map { $0.accountIndex }
        return Set(persisted).union(funds.keys).sorted().map { accountIndex in
            PlatformAccountOption(
                accountIndex: accountIndex,
                funds: funds[accountIndex]
                    ?? PlatformAccountFunds(accountIndex: accountIndex, classical: 0, postQuantum: 0)
            )
        }
    }

    /// The preflight's answer for the account selected now, `nil` until
    /// Rust answered for it.
    private var selectedPlatformShieldQuote: PlatformShieldQuote? {
        guard let quote = platformShieldQuote, quote.paymentAccount == platformAccountIndex
        else { return nil }
        return quote
    }

    /// Read the wallet's P2PQKH address records from Rust again. No network
    /// call and no mnemonic.
    private func refreshPostQuantumRecords() {
        let records = OwnPlatformFunds.postQuantumRecords(
            walletManager: walletManager, walletId: wallet.walletId)
        if records != postQuantumRecords { postQuantumRecords = records }
    }

    /// Read Rust's shield preflight for the selected Platform account.
    /// Cached balances only: no network call, no mnemonic.
    private func resolvePlatformShieldQuote() async {
        refreshPostQuantumRecords()
        guard let paymentAccount = platformAccountIndex else {
            platformShieldQuote = nil
            platformShieldQuoteProblem = nil
            return
        }
        do {
            let preflight = try await walletManager.shieldedShieldPreflightWithP2pqkh(
                walletId: wallet.walletId, paymentAccount: paymentAccount)
            platformShieldQuote = PlatformShieldQuote(
                paymentAccount: paymentAccount, preflight: preflight)
            platformShieldQuoteProblem = nil
        } catch {
            platformShieldQuote = nil
            platformShieldQuoteProblem = PlatformRefusalText.describe(error)
        }
    }

    /// Platform branch: the DASH the user typed converted to credits
    /// (1e11/DASH). Distinct from `parsedDuffs` (Core, 1e8/DASH).
    private var platformAmountCredits: UInt64? {
        let raw = platformAmountDash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let dash = Double(raw), dash > 0 else { return nil }
        let creditsDouble = dash * Double(Self.creditsPerDash)
        guard creditsDouble.isFinite, creditsDouble <= Double(UInt64.max) else { return nil }
        return UInt64(creditsDouble.rounded(.toNearestOrAwayFromZero))
    }

    private var coreAccountOptions: [CoreAccountOption] {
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

    private var selectedCoreAccountBalanceDuffs: UInt64 {
        guard let idx = fundingCoreAccountIndex else { return 0 }
        return coreAccountOptions.first(where: { $0.accountIndex == idx })?.balanceDuffs ?? 0
    }

    /// Fresh-build path: L1 duffs the user typed in the Amount field.
    /// Nil on resume (resume reads from the persisted lock).
    private var parsedDuffs: UInt64? {
        guard resumeFromLock == nil else { return nil }
        let raw = amountDash.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let dash = Double(raw), dash > 0 else { return nil }
        let duffsDouble = dash * Double(Self.duffsPerDash)
        guard duffsDouble.isFinite, duffsDouble <= Double(UInt64.max) else { return nil }
        return UInt64(duffsDouble.rounded(.toNearestOrAwayFromZero))
    }

    private var canSubmit: Bool {
        if resumeFromLock != nil {
            return (lockBoundRecipient ?? recipientRaw43) != nil && activeController == nil
        }
        // Platform branch: a chosen account, an idle phase (and no
        // Core controller running), and a positive credit amount that
        // Rust's preflight for that account allows (it can shield, and
        // the amount is within its maximum). No answer yet, no submit.
        if source == .platformBalance {
            let credits = platformAmountCredits ?? 0
            guard let quote = selectedPlatformShieldQuote else { return false }
            return platformShieldPhase == .idle
                && activeController == nil
                && credits > 0
                && quote.refusal(forAmount: credits) == nil
        }
        if source == .coinJoinBalance {
            return coinJoinAccount != nil && recipientRaw43 != nil && activeController == nil
        }
        // Max: only a quote read for this wallet and account index gates
        // submit. The recipient is not checked here: it is always the
        // wallet's own address, read at submit.
        if drainMax {
            guard let quote = drainQuote,
                  quote.matches(walletId: wallet.walletId, fundingAccountIndex: drainFundingAccountIndex)
            else { return false }
            return WalletDrainRules.previewAllowsStart(quote.preview.status)
                && activeController == nil
        }
        let amount = parsedDuffs ?? 0
        return fundingCoreAccountIndex != nil
            && recipientRaw43 != nil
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
        // Platform branch: default to the first Platform Payment
        // account (prefer one with a credit balance), mirroring the
        // Core auto-select. Cheap even when the Core source is active.
        refreshPostQuantumRecords()
        if platformAccountIndex == nil {
            let options = platformAccountOptions
            platformAccountIndex = options
                .first { $0.funds.total > 0 }?.accountIndex
                ?? options.first?.accountIndex
        }
        if recipientRaw43 == nil {
            // Default to the wallet's own bound shielded address —
            // the natural demo case ("shield to self"). The lookup
            // can fail if the wallet hasn't been bound yet; in that
            // case the user has to paste an external recipient. A typed
            // text that is no address stays without a recipient.
            recipientRaw43 = Self.recipient(typed: recipientHex, own: ownShieldedAddress)
        }
    }

    /// The recipient the typed text stands for: this wallet's own address
    /// (`own`, read only then) for no text, the 43 raw bytes of 86 hex characters, and nobody
    /// for anything else. A mistyped or half-typed address must not leave the
    /// button on for the recipient before it.
    nonisolated static func recipient(typed text: String, own: @autoclosure () -> Data?) -> Data? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return own() }
        guard let raw = Data(hexString: trimmed), raw.count == 43 else { return nil }
        return raw
    }

    // MARK: - Formatting

    private func formatDuffs(_ duffs: UInt64) -> String {
        let dash = Double(duffs) / Double(Self.duffsPerDash)
        return String(format: "%.8f DASH", dash)
    }

    /// Credit divisor matches `FundFromAssetLockPlatformAddressView`
    /// / `CreateIdentityView` (1e11 credits/DASH).
    private func formatCredits(_ credits: UInt64) -> String {
        let dash = Double(credits) / 100_000_000_000.0
        return String(format: "%.6f DASH (credits)", dash)
    }

    private func hexShort(_ data: Data) -> String {
        let hex = data.map { String(format: "%02x", $0) }.joined()
        if hex.count <= 16 { return hex }
        let prefix = hex.prefix(8)
        let suffix = hex.suffix(8)
        return "\(prefix)…\(suffix)"
    }

    // MARK: - SubmitError

    private struct SubmitError: Identifiable {
        let id = UUID()
        let message: String
    }
}
