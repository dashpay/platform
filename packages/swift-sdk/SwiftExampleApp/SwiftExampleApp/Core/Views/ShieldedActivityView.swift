import Combine
import SwiftUI
import SwiftData
import SwiftDashSDK

/// Value-based navigation route to the shielded activity list, mirroring
/// `TransactionsRoute`. Pushed via `NavigationLink(value:)` and resolved
/// by a `.navigationDestination(for:)` in `WalletsContentView`.
struct ShieldedActivityRoute: Hashable {
    let walletId: Data
}

// MARK: - Presentation model

/// Display metadata for a `PersistentShieldedActivity.kindTag`. Kept in
/// one place so the list row, the detail sheet, and the section grouping
/// stay consistent.
enum ShieldedActivityKindDisplay {
    static func label(_ tag: Int) -> String {
        switch tag {
        case 0: return "Shielded"
        case 1: return "Shielded from Asset Lock"
        case 2: return "Received"
        case 3: return "Sent"
        case 4: return "Unshielded"
        case 5: return "Withdrawn"
        case 6: return "Identity Created"
        case 8: return "Shielded from Identity"
        case 9: return "Identity Top-Up from Pool"
        case 10: return "Token Purchase"
        case 11: return "Token Transfer"
        case 12: return "Token Unshield"
        case 13: return "Private Document Entry"
        case 14: return "Private Contact Request"
        // 7 (ShieldedSpend) and any tag this build doesn't know yet.
        default: return "Shielded Spend"
        }
    }

    /// SF Symbol per kind.
    static func icon(_ tag: Int) -> String {
        switch tag {
        // Shield / ShieldFromAssetLock / ShieldFromIdentity: all three
        // are value entering the pool.
        case 0, 1, 8: return "lock.fill"
        case 2: return "arrow.down.circle.fill"       // Received
        case 3: return "arrow.up.circle.fill"         // Sent
        case 4: return "lock.open.fill"               // Unshield
        case 5: return "arrow.up.right.circle.fill"   // Withdrawal
        // IdentityCreate / IdentityTopUp: both send pool value out to a
        // Platform identity's balance.
        case 6, 9: return "person.crop.circle.badge.plus"
        case 10: return "cart.fill"                   // TokenPurchase
        case 11: return "paperplane.fill"             // TokenShieldedTransfer
        case 12: return "lock.open.rotation"          // TokenUnshield
        case 13: return "doc.badge.plus"              // PrivateDocumentCreate
        case 14: return "person.badge.plus"           // PrivateContactRequest
        default: return "questionmark.circle.fill"     // ShieldedSpend
        }
    }

    /// `true` for the kinds where only the fee left the shielded pool and
    /// Rust records `amount` equal to `fee`: 13 (PrivateDocumentCreate,
    /// `counterparty` the data contract id) and 14 (PrivateContactRequest,
    /// `counterparty` the recipient identity id).
    static func isFeeOnlySpend(_ tag: Int) -> Bool { tag == 13 || tag == 14 }

    /// What a fee-only spend row (`isFeeOnlySpend`) says about its amount,
    /// by its stored status. Mirrors KotlinExampleApp's `feeOnlySpendNote`.
    static func feeOnlySpendNote(status: Int) -> String {
        switch status {
        case 1:
            return "The amount is the fee, which is all that left the shielded pool."
        case 2:
            return "It did not go through; the fee shown was not charged."
        default:
            return "Not confirmed yet: a shielded sync confirms it once it lands. The amount is the fee, which is all that leaves the shielded pool."
        }
    }

    /// `true` for the residual `ShieldedSpend` kind, which a restored
    /// wallet couldn't fully classify — the detail sheet shows a footnote.
    /// Not the fee-only spends (13, 14): Rust classifies those.
    static func isUnclassifiedResidual(_ tag: Int) -> Bool { tag == 7 }

    /// Whether a row's amount is unknown rather than 0: a residual spend a
    /// restored wallet rebuilt from chain data, whose amount Rust leaves at 0
    /// when the notes do not tell it. Such a row has no fee; one that has was
    /// recorded by the device that paid, and moved no value.
    static func amountIsUnknown(tag: Int, amount: UInt64, hasFee: Bool) -> Bool {
        isUnclassifiedResidual(tag) && amount == 0 && !hasFee
    }

    /// When Rust recorded the row, `nil` when it does not know (0): a restored
    /// wallet has no time for what its first scan found.
    static func recordedDate(createdAtMs: UInt64) -> Date? {
        createdAtMs == 0 ? nil : Date(timeIntervalSince1970: Double(createdAtMs) / 1000)
    }

