import Combine
import SwiftUI
import SwiftData
import SwiftDashSDK

/// Value-based navigation route to a wallet's tokens in token shielded pools,
/// mirroring `ShieldedActivityRoute`. Pushed from `WalletDetailView` and
/// resolved by a `.navigationDestination(for:)` in `WalletsContentView`.
struct ShieldedTokensRoute: Hashable {
    let walletId: Data
}

// MARK: - List

/// The tokens a wallet holds in the token shielded pools it watches (SH-25).
///
/// Every value comes from Rust (`walletManager.shieldedTokenPoolBalances`):
/// one entry per watched pool and bound account, as the local scan found it.
/// Rust keeps this state in its shielded store, not in SwiftData. The view
/// only formats it: the token's name and decimals when the app has the token
/// locally (matched by contract id and position, display only), otherwise
/// the Base58 token id and the amount in the token's smallest unit. Notes a
/// submitted transfer still holds are not in the balance; Rust reports them
/// apart and the row shows them as "Pending".
///
/// The watched pools are scanned by the ordinary shielded sync, so Refresh
/// (and pull to refresh) runs the app's manual shielded sync and then reads
/// the balances again. A type 28 purchase watches the bought token's pool by
/// itself; "Watch a Token Pool" adds one of the app's known tokens by hand,
/// and swiping a row stops watching that token. **Send** on a row opens
/// `ShieldedTokenSendSheet` for that token and account (type 26, SH-26), and
/// **Unshield** opens `ShieldedTokenUnshieldSheet` (type 27, SH-27), and
/// **Burn** opens `ShieldedTokenBurnSheet` (SH-34).
struct ShieldedTokenPoolsView: View {
    let walletId: Data
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var shieldedService: ShieldedService
    @Query private var tokens: [PersistentToken]

    /// The balances Rust last returned, in its order; `nil` before the first
    /// read finished.
    @State private var balances: [ShieldedTokenPoolBalance]?
    @State private var loadError: String?
    @State private var checkStatus: ShieldedCheckNowStatus = .idle
    @State private var showWatchSheet = false
    @State private var unwatchError: String?
    /// The row whose Send form is open.
    @State private var sendTarget: ShieldedTokenSpendTarget?
    /// The row whose Unshield form is open.
    @State private var unshieldTarget: ShieldedTokenSpendTarget?
    /// The row whose Burn form is open.
    @State private var burnTarget: ShieldedTokenSpendTarget?
    /// Only the newest read may apply its result.
    @State private var readGeneration: UInt64 = 0

    /// The balances grouped by token, in the order Rust listed the tokens.
    private var groups: [TokenGroup] {
        var order: [Data] = []
        var byToken: [Data: [ShieldedTokenPoolBalance]] = [:]
        for balance in balances ?? [] {
            if byToken[balance.tokenId] == nil { order.append(balance.tokenId) }
            byToken[balance.tokenId, default: []].append(balance)
        }
        return order.map { TokenGroup(tokenId: $0, accounts: byToken[$0] ?? []) }
    }

    private struct TokenGroup: Identifiable {
        let tokenId: Data
        let accounts: [ShieldedTokenPoolBalance]
        var id: Data { tokenId }
    }

    /// The app's local record of the token, for its name and decimals only.
    private func knownToken(_ balance: ShieldedTokenPoolBalance) -> PersistentToken? {
        tokens.first {
            $0.contractId == balance.dataContractId
                && $0.position == Int(balance.tokenContractPosition)
        }
    }

    var body: some View {
        List {
            Section {
                Button {
                    Task { await refresh() }
                } label: {
                    HStack {
                        Label("Refresh", systemImage: "arrow.clockwise")
                        if checkStatus == .checking || shieldedService.isSyncing {
                            Spacer()
                            ProgressView()
                        }
                    }
                }
                .disabled(checkStatus == .checking || !shieldedService.canResume)
                .accessibilityIdentifier("shieldedTokens.refreshButton")

                Button {
                    showWatchSheet = true
                } label: {
                    Label("Watch a Token Pool", systemImage: "plus.circle")
                }
                .accessibilityIdentifier("shieldedTokens.watchButton")

                if let text = statusText {
                    Text(text)
                        .font(.caption)
                        .foregroundColor(checkStatus.isFailure ? .red : .secondary)
                        .accessibilityIdentifier("shieldedTokens.refreshStatus")
                }
            } footer: {
                Text("Refresh runs a shielded sync, which scans every watched token pool, then reads the balances again.")
            }

            if let loadError {
                Section {
                    Text(loadError)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("shieldedTokens.loadError")
                }
            }

            if balances == nil, loadError == nil {
                Section {
                    ProgressView()
                        .frame(maxWidth: .infinity)
                        .accessibilityIdentifier("shieldedTokens.loading")
                }
            } else if groups.isEmpty, loadError == nil {
                ContentUnavailableView(
                    "No Watched Token Pools",
                    systemImage: "lock.square.stack",
                    description: Text("Buying a token from the shielded pool watches its pool. You can also watch a token's pool by hand.")
                )
                .accessibilityIdentifier("shieldedTokens.empty")
            }

            ForEach(groups) { group in
                Section {
                    ForEach(group.accounts, id: \.self) { balance in
                        row(balance, showsAccount: group.accounts.count > 1)
                    }
                } header: {
                    tokenHeader(group)
                }
            }
        }
        .accessibilityIdentifier("shieldedTokens.list")
        .navigationTitle("Shielded Tokens")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button {
                    Task { await refresh() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .disabled(checkStatus == .checking || !shieldedService.canResume)
                .accessibilityIdentifier("shieldedTokens.toolbarRefreshButton")
            }
        }
        .task(id: ObjectIdentifier(walletManager)) { await loadBalances() }
        .refreshable { await refresh() }
        // A finished sync pass (manual or background) may have scanned the
        // watched pools: read again.
        .onReceive(walletManager.$lastShieldedSyncEvent.dropFirst()) { event in
            if ShieldedSyncEventScope.covers(event, walletId: walletId) {
                Task { await loadBalances() }
            }
        }
        // A Clear purges the shielded store without a sync event.
        .onReceive(shieldedService.$localStateClearCount.dropFirst()) { _ in
            Task { await loadBalances() }
        }
        .sheet(isPresented: $showWatchSheet) {
            ShieldedTokenPoolWatchSheet(
                walletId: walletId,
                watched: balances ?? [],
                onWatched: { Task { await loadBalances() } }
            )
        }
        .sheet(item: $sendTarget) { target in
            ShieldedTokenSendSheet(
                walletId: walletId,
                target: target,
                token: knownToken(target.balance),
                onSubmitted: { Task { await loadBalances() } }
            )
        }
        .sheet(item: $unshieldTarget) { target in
            ShieldedTokenUnshieldSheet(
                walletId: walletId,
                target: target,
                token: knownToken(target.balance),
                onSubmitted: { Task { await loadBalances() } }
            )
        }
        .sheet(item: $burnTarget) { target in
            ShieldedTokenBurnSheet(
                walletId: walletId,
                target: target,
                token: knownToken(target.balance),
                onSubmitted: { Task { await loadBalances() } }
            )
        }
        .alert(
            "Could not stop watching",
            isPresented: Binding(
                get: { unwatchError != nil },
                set: { if !$0 { unwatchError = nil } }
            )
        ) {
            Button("OK") { unwatchError = nil }
        } message: {
            Text(unwatchError ?? "")
        }
    }

