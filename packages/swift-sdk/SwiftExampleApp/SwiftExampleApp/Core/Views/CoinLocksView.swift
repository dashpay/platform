import SwiftData
import SwiftDashSDK
import SwiftUI

/// Value-based navigation route to a wallet's coin locks.
struct CoinLocksRoute: Hashable {
    let walletId: Data
}

/// One line of the screen: a coin of the wallet, or an output that is locked
/// and that the wallet does not hold.
struct CoinLockRow: Identifiable, Equatable {
    let outpoint: ManagedPlatformWallet.Outpoint
    /// Duffs; `nil` for an output the wallet does not hold.
    let amount: UInt64?
    let address: String?
    let isLocked: Bool
    /// "Evonode 2" when the output is that masternode's collateral.
    let collateralOf: String?

    var id: ManagedPlatformWallet.Outpoint { outpoint }

    /// `<txid as explorers print it>:<index>`.
    var title: String { "\(MasternodeDisplay.proTxHashHex(outpoint.txid)):\(outpoint.vout)" }

    struct Coin {
        let outpoint: ManagedPlatformWallet.Outpoint
        let amount: UInt64
        let address: String
    }

    /// The locked outputs first, then the other coins, the largest first.
    static func rows(
        coins: [Coin],
        locked: [ManagedPlatformWallet.Outpoint],
        collaterals: [ManagedPlatformWallet.Outpoint: String]
    ) -> [CoinLockRow] {
        let lockedSet = Set(locked)
        let held = Set(coins.map(\.outpoint))
        let own = coins
            .map {
                CoinLockRow(
                    outpoint: $0.outpoint, amount: $0.amount, address: $0.address,
                    isLocked: lockedSet.contains($0.outpoint), collateralOf: collaterals[$0.outpoint])
            }
            .sorted { ($0.amount ?? 0, $0.title) > ($1.amount ?? 0, $1.title) }
        let notHeld = locked.filter { !held.contains($0) }.map {
            CoinLockRow(
                outpoint: $0, amount: nil, address: nil, isLocked: true, collateralOf: collaterals[$0])
        }
        return own.filter(\.isLocked) + notHeld + own.filter { !$0.isLocked }
    }
}

/// The coins of a wallet and which of them no send may spend (CORE-41).
///
/// Which outputs are locked is read from Rust (`lockedOutpoints`), again after
/// every change. The coins come from SwiftData.
struct CoinLocksView: View {
    let walletId: Data

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Query private var coins: [PersistentTxo]
    @Query private var masternodes: [PersistentMasternode]

    /// `nil` until the first read succeeded.
    @State private var locked: [ManagedPlatformWallet.Outpoint]?
    @State private var errorText: String?
    /// The output a lock or unlock is running for.
    @State private var changing: ManagedPlatformWallet.Outpoint?
    @State private var unlockTarget: CoinLockRow?

    init(walletId: Data) {
        self.walletId = walletId
        _coins = Query(filter: #Predicate<PersistentTxo> { $0.walletId == walletId && !$0.isSpent })
        _masternodes = Query(filter: #Predicate<PersistentMasternode> { $0.walletId == walletId })
    }

    var body: some View {
        List {
            Section {
                Text("A locked coin stays out of every send. The wallet locks the collateral of its masternodes by itself.")
                    .font(.footnote)
                    .foregroundColor(.secondary)
                if let errorText {
                    Text(errorText)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("coinLocks.error")
                }
            }
            if locked != nil {
                section("Locked", rows: rows.filter(\.isLocked), empty: "No locked coins", id: "coinLocks.noLocked")
                section("Not Locked", rows: rows.filter { !$0.isLocked }, empty: "No other coins", id: "coinLocks.noUnlocked")
            }
        }
        .navigationTitle("Coin Locks")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { reload() }
        .onAppear { reload() }
        .onChange(of: coins.map(\.outpoint)) { _, _ in reload() }
        .confirmationDialog(
            "Unlock this coin?",
            isPresented: Binding(get: { unlockTarget != nil }, set: { if !$0 { unlockTarget = nil } }),
            titleVisibility: .visible,
            presenting: unlockTarget
        ) { row in
            Button("Unlock", role: .destructive) { change(row, lock: false) }
                .accessibilityIdentifier("coinLocks.unlock.confirm")
            Button("Keep Locked", role: .cancel) {}
        } message: { row in
            Text(Self.unlockWarning(row))
        }
    }

    static func unlockWarning(_ row: CoinLockRow) -> String {
        if let masternode = row.collateralOf {
            return "This coin is the collateral of \(masternode). Once unlocked, any send may spend it, and spending it ends the masternode's registration."
        }
        return "Once unlocked, any send may spend it. If it is the collateral of a masternode, spending it ends that masternode's registration."
    }

    private var rows: [CoinLockRow] {
        CoinLockRow.rows(
            coins: coins.map {
                .init(
                    outpoint: .init(txid: Data($0.outpoint.prefix(32)), vout: $0.vout),
                    amount: $0.amount, address: $0.address)
            },
            locked: locked ?? [],
            collaterals: Dictionary(
                masternodes.compactMap { node in
                    node.collateralTxid.map { (.init(txid: $0, vout: node.collateralVout), node.displayTitle) }
                },
                uniquingKeysWith: { first, _ in first }))
    }

    private func section(_ title: String, rows: [CoinLockRow], empty: String, id: String) -> some View {
        Section(title) {
            if rows.isEmpty {
                Text(empty)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier(id)
            }
            ForEach(rows) { rowView($0) }
        }
    }

    private func rowView(_ row: CoinLockRow) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(row.amount.map { "\(formatTokenAmount($0, decimals: 8)) DASH" } ?? "Not one of this wallet's coins")
                    .font(.headline)
                Spacer()
                if changing == row.outpoint {
                    ProgressView()
                } else {
                    Button(row.isLocked ? "Unlock" : "Lock") {
                        if row.isLocked { unlockTarget = row } else { change(row, lock: true) }
                    }
                    .buttonStyle(.borderless)
                    .disabled(changing != nil)
                    .accessibilityIdentifier("coinLocks.\(row.isLocked ? "unlock" : "lock").\(row.title)")
                }
            }
            if let masternode = row.collateralOf {
                Label("Collateral of \(masternode)", systemImage: "server.rack")
                    .font(.caption)
                    .foregroundColor(.orange)
            }
            if let address = row.address {
                Text(address).font(.system(.caption, design: .monospaced))
            }
            Text(row.title)
                .font(.system(.caption2, design: .monospaced))
                .foregroundColor(.secondary)
                .textSelection(.enabled)
        }
    }

    private func reload() {
        guard let wallet = walletManager.wallet(for: walletId) else {
            locked = nil
            errorText = "This wallet is not loaded."
            return
        }
        do {
            locked = try wallet.lockedOutpoints()
            errorText = nil
        } catch {
            locked = nil
            errorText = "The locks could not be read: \(error.localizedDescription)"
        }
    }

    private func change(_ row: CoinLockRow, lock: Bool) {
        guard changing == nil, let wallet = walletManager.wallet(for: walletId) else { return }
        changing = row.outpoint
        Task {
            var failure: String?
            do {
                if lock {
                    try await wallet.lockOutpoint(row.outpoint)
                } else {
                    try await wallet.unlockOutpoint(row.outpoint)
                }
            } catch {
                failure = "The coin could not be \(lock ? "locked" : "unlocked"): \(error.localizedDescription)"
            }
            changing = nil
            reload()
            if let failure { errorText = failure }
        }
    }
}