    /// `true` for the kinds whose `amount` is a token count in the token's
    /// smallest unit rather than credits: 11 (TokenShieldedTransfer, the
    /// tokens sent) and 12 (TokenUnshield, the tokens moved to the
    /// identity). Their fee is still credits.
    static func amountIsTokens(_ tag: Int) -> Bool { tag == 11 || tag == 12 }

    /// The raw stored `amount` with its unit for `tag`: token units for the
    /// kinds `amountIsTokens` names, credits otherwise. For diagnostic views
    /// that show the stored number as is.
    static func rawAmountText(_ amount: UInt64, tag: Int) -> String {
        amountIsTokens(tag) ? "\(amount) token units" : "\(amount) credits"
    }
}

extension PersistentShieldedActivity {
    /// Exact signed amount, e.g. `-0.5 DASH` for an out and `+1 DASH` for
    /// an in, down to one credit. `direction`: 0 In, 1 Out, 2 Self.
    /// A token transfer (kind 11) shows its token count in the token's
    /// smallest unit instead, as Rust records it. "Unknown" when the amount is
    /// (`ShieldedActivityKindDisplay.amountIsUnknown`).
    var signedAmountText: String {
        if hasUnknownAmount { return "Unknown" }
        if ShieldedActivityKindDisplay.amountIsTokens(kindTag) {
            return Self.sign(direction) + "\(amount) token units"
        }
        return Self.signedAmountText(amount: amount, direction: direction)
    }

    static func signedAmountText(amount: UInt64, direction: Int) -> String {
        sign(direction) + formatCreditsAsDash(amount)
    }

    private var hasUnknownAmount: Bool {
        ShieldedActivityKindDisplay.amountIsUnknown(tag: kindTag, amount: amount, hasFee: hasFee)
    }

    private static func sign(_ direction: Int) -> String {
        switch direction {
        case 0: return "+"
        case 1: return "-"
        default: return ""
        }
    }

    /// Tint for the amount label by direction.
    var amountColor: Color {
        if hasUnknownAmount { return .secondary }
        switch direction {
        case 0: return .green
        case 1: return .primary
        default: return .secondary
        }
    }

    /// The memo's text, as the wallet reads it
    /// (`PlatformWalletManager.shieldedMemoText`): a text memo's text, or a
    /// payment reference that is text. `nil` when the memo carries no text
    /// to show.
    var memoText: String? {
        PlatformWalletManager.shieldedMemoText(memo)
    }

    /// Short hex preview of `entryId` for diagnostics.
    var entryIdHexShort: String {
        let hex = entryId.map { String(format: "%02x", $0) }.joined()
        return hex.count > 12 ? String(hex.prefix(12)) + "…" : hex
    }
}

// MARK: - List

/// Per-wallet shielded activity list, grouped by status (Pending on top)
/// then ordered by block height descending. Reads `PersistentShielded
/// Activity` directly from SwiftData (the Rust persister writes the rows;
/// there is no read-side FFI — same pattern as the shielded notes /
/// outgoing-notes UI).
struct ShieldedActivityListView: View {
    let walletId: Data
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var shieldedService: ShieldedService
    @Query private var entries: [PersistentShieldedActivity]
    @Query private var identities: [PersistentIdentity]
    @State private var selected: PersistentShieldedActivity?
    @StateObject private var recovery = ShieldedIdentityDebitRecoveryModel()
    @StateObject private var contactMeta = DashPayContactMetaStore()
    /// Whose address each received private payment was paid to. The rows do not
    /// hold it: the wallet tells it from the contact requests it knows now.
    @State private var origins: [Data: PrivatePaymentOrigin] = [:]
    @State private var originReads = 0
    @ObservedObject private var requestReads = ContactRequestReads.shared
    @State private var checkStatus: ShieldedCheckNowStatus = .idle

    init(walletId: Data) {
        self.walletId = walletId
        let descriptor = FetchDescriptor<PersistentShieldedActivity>(
            predicate: #Predicate { $0.walletId == walletId },
            sortBy: [
                // Confirmed/failed by height desc; pendings (hasBlockHeight
                // == false, blockHeight 0) and the createdAtMs tiebreak are
                // re-ordered in `sorted` below so pendings float to the top.
                SortDescriptor(\PersistentShieldedActivity.blockHeight, order: .reverse),
                SortDescriptor(\PersistentShieldedActivity.createdAtMs, order: .reverse),
            ]
        )
        _entries = Query(descriptor)
    }