    /// The line under Refresh; `nil` when there is nothing to say.
    private var statusText: String? {
        switch checkStatus {
        case .requested:
            return "Sync requested. Each token shows its own last scan result."
        default:
            return checkStatus.text
        }
    }

    @ViewBuilder
    private func tokenHeader(_ group: TokenGroup) -> some View {
        let first = group.accounts.first
        let known = first.flatMap { knownToken($0) }
        VStack(alignment: .leading, spacing: 2) {
            Text(known?.displayName ?? group.tokenId.toBase58String())
                .textCase(nil)
                .lineLimit(1)
                .truncationMode(.middle)
            if known != nil {
                Text(group.tokenId.toBase58String())
                    .font(.caption2.monospaced())
                    .textCase(nil)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .accessibilityIdentifier("shieldedTokens.tokenHeader.\(group.tokenId.toBase58String())")
    }

    @ViewBuilder
    private func row(_ balance: ShieldedTokenPoolBalance, showsAccount: Bool) -> some View {
        let known = knownToken(balance)
        VStack(alignment: .leading, spacing: 4) {
            if showsAccount {
                Text("Account \(balance.accountIndex)")
                    .font(.caption.weight(.semibold))
                    .foregroundColor(.secondary)
            }
            HStack {
                Text("Balance")
                Spacer()
                Text(Self.amountText(balance.balance, token: known))
                    .font(.body.monospacedDigit().weight(.semibold))
                    .accessibilityIdentifier("shieldedTokens.balance")
            }
            Text("\(balance.unspentNoteCount) unspent \(balance.unspentNoteCount == 1 ? "note" : "notes")")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("shieldedTokens.noteCount")
            if balance.reservedBalance > 0 {
                Text("Pending: \(Self.amountText(balance.reservedBalance, token: known))")
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("shieldedTokens.pendingBalance")
            }
            Text(Self.scanText(balance))
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("shieldedTokens.scanState")
            if let lastError = balance.lastError {
                Text("Last scan stopped: \(lastError)")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("shieldedTokens.lastError")
            }
            HStack(spacing: 24) {
                Button {
                    sendTarget = ShieldedTokenSpendTarget(balance: balance, showsAccount: showsAccount)
                } label: {
                    Label("Send", systemImage: "paperplane")
                }
                .buttonStyle(.borderless)
                .disabled(balance.balance == 0)
                .accessibilityIdentifier("shieldedTokens.sendButton")
                Button {
                    unshieldTarget = ShieldedTokenSpendTarget(balance: balance, showsAccount: showsAccount)
                } label: {
                    Label("Unshield", systemImage: "lock.open")
                }
                .buttonStyle(.borderless)
                .disabled(balance.balance == 0)
                .accessibilityIdentifier("shieldedTokens.unshieldButton")
                Button(role: .destructive) {
                    burnTarget = ShieldedTokenSpendTarget(balance: balance, showsAccount: showsAccount)
                } label: {
                    Label("Burn", systemImage: "flame")
                }
                .buttonStyle(.borderless)
                .disabled(balance.balance == 0)
                .accessibilityIdentifier("shieldedTokens.burnButton")
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier(
            "shieldedTokens.row.\(balance.tokenId.toBase58String()).\(balance.accountIndex)"
        )
        .swipeActions(edge: .trailing) {
            Button(role: .destructive) {
                Task { await unwatch(balance.tokenId) }
            } label: {
                Label("Unwatch", systemImage: "eye.slash")
            }
            .accessibilityIdentifier("shieldedTokens.unwatchButton")
        }
    }

    /// The amount with the token's decimals when the app has the token,
    /// otherwise the raw count in the token's smallest unit.
    static func amountText(_ amount: UInt64, token: PersistentToken?) -> String {
        guard let token else { return "\(amount) (smallest units)" }
        return PersistentToken.formatSupply(String(amount), decimals: token.decimals)
    }

    static func scanText(_ balance: ShieldedTokenPoolBalance) -> String {
        guard let scanned = balance.scannedNoteCount else { return "Not scanned yet" }
        var text: String
        if let pool = balance.poolNoteCount {
            text = "Scanned \(scanned) of \(pool) notes"
        } else {
            text = "Scanned \(scanned) notes"
        }
        if let height = balance.scannedHeight {
            text += " (height \(height))"
        }
        return text
    }

    private func loadBalances() async {
        readGeneration &+= 1
        let generation = readGeneration
        do {
            let result = try await walletManager.shieldedTokenPoolBalances(walletId: walletId)
            guard generation == readGeneration else { return }
            balances = result
            loadError = nil
        } catch {
            guard generation == readGeneration else { return }
            loadError = "Could not read the token pool balances: \(error.localizedDescription)"
        }
    }

    /// The app's existing manual shielded sync (it syncs every bound wallet,
    /// scanning their watched token pools), then a fresh read.
    private func refresh() async {
        checkStatus = .checking
        let outcome = await shieldedService.manualSync()
        checkStatus = .after(outcome)
        await loadBalances()
    }

    private func unwatch(_ tokenId: Data) async {
        do {
            try await walletManager.shieldedTokenPoolUnwatch(walletId: walletId, tokenId: tokenId)
        } catch {
            unwatchError = error.localizedDescription
        }
        await loadBalances()
    }
}

// MARK: - Send

/// The row a Send or Unshield form is open for: one token and one account.
struct ShieldedTokenSpendTarget: Identifiable {
    let balance: ShieldedTokenPoolBalance
    /// The token has more than one account row, so the form names the
    /// account it sends from.
    let showsAccount: Bool
    var id: Data {
        var id = balance.tokenId
        withUnsafeBytes(of: balance.accountIndex.bigEndian) { id.append(contentsOf: $0) }
        return id
    }
}

/// Send tokens from one account's notes in a token's shielded pool to an
/// Orchard address in that pool (type 26, SH-26) through
/// `walletManager.shieldedTokenTransfer`. Rust decides everything: it checks
/// the amount, the token and the network, picks the token notes and the
/// credit pool notes that pay the fee, proves, broadcasts and records the
/// activity. The form only reads the recipient (a pasted bech32m Orchard
/// address, or this account's own one) and the amount, and shows Rust's fee
/// preview and answer. Send stays off until Rust has quoted the typed amount
/// (`ShieldedTokenSpendFeeLine`), and stays off on Rust's refusal there.
/// The recipient and amount are read-only while it proves and after the
/// result.
///
/// A wallet with an identity can have the identity pay instead (SH-32):
/// **Fee paid by → Identity** sends the same transfer as a token batch the
/// chosen identity signs, through
/// `walletManager.shieldedTokenTransferFromIdentity`. That route has no fee
/// quote and takes no credit pool notes; Rust checks the identity's credits
/// before it proves.
///
/// The amount is typed in the token's smallest unit, as a whole number, and
/// passed to Rust unchanged. The app's cached token decimals can be stale or
/// from another network, so they never convert the amount; when the app has
/// them they only give a non-authoritative hint under the field.
struct ShieldedTokenSendSheet: View {
    let walletId: Data
    let target: ShieldedTokenSpendTarget
    /// The app's local record of the token, for its name and decimals only.
    let token: PersistentToken?
    let onSubmitted: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var platformState: AppState
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    /// The wallet's identities, any of which can pay the fee.
    @Query private var identities: [PersistentIdentity]

    @State private var feePayer: ShieldedTokenFeePayer = .creditPool
    /// The identity chosen to sign the transfer and pay its fee.
    @State private var payingIdentityId: Data?
    @State private var recipientText = ""
    @State private var amountText = ""
    @State private var isSubmitting = false
    /// Rust accepted the transfer, or it may have gone through: either way
    /// the form must not send it again.
    @State private var resultMessage: String?
    @State private var resultMayHaveGoneThrough = false
    @State private var errorMessage: String?
    @State private var feeState: ShieldedTokenSpendFeeState = .idle

    init(
        walletId: Data,
        target: ShieldedTokenSpendTarget,
        token: PersistentToken?,
        onSubmitted: @escaping () -> Void
    ) {
        self.walletId = walletId
        self.target = target
        self.token = token
        self.onSubmitted = onSubmitted
        _identities = Query(
            filter: #Predicate<PersistentIdentity> { $0.wallet?.walletId == walletId }
        )
    }

    private var balance: ShieldedTokenPoolBalance { target.balance }

    private var payingIdentity: PersistentIdentity? {
        guard let payingIdentityId else { return nil }
        return identities.first { $0.identityId == payingIdentityId }
    }

    /// The 43 raw bytes of the typed recipient when it is an Orchard address
    /// on the current network.
    private var recipientRaw: Data? {
        let trimmed = recipientText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        guard case .orchard(let raw) = DashAddress.parse(trimmed, network: platformState.currentNetwork).type
        else { return nil }
        return raw
    }

    private var trimmedAmountText: String {
        amountText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The amount in the token's smallest unit: the typed whole number,
    /// exactly. `nil` for empty text and for anything else (a decimal point,
    /// a sign, other characters, or a number past `UInt64`).
    private var amount: UInt64? { Self.smallestUnitAmount(trimmedAmountText) }

    /// The typed text is not a whole number of smallest units.
    private var amountRefused: Bool { !trimmedAmountText.isEmpty && amount == nil }

    /// Parse `text` as a whole number of the token's smallest unit: ASCII
    /// digits only, nothing rounded or converted.
    static func smallestUnitAmount(_ text: String) -> UInt64? {
        guard !text.isEmpty, text.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) else {
            return nil
        }
        return UInt64(text)
    }

    /// This account's own default Orchard address, when the wallet's
    /// shielded account is bound.
    private var ownAddress: String? {
        walletManager.shieldedDisplayAddress(
            walletId: walletId,
            account: balance.accountIndex,
            network: platformState.currentNetwork
        )
    }

    /// With the fee from the credit pool, Send waits for Rust's quote of the
    /// typed amount. An identity-paid transfer has no quote (Platform meters
    /// its fee), so it only needs the identity; Rust refuses one short of
    /// credits before it proves anything.
    private var canSubmit: Bool {
        guard !isSubmitting, resultMessage == nil, recipientRaw != nil, amount != nil else {
            return false
        }
        switch feePayer {
        case .creditPool:
            return feeState.allowsSubmit(amount: amount)
        case .identity:
            return payingIdentity != nil
        }
    }

    /// A spend is in flight or was sent: the inputs are read-only and the
    /// fee line asks nothing.
    private var isLocked: Bool { isSubmitting || resultMessage != nil }

    var body: some View {
        NavigationStack {
            Form {
                ShieldedTokenSpendSourceSection(target: target, token: token)

                Section {
                    TextField("tdash1… or dash1…", text: $recipientText, axis: .vertical)
                        .font(.caption.monospaced())
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenSend.recipient")
                    HStack {
                        Button {
                            if let pasted = UIPasteboard.general.string {
                                recipientText = pasted.trimmingCharacters(in: .whitespacesAndNewlines)
                            }
                        } label: {
                            Label("Paste", systemImage: "doc.on.clipboard")
                        }
                        .buttonStyle(.borderless)
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenSend.pasteButton")
                        Spacer()
                        if let ownAddress {
                            Button {
                                recipientText = ownAddress
                            } label: {
                                Label("My Address", systemImage: "person.crop.circle")
                            }
                            .buttonStyle(.borderless)
                            .disabled(isLocked)
                            .accessibilityIdentifier("shieldedTokenSend.ownAddressButton")
                        }
                    }
                    if !recipientText.isEmpty, recipientRaw == nil {
                        Text("Not a shielded (Orchard) address on this network.")
                            .font(.caption)
                            .foregroundColor(.red)
                    }
                } header: {
                    Text("Recipient")
                } footer: {
                    Text("A shielded (Orchard) address. The tokens stay in the token's shielded pool.")
                }

                Section {
                    TextField("0", text: $amountText)
                        .keyboardType(.numberPad)
                        .font(.body.monospacedDigit())
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenSend.amount")
                    ShieldedTokenAmountFeedback(
                        refused: amountRefused,
                        amount: amount,
                        token: token,
                        idPrefix: "shieldedTokenSend"
                    )
                    if feePayer == .creditPool {
                        ShieldedTokenSpendFeeLine(
                            walletId: walletId,
                            balance: balance,
                            kind: .shieldedTransfer,
                            amount: amount,
                            isPaused: isLocked,
                            accessibilityId: "shieldedTokenSend.fee",
                            state: $feeState
                        )
                    }
                } header: {
                    Text("Amount (smallest unit)")
                } footer: {
                    Text("A whole number of the token's smallest unit, sent exactly as typed.")
                }

                ShieldedTokenFeePayerSection(
                    identities: identities,
                    feePayer: $feePayer,
                    payingIdentityId: $payingIdentityId,
                    isLocked: isLocked,
                    idPrefix: "shieldedTokenSend",
                    identityPickerId: "shieldedTokenSend.identityPicker",
                    identityNote: "The identity signs the transfer and pays its fee in credits. Platform meters that fee, so there is no quote; the transfer is refused before proving when the identity is short of credits."
                )

                Section {
                    Button {
                        Task { await submit() }
                    } label: {
                        HStack {
                            Text(isSubmitting ? "Proving and broadcasting…" : "Send")
                            if isSubmitting {
                                Spacer()
                                ProgressView()
                            }
                        }
                    }
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("shieldedTokenSend.submit")
                } footer: {
                    Text(
                        feePayer == .creditPool
                            ? "The fee is paid from this account's shielded credit balance."
                            : "The fee is paid from the chosen identity's credits. This transfer is not listed in Shielded Activity."
                    )
                }

                if let resultMessage {
                    Section {
                        Text(resultMessage)
                            .font(.callout)
                            .foregroundColor(resultMayHaveGoneThrough ? .orange : .green)
                            .accessibilityIdentifier("shieldedTokenSend.result")
                    }
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("shieldedTokenSend.error")
                    }
                }
            }
            .accessibilityIdentifier("shieldedTokenSend.form")
            .navigationTitle("Send Shielded Tokens")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(resultMessage == nil ? "Cancel" : "Done") { dismiss() }
                        .disabled(isSubmitting)
                        .accessibilityIdentifier("shieldedTokenSend.close")
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            // A refusal is about the amount, recipient and fee payer it was
            // given: it must not stay beside different ones.
            .onChange(of: feePayer) { _, _ in errorMessage = nil }
            .onChange(of: amountText) { _, _ in errorMessage = nil }
            .onChange(of: recipientText) { _, _ in errorMessage = nil }
            .onChange(of: payingIdentityId) { _, _ in errorMessage = nil }
        }
    }

    private func submit() async {
        guard canSubmit, let recipient = recipientRaw, let amount else { return }
        let payer = feePayer
        let identityId = payingIdentity?.identityId
        isSubmitting = true
        errorMessage = nil
        defer { isSubmitting = false }
        do {
            // Per-operation spend authority: the resolver fires for this
            // spend only.
            switch payer {
            case .creditPool:
                try await walletManager.shieldedTokenTransfer(
                    walletId: walletId,
                    resolver: MnemonicResolver(),
                    account: balance.accountIndex,
                    dataContractId: balance.dataContractId,
                    tokenContractPosition: balance.tokenContractPosition,
                    recipientRaw43: recipient,
                    amount: amount
                )
            case .identity:
                guard let identityId else { return }
                try await walletManager.shieldedTokenTransferFromIdentity(
                    walletId: walletId,
                    resolver: MnemonicResolver(),
                    account: balance.accountIndex,
                    identityId: identityId,
                    dataContractId: balance.dataContractId,
                    tokenContractPosition: balance.tokenContractPosition,
                    recipientRaw43: recipient,
                    amount: amount,
                    identitySigner: KeychainSigner(
                        modelContainer: modelContext.container,
                        network: platformState.currentNetwork
                    )
                )
            }
            resultMayHaveGoneThrough = false
            resultMessage = "Submitted, pending until the next shielded sync. Do not send it again."
            onSubmitted()
        } catch let unconfirmed as PlatformWalletError
            where SendViewModel.mayHaveGoneThrough(unconfirmed) {
            // The transfer may already be on chain and Rust keeps its notes
            // reserved: report it without inviting a retry, which would sign
            // a second transfer.
            resultMayHaveGoneThrough = true
            resultMessage = "The transfer may have gone through; a shielded sync confirms it once it lands. Do not retry. (\(unconfirmed.localizedDescription))"
            onSubmitted()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Fee preview

/// What a token pool spend form knows about its fee. Every value is Rust's:
/// `quoted` holds its preview and `refused` its message, each for the amount
/// it was asked for.
enum ShieldedTokenSpendFeeState: Equatable {
    case idle
    case loading
    case quoted(amount: UInt64, preview: ShieldedTokenSpendPreview)
    case refused(amount: UInt64, message: String)

    /// The state to show when a quote for `amount` starts. An answer already
    /// held for the same amount is kept, so a re-ask after a shielded sync
    /// refreshes in place; any other state becomes `loading`, and a `nil`
    /// amount becomes `idle`.
    func startingQuote(for amount: UInt64?) -> ShieldedTokenSpendFeeState {
        guard let amount else { return .idle }
        switch self {
        case .quoted(let held, _) where held == amount:
            return self
        case .refused(let held, _) where held == amount:
            return self
        default:
            return .loading
        }
    }

    /// The form may submit `amount` only once Rust has quoted exactly that
    /// amount.
    func allowsSubmit(amount: UInt64?) -> Bool {
        guard let amount, case .quoted(let quoted, _) = self else { return false }
        return quoted == amount
    }
}

/// The fee line of a token pool spend form, from Rust's local preview
/// (`walletManager.shieldedTokenSpendPreview`): the fee in credits and the
/// notes the spend would take, or Rust's refusal when the spend would be
/// refused on the wallet's notes. Asks again a moment after the amount stops
/// changing, and after a shielded sync of the wallet or a clear of the local
/// shielded state (a newer ask cancels the pending one). Writes the answer
/// to `state`, which the form reads to keep its submit button off until Rust
/// has quoted the typed amount. While `isPaused` it keeps what it shows and
/// asks nothing; leaving the pause asks again. Never computes a fee.
struct ShieldedTokenSpendFeeLine: View {
    let walletId: Data
    let balance: ShieldedTokenPoolBalance
    let kind: ShieldedTokenPoolSpendKind
    /// The amount in the token's smallest unit; `nil` while the field does
    /// not parse.
    let amount: UInt64?
    /// A spend is in flight or was sent: it holds the notes, so a preview
    /// would report them as missing.
    let isPaused: Bool
    let accessibilityId: String
    @Binding var state: ShieldedTokenSpendFeeState

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var shieldedService: ShieldedService
    /// Bumped by the wallet-scoped shielded sync completions and local-state
    /// clears that also refresh the balance list: the notes Rust prices from
    /// may have changed, so the preview is asked again.
    @State private var localStateRevision: UInt64 = 0

    /// What the preview task is keyed by: a new amount, a new local state or
    /// a change of pause cancels the pending ask and starts another.
    private struct QuoteKey: Equatable {
        let amount: UInt64?
        let localStateRevision: UInt64
        let isPaused: Bool
    }

    var body: some View {
        // The task and the receivers sit on one stable row. On the switch
        // itself each branch is its own Form row, so every state change
        // would replace the row, restart the task and ask again, forever.
        VStack(alignment: .leading, spacing: 0) {
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: QuoteKey(amount: amount, localStateRevision: localStateRevision, isPaused: isPaused)) {
            await quote()
        }
        .onReceive(walletManager.$lastShieldedSyncEvent.dropFirst()) { event in
            if ShieldedSyncEventScope.covers(event, walletId: walletId) {
                localStateRevision &+= 1
            }
        }
        .onReceive(shieldedService.$localStateClearCount.dropFirst()) { _ in
            localStateRevision &+= 1
        }
    }

    @ViewBuilder
    private var content: some View {
        switch state {
        case .idle:
            Text("Enter an amount to see the fee.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier(accessibilityId)
        case .loading:
            HStack {
                Text("Fee")
                Spacer()
                ProgressView()
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(accessibilityId)
        case .quoted(_, let preview):
            VStack(alignment: .leading, spacing: 2) {
                LabeledContent("Fee", value: formatCreditsAsDash(preview.fee))
                Text("Spends \(preview.tokenNotes) token \(preview.tokenNotes == 1 ? "note" : "notes"); \(preview.feeNotes) credit \(preview.feeNotes == 1 ? "note pays" : "notes pay") the fee.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(accessibilityId)
        case .refused(_, let message):
            Text(message)
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier(accessibilityId)
        }
    }

    private func quote() async {
        guard !isPaused else { return }
        state = state.startingQuote(for: amount)
        guard let amount else { return }
        // Debounce: a newer amount cancels this task during the wait.
        do {
            try await Task.sleep(nanoseconds: 400_000_000)
        } catch {
            return
        }
        do {
            let preview = try await walletManager.shieldedTokenSpendPreview(
                walletId: walletId,
                account: balance.accountIndex,
                dataContractId: balance.dataContractId,
                tokenContractPosition: balance.tokenContractPosition,
                kind: kind,
                amount: amount
            )
            guard !Task.isCancelled else { return }
            state = .quoted(amount: amount, preview: preview)
        } catch {
            guard !Task.isCancelled else { return }
            state = .refused(amount: amount, message: error.localizedDescription)
        }
    }
}

/// What a token pool spend form shows under its smallest-unit amount: an
/// error when the text is not a whole number (`<idPrefix>.precisionError`),
/// otherwise, when the app has the token cached, the approximate token amount
/// at the cached decimals (`<idPrefix>.decimalsHint`). The hint is display
/// only: the cached decimals may be stale or from another network, so they
/// never change what is sent.
struct ShieldedTokenAmountFeedback: View {
    let refused: Bool
    let amount: UInt64?
    let token: PersistentToken?
    let idPrefix: String

    var body: some View {
        if refused {
            Text("Enter a whole number of the token's smallest unit: no decimal point or other characters.")
                .font(.caption)
                .foregroundColor(.red)
                .accessibilityIdentifier("\(idPrefix).precisionError")
        } else if let amount, let token {
            Text("≈ \(formatTokenAmount(amount, decimals: token.decimals)) tokens if the token has \(token.decimals) decimals (from this app's token cache).")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("\(idPrefix).decimalsHint")
        }
    }
}

/// The token, account and balances at the top of a token pool spend form.
struct ShieldedTokenSpendSourceSection: View {
    let target: ShieldedTokenSpendTarget
    let token: PersistentToken?

    var body: some View {
        Section {
            LabeledContent("Token", value: token?.displayName ?? target.balance.tokenId.toBase58String())
            if target.showsAccount {
                LabeledContent("From account", value: "\(target.balance.accountIndex)")
            }
            // In smallest units, the unit the amount is typed in.
            LabeledContent("Available", value: "\(target.balance.balance) (smallest units)")
            if target.balance.reservedBalance > 0 {
                LabeledContent("Pending", value: "\(target.balance.reservedBalance) (smallest units)")
            }
        }
    }
}

// MARK: - Fee payer

/// Who pays the fee of a spend from a token's shielded pool. The two are
/// different transitions: the pool-paid one spends the account's shielded
/// credits, the identity-paid one is a token batch an identity signs.
enum ShieldedTokenFeePayer: String, CaseIterable, Identifiable {
    case creditPool = "Shielded credits"
    case identity = "Identity"

    var id: String { rawValue }
}

/// The **Fee** section of the Send and Unshield forms: the choice of who
/// pays and, for an identity, which of the wallet's identities. Shown only
/// when the wallet has an identity. The form only reads the choice; Rust
/// checks the identity's credits and picks its signing key.
struct ShieldedTokenFeePayerSection: View {
    /// The wallet's identities, any of which can pay the fee.
    let identities: [PersistentIdentity]
    @Binding var feePayer: ShieldedTokenFeePayer
    @Binding var payingIdentityId: Data?
    let isLocked: Bool
    /// The form's accessibility prefix (`shieldedTokenSend`, `shieldedTokenUnshield`).
    let idPrefix: String
    /// The accessibility id of the paying identity's menu. The Unshield form
    /// already has an `identityPicker`, for its recipient.
    let identityPickerId: String
    /// What the identity-paid route means for this form, shown under the picker.
    let identityNote: String

    private var payingIdentity: PersistentIdentity? {
        guard let payingIdentityId else { return nil }
        return identities.first { $0.identityId == payingIdentityId }
    }

    var body: some View {
        if !identities.isEmpty {
            Section {
                Picker("Fee paid by", selection: $feePayer) {
                    ForEach(ShieldedTokenFeePayer.allCases) { payer in
                        Text(payer.rawValue).tag(payer)
                    }
                }
                .pickerStyle(.segmented)
                .disabled(isLocked)
                .accessibilityIdentifier("\(idPrefix).feePayer")
                if feePayer == .identity {
                    Menu {
                        ForEach(identities, id: \.identityId) { identity in
                            Button(identity.displayName) {
                                payingIdentityId = identity.identityId
                            }
                        }
                    } label: {
                        Label(
                            payingIdentity?.displayName ?? "Choose an identity",
                            systemImage: "person.crop.circle"
                        )
                    }
                    .disabled(isLocked)
                    .accessibilityIdentifier(identityPickerId)
                    Text(identityNote)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .accessibilityIdentifier("\(idPrefix).identityFeeNote")
                }
            } header: {
                Text("Fee")
            }
            .onChange(of: feePayer) { _, payer in
                // The only identity of the wallet needs no choosing.
                if payer == .identity, payingIdentityId == nil, identities.count == 1 {
                    payingIdentityId = identities.first?.identityId
                }
            }
        }
    }
}

// MARK: - Unshield

/// Move tokens from one account's notes in a token's shielded pool into an
/// existing identity's token balance (type 27, SH-27) through
/// `walletManager.shieldedTokenUnshield`. Rust decides everything, as for
/// `ShieldedTokenSendSheet`. The form only reads the recipient identity (one
/// of this wallet's identities, or a pasted Base58 id decoded with
/// `Data.identifier(fromBase58:)`) and the amount, and shows Rust's fee
/// preview and answer. The amount is a whole number of the token's smallest
/// unit, passed to Rust unchanged, exactly as in `ShieldedTokenSendSheet`.
/// Unshield stays off until Rust has quoted the typed amount, as Send does.
/// The recipient and amount are read-only while it proves and after the
/// result.
///
/// A wallet with an identity can have an identity pay instead (SH-33):
/// **Fee paid by → Identity** sends the unshield as a token batch the chosen
/// identity signs, through `walletManager.shieldedTokenUnshieldFromIdentity`.
/// The paying identity and the recipient are chosen separately and need not
/// be the same. That route has no fee quote and takes no credit pool notes;
/// Rust checks the identity's credits before it proves.
struct ShieldedTokenUnshieldSheet: View {
    let walletId: Data
    let target: ShieldedTokenSpendTarget
    /// The app's local record of the token, for its name and decimals only.
    let token: PersistentToken?
    let onSubmitted: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var platformState: AppState
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @Query private var identities: [PersistentIdentity]

    @State private var feePayer: ShieldedTokenFeePayer = .creditPool
    /// The identity chosen to sign the unshield and pay its fee.
    @State private var payingIdentityId: Data?
    @State private var recipientText = ""
    @State private var amountText = ""
    @State private var isSubmitting = false
    /// Rust accepted the unshield, or it may have gone through: either way
    /// the form must not send it again.
    @State private var resultMessage: String?
    @State private var resultMayHaveGoneThrough = false
    @State private var errorMessage: String?
    @State private var feeState: ShieldedTokenSpendFeeState = .idle

    init(
        walletId: Data,
        target: ShieldedTokenSpendTarget,
        token: PersistentToken?,
        onSubmitted: @escaping () -> Void
    ) {
        self.walletId = walletId
        self.target = target
        self.token = token
        self.onSubmitted = onSubmitted
        _identities = Query(
            filter: #Predicate<PersistentIdentity> { $0.wallet?.walletId == walletId }
        )
    }

    private var balance: ShieldedTokenPoolBalance { target.balance }

    /// The 32-byte identity id the recipient field decodes to.
    private var recipientId: Data? {
        let trimmed = recipientText.trimmingCharacters(in: .whitespacesAndNewlines)
        // A 32-byte id is at most 44 Base58 characters; longer text is
        // refused before it is decoded.
        guard !trimmed.isEmpty,
              trimmed.utf8.count <= 44,
              let id = Data.identifier(fromBase58: trimmed),
              id.count == 32
        else { return nil }
        return id
    }

    /// The wallet's identity the recipient field names, for its name.
    private var recipientIdentity: PersistentIdentity? {
        guard let recipientId else { return nil }
        return identities.first { $0.identityId == recipientId }
    }

    private var trimmedAmountText: String {
        amountText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The amount in the token's smallest unit: the typed whole number,
    /// exactly, parsed as the Send form parses it.
    private var amount: UInt64? { ShieldedTokenSendSheet.smallestUnitAmount(trimmedAmountText) }

    /// The typed text is not a whole number of smallest units.
    private var amountRefused: Bool { !trimmedAmountText.isEmpty && amount == nil }

    /// The wallet's identity chosen to pay the fee.
    private var payingIdentity: PersistentIdentity? {
        guard let payingIdentityId else { return nil }
        return identities.first { $0.identityId == payingIdentityId }
    }

    /// With the fee from the credit pool, Unshield waits for Rust's quote of
    /// the typed amount. An identity-paid unshield has no quote (Platform
    /// meters its fee), so it only needs the identity; Rust refuses one
    /// short of credits before it proves anything.
    private var canSubmit: Bool {
        guard !isSubmitting, resultMessage == nil, recipientId != nil, amount != nil else {
            return false
        }
        switch feePayer {
        case .creditPool:
            return feeState.allowsSubmit(amount: amount)
        case .identity:
            return payingIdentity != nil
        }
    }

    /// A spend is in flight or was sent: the inputs are read-only and the
    /// fee line asks nothing.
    private var isLocked: Bool { isSubmitting || resultMessage != nil }

    var body: some View {
        NavigationStack {
            Form {
                ShieldedTokenSpendSourceSection(target: target, token: token)

                Section {
                    TextField("Identity ID (Base58)", text: $recipientText, axis: .vertical)
                        .font(.caption.monospaced())
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenUnshield.recipient")
                    HStack {
                        Button {
                            if let pasted = UIPasteboard.general.string {
                                recipientText = pasted.trimmingCharacters(in: .whitespacesAndNewlines)
                            }
                        } label: {
                            Label("Paste", systemImage: "doc.on.clipboard")
                        }
                        .buttonStyle(.borderless)
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenUnshield.pasteButton")
                        Spacer()
                        if !identities.isEmpty {
                            Menu {
                                ForEach(identities, id: \.identityId) { identity in
                                    Button(identity.displayName) {
                                        recipientText = identity.identityIdBase58
                                    }
                                }
                            } label: {
                                Label("My Identities", systemImage: "person.crop.circle")
                            }
                            .disabled(isLocked)
                            .accessibilityIdentifier("shieldedTokenUnshield.identityPicker")
                        }
                    }
                    if let recipientIdentity {
                        Text(recipientIdentity.displayName)
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("shieldedTokenUnshield.recipientName")
                    } else if !recipientText.isEmpty, recipientId == nil {
                        Text("Not a Base58 identity id.")
                            .font(.caption)
                            .foregroundColor(.red)
                    }
                } header: {
                    Text("Recipient Identity")
                } footer: {
                    Text("The tokens leave the shielded pool and are added to this identity's token balance, where they are public.")
                }

                Section {
                    TextField("0", text: $amountText)
                        .keyboardType(.numberPad)
                        .font(.body.monospacedDigit())
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenUnshield.amount")
                    ShieldedTokenAmountFeedback(
                        refused: amountRefused,
                        amount: amount,
                        token: token,
                        idPrefix: "shieldedTokenUnshield"
                    )
                    if feePayer == .creditPool {
                        ShieldedTokenSpendFeeLine(
                            walletId: walletId,
                            balance: balance,
                            kind: .unshield,
                            amount: amount,
                            isPaused: isLocked,
                            accessibilityId: "shieldedTokenUnshield.fee",
                            state: $feeState
                        )
                    }
                } header: {
                    Text("Amount (smallest unit)")
                } footer: {
                    Text(
                        feePayer == .creditPool
                            ? "A whole number of the token's smallest unit, sent exactly as typed. The fee is paid from this account's shielded credit balance."
                            : "A whole number of the token's smallest unit, sent exactly as typed. The fee is paid from the chosen identity's credits. This unshield is not listed in Shielded Activity."
                    )
                }

                ShieldedTokenFeePayerSection(
                    identities: identities,
                    feePayer: $feePayer,
                    payingIdentityId: $payingIdentityId,
                    isLocked: isLocked,
                    idPrefix: "shieldedTokenUnshield",
                    identityPickerId: "shieldedTokenUnshield.feeIdentityPicker",
                    identityNote: "The identity signs the unshield and pays its fee in credits; it need not be the recipient. Platform meters that fee, so there is no quote; the unshield is refused before proving when the identity is short of credits."
                )

                Section {
                    Button {
                        Task { await submit() }
                    } label: {
                        HStack {
                            Text(isSubmitting ? "Proving and broadcasting…" : "Unshield")
                            if isSubmitting {
                                Spacer()
                                ProgressView()
                            }
                        }
                    }
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("shieldedTokenUnshield.submit")
                }

                if let resultMessage {
                    Section {
                        Text(resultMessage)
                            .font(.callout)
                            .foregroundColor(resultMayHaveGoneThrough ? .orange : .green)
                            .accessibilityIdentifier("shieldedTokenUnshield.result")
                    }
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("shieldedTokenUnshield.error")
                    }
                }
            }
            .accessibilityIdentifier("shieldedTokenUnshield.form")
            .navigationTitle("Unshield Tokens")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(resultMessage == nil ? "Cancel" : "Done") { dismiss() }
                        .disabled(isSubmitting)
                        .accessibilityIdentifier("shieldedTokenUnshield.close")
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            // A refusal is about the amount, recipient and fee payer it was
            // given: it must not stay beside different ones.
            .onChange(of: feePayer) { _, _ in errorMessage = nil }
            .onChange(of: amountText) { _, _ in errorMessage = nil }
            .onChange(of: recipientText) { _, _ in errorMessage = nil }
            .onChange(of: payingIdentityId) { _, _ in errorMessage = nil }
        }
    }

    private func submit() async {
        guard canSubmit, let recipient = recipientId, let amount else { return }
        let payer = feePayer
        let payingId = payingIdentity?.identityId
        isSubmitting = true
        errorMessage = nil
        defer { isSubmitting = false }
        do {
            // Per-operation spend authority: the resolver fires for this
            // spend only.
            switch payer {
            case .creditPool:
                try await walletManager.shieldedTokenUnshield(
                    walletId: walletId,
                    resolver: MnemonicResolver(),
                    account: balance.accountIndex,
                    dataContractId: balance.dataContractId,
                    tokenContractPosition: balance.tokenContractPosition,
                    recipientIdentityId: recipient,
                    amount: amount
                )
            case .identity:
                guard let payingId else { return }
                try await walletManager.shieldedTokenUnshieldFromIdentity(
                    walletId: walletId,
                    resolver: MnemonicResolver(),
                    account: balance.accountIndex,
                    identityId: payingId,
                    dataContractId: balance.dataContractId,
                    tokenContractPosition: balance.tokenContractPosition,
                    recipientIdentityId: recipient,
                    amount: amount,
                    identitySigner: KeychainSigner(
                        modelContainer: modelContext.container,
                        network: platformState.currentNetwork
                    )
                )
            }
            resultMayHaveGoneThrough = false
            resultMessage = "Submitted, pending until the next shielded sync. Do not send it again."
            onSubmitted()
        } catch let unconfirmed as PlatformWalletError
            where SendViewModel.mayHaveGoneThrough(unconfirmed) {
            // The unshield may already be on chain and Rust keeps its notes
            // reserved: report it without inviting a retry, which would sign
            // a second unshield.
            resultMayHaveGoneThrough = true
            resultMessage = "The unshield may have gone through; a shielded sync confirms it once it lands. Do not retry. (\(unconfirmed.localizedDescription))"
            onSubmitted()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Burn

/// Destroy tokens held in one account's notes in a token's shielded pool
/// (batch `TokenTransition::BurnFromPool`, SH-34) through
/// `walletManager.shieldedTokenBurnFromPoolFromIdentity`. Rust decides
/// everything, as for `ShieldedTokenSendSheet`: whether the token's burning
/// rule lets the identity burn, which notes are spent, the signing key and
/// the identity's credits for the fee. The form only reads the identity that
/// burns (one of this wallet's) and the amount, and shows Rust's answer. The
/// amount is a whole number of the token's smallest unit, passed to Rust
/// unchanged. There is no fee quote: an identity always pays, and Platform
/// meters the fee. The inputs are read-only while it proves and after the
/// result.
struct ShieldedTokenBurnSheet: View {
    let walletId: Data
    let target: ShieldedTokenSpendTarget
    /// The app's local record of the token, for its name and decimals only.
    let token: PersistentToken?
    let onSubmitted: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var platformState: AppState
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @Query private var identities: [PersistentIdentity]

    /// The identity chosen to sign the burn and pay its fee.
    @State private var burningIdentityId: Data?
    @State private var amountText = ""
    @State private var isSubmitting = false
    /// Rust accepted the burn, or it may have gone through: either way the
    /// form must not send it again.
    @State private var resultMessage: String?
    @State private var resultMayHaveGoneThrough = false
    @State private var errorMessage: String?

    init(
        walletId: Data,
        target: ShieldedTokenSpendTarget,
        token: PersistentToken?,
        onSubmitted: @escaping () -> Void
    ) {
        self.walletId = walletId
        self.target = target
        self.token = token
        self.onSubmitted = onSubmitted
        _identities = Query(
            filter: #Predicate<PersistentIdentity> { $0.wallet?.walletId == walletId }
        )
    }

    private var balance: ShieldedTokenPoolBalance { target.balance }

    private var trimmedAmountText: String {
        amountText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The amount in the token's smallest unit: the typed whole number,
    /// exactly, parsed as the Send form parses it.
    private var amount: UInt64? { ShieldedTokenSendSheet.smallestUnitAmount(trimmedAmountText) }

    /// The typed text is not a whole number of smallest units.
    private var amountRefused: Bool { !trimmedAmountText.isEmpty && amount == nil }

    /// The wallet's identity chosen to burn.
    private var burningIdentity: PersistentIdentity? {
        guard let burningIdentityId else { return nil }
        return identities.first { $0.identityId == burningIdentityId }
    }

    private var canSubmit: Bool {
        !isSubmitting && resultMessage == nil && amount != nil && burningIdentity != nil
    }

    /// A burn is in flight or was sent: the inputs are read-only.
    private var isLocked: Bool { isSubmitting || resultMessage != nil }

    var body: some View {
        NavigationStack {
            Form {
                ShieldedTokenSpendSourceSection(target: target, token: token)

                Section {
                    TextField("0", text: $amountText)
                        .keyboardType(.numberPad)
                        .font(.body.monospacedDigit())
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenBurn.amount")
                    ShieldedTokenAmountFeedback(
                        refused: amountRefused,
                        amount: amount,
                        token: token,
                        idPrefix: "shieldedTokenBurn"
                    )
                } header: {
                    Text("Amount (smallest unit)")
                } footer: {
                    Text("A whole number of the token's smallest unit, burned exactly as typed. The tokens are destroyed and the token's total supply falls by the amount. This cannot be undone.")
                        .accessibilityIdentifier("shieldedTokenBurn.warning")
                }

                Section {
                    if identities.isEmpty {
                        Text("This wallet has no identity. A burn is signed and paid for by an identity the token lets burn.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("shieldedTokenBurn.noIdentity")
                    } else {
                        Menu {
                            ForEach(identities, id: \.identityId) { identity in
                                Button(identity.displayName) {
                                    burningIdentityId = identity.identityId
                                }
                            }
                        } label: {
                            Label(
                                burningIdentity?.displayName ?? "Choose an identity",
                                systemImage: "person.crop.circle"
                            )
                        }
                        .disabled(isLocked)
                        .accessibilityIdentifier("shieldedTokenBurn.identityPicker")
                    }
                } header: {
                    Text("Burning Identity")
                } footer: {
                    Text("The identity signs the burn and pays its fee in credits. It has to be one the token's burning rule lets burn by itself; the burn is refused before proving otherwise, or when the identity is short of credits. This burn is not listed in Shielded Activity.")
                        .accessibilityIdentifier("shieldedTokenBurn.identityNote")
                }

                Section {
                    Button(role: .destructive) {
                        Task { await submit() }
                    } label: {
                        HStack {
                            Text(isSubmitting ? "Proving and broadcasting…" : "Burn")
                            if isSubmitting {
                                Spacer()
                                ProgressView()
                            }
                        }
                    }
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("shieldedTokenBurn.submit")
                }

                if let resultMessage {
                    Section {
                        Text(resultMessage)
                            .font(.callout)
                            .foregroundColor(resultMayHaveGoneThrough ? .orange : .green)
                            .accessibilityIdentifier("shieldedTokenBurn.result")
                    }
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("shieldedTokenBurn.error")
                    }
                }
            }
            .accessibilityIdentifier("shieldedTokenBurn.form")
            .navigationTitle("Burn Tokens")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(resultMessage == nil ? "Cancel" : "Done") { dismiss() }
                        .disabled(isSubmitting)
                        .accessibilityIdentifier("shieldedTokenBurn.close")
                }
            }
            .interactiveDismissDisabled(isSubmitting)
            .onAppear {
                // The only identity of the wallet needs no choosing.
                if burningIdentityId == nil, identities.count == 1 {
                    burningIdentityId = identities.first?.identityId
                }
            }
            // A refusal is about the amount and the identity it was given:
            // it must not stay beside different ones.
            .onChange(of: amountText) { _, _ in errorMessage = nil }
            .onChange(of: burningIdentityId) { _, _ in errorMessage = nil }
        }
    }

    private func submit() async {
        guard canSubmit, let amount, let identityId = burningIdentity?.identityId else { return }
        isSubmitting = true
        errorMessage = nil
        defer { isSubmitting = false }
        do {
            // Per-operation spend authority: the resolver fires for this
            // burn only.
            try await walletManager.shieldedTokenBurnFromPoolFromIdentity(
                walletId: walletId,
                resolver: MnemonicResolver(),
                account: balance.accountIndex,
                identityId: identityId,
                dataContractId: balance.dataContractId,
                tokenContractPosition: balance.tokenContractPosition,
                amount: amount,
                identitySigner: KeychainSigner(
                    modelContainer: modelContext.container,
                    network: platformState.currentNetwork
                )
            )
            resultMayHaveGoneThrough = false
            resultMessage = "Submitted, pending until the next shielded sync. Do not send it again."
            onSubmitted()
        } catch let unconfirmed as PlatformWalletError
            where SendViewModel.mayHaveGoneThrough(unconfirmed) {
            // The burn may already be on chain and Rust keeps its notes
            // reserved: report it without inviting a retry, which would sign
            // a second burn.
            resultMayHaveGoneThrough = true
            resultMessage = "The burn may have gone through; a shielded sync confirms it once it lands. Do not retry. (\(unconfirmed.localizedDescription))"
            onSubmitted()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Watch

/// Pick one of the app's known tokens on the current network and ask Rust to
/// watch its shielded pool. Rust checks that the token has one (a verified
/// read of its configuration) and refuses it otherwise; the sheet shows
/// Rust's reason.
struct ShieldedTokenPoolWatchSheet: View {
    let walletId: Data
    /// The rows Rust already lists for the wallet, to mark their tokens in
    /// the list (display only: watching again changes nothing).
    let watched: [ShieldedTokenPoolBalance]
    let onWatched: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var platformState: AppState
    @Environment(\.dismiss) private var dismiss
    @Query(sort: \PersistentToken.name) private var tokens: [PersistentToken]

    /// The token being watched, keyed by its local id.
    @State private var watching: Data?
    @State private var watchError: String?

    /// The app's tokens whose contract is on the current network.
    private var networkTokens: [PersistentToken] {
        let networkRaw = platformState.currentNetwork.rawValue
        return tokens.filter { $0.dataContract?.networkRaw == networkRaw }
    }

    var body: some View {
        NavigationStack {
            List {
                if let watchError {
                    Section {
                        Text(watchError)
                            .font(.caption)
                            .foregroundColor(.red)
                            .accessibilityIdentifier("shieldedTokens.watchSheet.error")
                    }
                }
                if networkTokens.isEmpty {
                    ContentUnavailableView(
                        "No Known Tokens",
                        systemImage: "circle.hexagongrid",
                        description: Text("Load a data contract that defines tokens to pick one here.")
                    )
                    .accessibilityIdentifier("shieldedTokens.watchSheet.empty")
                }
                Section {
                    ForEach(networkTokens, id: \.id) { token in
                        tokenRow(token)
                    }
                } footer: {
                    if !networkTokens.isEmpty {
                        Text("Only a token whose configuration has a shielded pool can be watched.")
                    }
                }
            }
            .accessibilityIdentifier("shieldedTokens.watchSheet")
            .navigationTitle("Watch a Token Pool")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                        .accessibilityIdentifier("shieldedTokens.watchSheet.close")
                }
            }
        }
    }

    @ViewBuilder
    private func tokenRow(_ token: PersistentToken) -> some View {
        let isWatched = isListed(token)
        Button {
            Task { await watch(token) }
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(token.displayName)
                    Text("\(token.contractIdBase58) #\(token.position)")
                        .font(.caption2.monospaced())
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer()
                if watching == token.id {
                    ProgressView()
                } else if isWatched {
                    Text("Watching")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
        }
        .disabled(watching != nil)
        .accessibilityIdentifier(
            "shieldedTokens.watchSheet.token.\(token.contractIdBase58).\(token.position)"
        )
    }

    /// Whether Rust already lists this token for the wallet, matched by the
    /// rows' contract id and position (the local token has no token id).
    private func isListed(_ token: PersistentToken) -> Bool {
        watched.contains {
            $0.dataContractId == token.contractId
                && Int($0.tokenContractPosition) == token.position
        }
    }

    private func watch(_ token: PersistentToken) async {
        guard let position = UInt16(exactly: token.position) else {
            watchError = "Token position \(token.position) is out of range."
            return
        }
        watching = token.id
        watchError = nil
        defer { watching = nil }
        do {
            _ = try await walletManager.shieldedTokenPoolWatch(
                walletId: walletId,
                dataContractId: token.contractId,
                tokenContractPosition: position
            )
            onWatched()
            dismiss()
        } catch {
            watchError = error.localizedDescription
        }
    }
}