    /// Pending rows first (most recent record time first), then confirmed
    /// / failed by block height descending — mirrors the Rust
    /// `sort_activity_for_display` contract.
    ///
    /// Partition by STATUS, not by `hasBlockHeight`: the live recorders
    /// mark a successful broadcast `Confirmed` with `block_height: None`
    /// (the scan backfills the height later), so a height-less row is
    /// the COMMON success shape — only `status == 0` is actually
    /// pending. Height-less confirmed rows sort by record time among
    /// the settled (they're the newest).
    private var pending: [PersistentShieldedActivity] {
        entries
            .filter { $0.status == 0 }
            .sorted { $0.createdAtMs > $1.createdAtMs }
    }

    private var settled: [PersistentShieldedActivity] {
        entries
            .filter { $0.status != 0 }
            .sorted {
                // Height-less (just-confirmed) rows float above
                // height-bearing ones, then height desc, then recency.
                let lh = $0.hasBlockHeight ? $0.blockHeight : UInt64.max
                let rh = $1.hasBlockHeight ? $1.blockHeight : UInt64.max
                if lh != rh { return lh > rh }
                return $0.createdAtMs > $1.createdAtMs
            }
    }

    /// This wallet's identities, for labelling identity shield records.
    private var walletIdentities: [PersistentIdentity] {
        identities.filter { $0.wallet?.walletId == walletId }
    }

    var body: some View {
        List {
            if entries.isEmpty && recovery.state.isKnownEmpty {
                ContentUnavailableView(
                    "No Shielded Activity",
                    systemImage: "lock.rectangle.stack",
                    description: Text("Shielded sends, receives, and other private operations appear here.")
                )
            }
            ShieldedIdentityDebitRecoverySection(
                model: recovery,
                identities: walletIdentities,
                isChecking: shieldedService.isSyncing,
                canCheck: shieldedService.canResume,
                checkStatus: checkStatus,
                onCheckNow: { Task { await checkNow() } },
                onStopRetrying: { record in
                    Task {
                        // Every open list for this wallet, this one included,
                        // re-reads once from the published change.
                        await recovery.stopRetryingAndPublish(
                            accountIndex: record.accountIndex,
                            activityId: record.activityId,
                            walletManager: walletManager,
                            walletId: walletId,
                            publish: shieldedService.noteRecoveryRecordsChanged
                        )
                    }
                }
            )
            // Key rows by MODEL identity, not `entryId`: the table is
            // uniqued on (walletId, accountIndex, entryId), so one
            // wallet-level list can legitimately hold the same entryId
            // twice — e.g. an intra-wallet transfer writes a Sent row on
            // the sending account and a Received row on the receiving
            // account for the same visible outputs.
            if !pending.isEmpty {
                Section("Pending") {
                    ForEach(pending, id: \.persistentModelID) { row($0) }
                }
            }
            if !settled.isEmpty {
                Section("History") {
                    ForEach(settled, id: \.persistentModelID) { row($0) }
                }
            }
        }
        .navigationTitle("Shielded Activity")
        .navigationBarTitleDisplayMode(.inline)
        .sheet(item: $selected) { ShieldedActivityDetailView(entry: $0, originText: originText(of: $0)) }
        .task(id: OriginInputs(
            isBound: walletManager.isShieldedBound(walletId: walletId), names: walletIdentities.map(\.displayName),
            rows: entries.count, reads: originReads,
            requests: walletIdentities.map { requestReads.state(of: $0.persistentModelID) })
        ) {
            await loadOrigins()
        }
        // Keyed by manager and wallet: a replaced manager resets the list.
        .task(id: RecoveryReadScope(manager: ObjectIdentifier(walletManager), walletId: walletId)) {
            await loadRecoveryRecords()
        }
        .refreshable { await loadRecoveryRecords() }
        // A finished sync pass is what resends and resolves the records.
        // The completion event is used rather than `isSyncing`, which a fast
        // pass can toggle between two observations.
        .onReceive(walletManager.$lastShieldedSyncEvent.dropFirst()) { event in
            if ShieldedSyncEventScope.covers(event, walletId: walletId) {
                originReads += 1
                Task { await loadRecoveryRecords() }
            }
        }
        // Stop Retrying (in any window) or an identity shield from Send
        // changes a wallet's records; the model re-reads on the change.
        .onAppear { recovery.observeRecoveryChanges(from: shieldedService) }
        .alert(
            "Could not stop retrying",
            isPresented: Binding(
                get: { recovery.actionError != nil },
                set: { if !$0 { recovery.actionError = nil } }
            )
        ) {
            Button("OK") { recovery.actionError = nil }
        } message: {
            Text(recovery.actionError ?? "")
        }
    }

    private func loadRecoveryRecords() async {
        await recovery.load(walletManager: walletManager, walletId: walletId)
    }

    private struct OriginInputs: Equatable {
        /// Before the wallet is bound there is nothing to read yet.
        let isBound: Bool
        let names: [String]
        let rows: Int
        let reads: Int
        /// The contact requests tell whose address a payment was paid to.
        let requests: [ContactRequestReads.State]
    }

    /// Reads the origins, and again after a pause while the wallet is busy.
    ///
    /// The wallet says which identities it has and what their contacts are called, and
    /// no stored row of a contact: a wallet belongs to one network, and the app keeps
    /// one row for an identity, which the wallets of two networks can both write.
    private func loadOrigins() async {
        let (manager, walletId) = (walletManager, walletId)
        guard manager.isShieldedBound(walletId: walletId), let wallet = manager.wallet(for: walletId),
              let held = try? wallet.inMemoryIdentityIds()
        else {
            origins = [:]
            return
        }
        let rows = walletIdentities
        let names = Dictionary(uniqueKeysWithValues: Set(held).map { identityId in
            (identityId, rows.first { $0.identityId == identityId }?.displayName ?? shortIdentityId(identityId))
        })
        while !Task.isCancelled {
            if let read = try? await privatePaymentOrigins(of: names, read: {
                try await manager.receivedShieldedPayments(walletId: walletId, identityId: $0)
            }, contactName: { contactName($1, of: $0, by: wallet) }) {
                if !Task.isCancelled { origins = read }
                return
            }
            try? await Task.sleep(for: ShieldedTipBalanceState.busyRetryDelay)
        }
    }

    /// Whose address the payment of `entry` was paid to, nil for any other row.
    private func originText(of entry: PersistentShieldedActivity) -> String? {
        origins.origin(kindTag: entry.kindTag, noteCmxs: entry.noteCmxs)?.text
    }

    private func contactName(_ contactId: Data, of identityId: Data, by wallet: ManagedPlatformWallet) -> String {
        let contact = try? wallet.managedIdentity(identityId: identityId).getEstablishedContact(contactId: contactId)
        // The names kept on this device are by network, which this wallet's row has
        let network = walletIdentities.first { $0.identityId == identityId }?.wallet?.network
        return dashPayKnownContactName(
            alias: (try? contact?.getAlias()) ?? nil,
            profileDisplayName: dashPayCachedProfile(
                wallet: wallet, ownerIdentityId: identityId, contactId: contactId)?.displayName,
            dpnsLabel: network.flatMap {
                contactMeta.dpnsHint(network: $0, owner: identityId, contact: contactId)
            }) ?? shortIdentityId(contactId)
    }

    /// The app's existing manual shielded sync; it syncs every bound wallet.
    private func checkNow() async {
        checkStatus = .checking
        let outcome = await shieldedService.manualSync()
        checkStatus = .after(outcome)
        // The records stay listed whatever the outcome.
        await loadRecoveryRecords()
    }

    @ViewBuilder
    private func row(_ entry: PersistentShieldedActivity) -> some View {
        Button {
            selected = entry
        } label: {
            HStack(spacing: 12) {
                Image(systemName: ShieldedActivityKindDisplay.icon(entry.kindTag))
                    .font(.title3)
                    .foregroundColor(.accentColor)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(ShieldedActivityKindDisplay.label(entry.kindTag))
                        .font(.subheadline.weight(.medium))
                    if let origin = originText(of: entry) {
                        Text(origin)
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("shieldedActivity.origin")
                    }
                    if let memo = entry.memoText {
                        Text(memo)
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .lineLimit(1)
                    } else if let height = entry.hasBlockHeight ? entry.blockHeight : nil {
                        Text("Block \(height)")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                }
                Spacer()
                VStack(alignment: .trailing, spacing: 2) {
                    Text(entry.signedAmountText)
                        .font(.subheadline.weight(.semibold))
                        .foregroundColor(entry.amountColor)
                    // Badge by STATUS — a Confirmed row without a height
                    // (live success awaiting the scan's height backfill)
                    // must not read as Pending.
                    if entry.status == 0 {
                        Text("Pending")
                            .font(.caption2)
                            .foregroundColor(.orange)
                    } else if entry.status == 3 {
                        Text("Unknown")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    } else if entry.status == 2 {
                        Text("Failed")
                            .font(.caption2)
                            .foregroundColor(.red)
                    }
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("shieldedActivity.row")
    }
}

// MARK: - Detail

/// Full detail sheet for one activity entry. Shows every field; for
/// `IdentityCreate` the identity id is copyable, the fee-only spends (13,
/// 14) say their amount is the fee, and `ShieldedSpend` (restore-path
/// residual) carries a clarifying footnote.
struct ShieldedActivityDetailView: View {
    let entry: PersistentShieldedActivity
    /// Whose address a received private payment was paid to (`PrivatePaymentOrigin`).
    var originText: String?
    @Environment(\.dismiss) private var dismiss

    private var statusText: String {
        switch entry.status {
        case 0: return "Pending"
        case 1: return "Confirmed"
        case 2: return "Failed"
        default: return "Unknown"
        }
    }

    /// What a token purchase row says about its tokens, by its stored
    /// status: minted only once Confirmed.
    private var tokenPurchaseNote: String {
        switch entry.status {
        case 1:
            return "The tokens were minted to this wallet's shielded token pool. Wallet > Shielded Tokens shows them after a shielded sync."
        case 2:
            return "The purchase did not go through; no tokens were minted."
        default:
            return "Not confirmed yet: a shielded sync confirms the purchase once it lands. Wallet > Shielded Tokens shows the bought tokens after that sync."
        }
    }

    /// What a token transfer row says about its tokens, by its stored
    /// status: delivered only once Confirmed.
    private var tokenTransferNote: String {
        switch entry.status {
        case 1:
            return "The tokens were sent to the recipient in the token's shielded pool, and any change came back to this wallet."
        case 2:
            return "The transfer did not go through; no tokens left this wallet."
        default:
            return "Not confirmed yet: a shielded sync confirms the transfer once it lands. Until then Wallet > Shielded Tokens shows the notes it spends as pending."
        }
    }

    /// What a token unshield row says about its tokens, by its stored
    /// status: credited only once Confirmed.
    private var tokenUnshieldNote: String {
        switch entry.status {
        case 1:
            return "The tokens were added to the identity's token balance, and any change came back to this wallet's shielded token pool."
        case 2:
            return "The unshield did not go through; no tokens left this wallet."
        default:
            return "Not confirmed yet: a shielded sync confirms the unshield once it lands. Until then Wallet > Shielded Tokens shows the notes it spends as pending."
        }
    }

    /// Section for a fee-only spend (kinds 13 and 14): the data contract id
    /// (13) or the recipient identity id (14) when the row carries a 32-byte
    /// counterparty, then the note on what the amount is. Without an id the
    /// note still shows, in its own section. Extracted from `body` to keep
    /// its `if / else if` chain within the type-check budget.
    @ViewBuilder
    private var feeOnlySpendSection: some View {
        let note = ShieldedActivityKindDisplay.feeOnlySpendNote(status: entry.status)
        if entry.counterparty.count == 32 {
            let title = entry.kindTag == 13 ? "Data Contract" : "Recipient Identity"
            Section(title) {
                let idHex = entry.counterparty.map { String(format: "%02x", $0) }.joined()
                Text(idHex)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                Text(note)
                    .font(.footnote)
                    .foregroundColor(.secondary)
            }
        } else {
            Section {
                Text(note)
                    .font(.footnote)
                    .foregroundColor(.secondary)
            }
        }
    }

    private var directionText: String {
        switch entry.direction {
        case 0: return "In"
        case 1: return "Out"
        default: return "Self"
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent("Type", value: ShieldedActivityKindDisplay.label(entry.kindTag))
                    LabeledContent("Amount", value: entry.signedAmountText)
                    if entry.hasFee {
                        LabeledContent("Fee", value: formatCreditsAsDash(entry.fee))
                    }
                    LabeledContent("Status", value: statusText)
                    LabeledContent("Direction", value: directionText)
                    if entry.hasBlockHeight {
                        LabeledContent("Block Height", value: "\(entry.blockHeight)")
                    }
                }

                if let originText {
                    Section("Paid to") {
                        Text(originText)
                        Text("Whoever knows this address can pay it, so this does not prove who paid. The payment "
                            + "arrived in the private balance of the identity, not in the wallet's shielded balance.")
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                    .accessibilityIdentifier("shieldedActivity.detail.origin")
                }

                if let memo = entry.memoText {
                    Section("Memo") {
                        Text(memo).textSelection(.enabled)
                    }
                }

                // Every identity-bearing kind carries `identityId`: 6 is the
                // identity that was created, 8 the identity that was debited,
                // 9 the identity the pool topped up, 12 the identity whose
                // token balance an unshield credited.
                if [6, 8, 9, 12].contains(entry.kindTag),
                   entry.identityId.count == 32 {
                    // An expression, not a `switch` statement: a bare
                    // statement here would be parsed as a view-producing
                    // branch by the enclosing ViewBuilder.
                    let identitySectionTitle = entry.kindTag == 6
                        ? "Created Identity"
                        : (entry.kindTag == 9
                            ? "Topped-Up Identity"
                            : (entry.kindTag == 12 ? "Credited Identity" : "Source Identity"))
                    Section(identitySectionTitle) {
                        let idHex = entry.identityId.map { String(format: "%02x", $0) }.joined()
                        Text(idHex)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        Button {
                            UIPasteboard.general.string = idHex
                        } label: {
                            Label("Copy Identity ID", systemImage: "doc.on.doc")
                        }
                    }
                } else if entry.kindTag == 10, entry.counterparty.count == 32 {
                    // TokenPurchase: the counterparty is the token's id, and
                    // the tokens are destined for the wallet's shielded token
                    // pool, which Wallet > Shielded Tokens shows. The mint is
                    // stated as done only once the row is Confirmed.
                    Section("Token") {
                        let tokenIdHex = entry.counterparty.map { String(format: "%02x", $0) }.joined()
                        Text(tokenIdHex)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        LabeledContent("Tokens to", value: "This wallet's shielded token pool")
                        Text(tokenPurchaseNote)
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                } else if entry.kindTag == 11, entry.counterparty.count == 32 {
                    // TokenShieldedTransfer: the counterparty is the token's
                    // id and the amount is the tokens sent, in the token's
                    // smallest unit; the fee came from the credit pool.
                    Section("Token") {
                        let tokenIdHex = entry.counterparty.map { String(format: "%02x", $0) }.joined()
                        Text(tokenIdHex)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        LabeledContent("Transfer amount", value: "\(entry.amount) (smallest units)")
                        Text(tokenTransferNote)
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                } else if ShieldedActivityKindDisplay.isFeeOnlySpend(entry.kindTag) {
                    // PrivateDocumentCreate / PrivateContactRequest: never the
                    // generic Counterparty section, with or without an id.
                    feeOnlySpendSection
                } else if !entry.counterparty.isEmpty, entry.kindTag != 12 {
                    // TokenUnshield (12) shows its token id in its own Token
                    // section below, with or without a credited identity.
                    Section("Counterparty") {
                        let cpHex = entry.counterparty.map { String(format: "%02x", $0) }.joined()
                        Text(cpHex)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                    }
                }

                // TokenUnshield: the identity section above shows the
                // credited identity when the row has one (a restored row may
                // not: then the recipient is shown as unknown); the
                // counterparty is the token's id and the amount is the tokens
                // moved, in the token's smallest unit; the fee came from the
                // credit pool.
                if entry.kindTag == 12, entry.counterparty.count == 32 {
                    Section("Token") {
                        let tokenIdHex = entry.counterparty.map { String(format: "%02x", $0) }.joined()
                        Text(tokenIdHex)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        LabeledContent("Tokens unshielded", value: "\(entry.amount) (smallest units)")
                        if entry.identityId.count != 32 {
                            LabeledContent("Recipient", value: "Unknown")
                        }
                        Text(tokenUnshieldNote)
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                }

                Section("Details") {
                    LabeledContent("Entry ID", value: entry.entryIdHexShort)
                    if let when = ShieldedActivityKindDisplay.recordedDate(createdAtMs: entry.createdAtMs) {
                        LabeledContent("Recorded", value: when.formatted(date: .abbreviated, time: .shortened))
                    }
                    if entry.noteCmxs.count >= 32 {
                        LabeledContent("Visible Outputs", value: "\(entry.noteCmxs.count / 32)")
                    }
                    if entry.spentNullifiers.count >= 32 {
                        LabeledContent("Spent Notes", value: "\(entry.spentNullifiers.count / 32)")
                    }
                }

                if ShieldedActivityKindDisplay.isUnclassifiedResidual(entry.kindTag) {
                    Section {
                        Text("Restored wallets can't always recover the operation type. This entry was reconstructed from on-chain note data.")
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                }
            }
            .navigationTitle("Activity Detail")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}
