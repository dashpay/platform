import SwiftDashSDK
import SwiftUI

/// Moving all that an identity's private balance can send to the wallet's own
/// shielded balance: a shielded transfer, so that neither the amount nor the
/// destination becomes public. The wallet calls come in as closures, so the
/// steps are tested without the native library.
@MainActor
final class PrivateBalanceMove: ObservableObject {
    /// The exact transfer the user confirms.
    struct Planned: Equatable {
        let account: UInt32
        let ownAddress: Data
        /// `ownAddress` as text, by which the user finds the transfer if it is held.
        let ownAddressText: String
        let plan: ShieldedSpendPlan
        /// What stays: payments that would cost more to move than they hold, or
        /// more than one transfer takes.
        let left: UInt64

        static let recipient = "this wallet's own shielded balance"

        init(
            account: UInt32, ownAddress: Data, ownAddressText: String?, plan: ShieldedSpendPlan, balance: UInt64
        ) {
            self.account = account
            self.ownAddress = ownAddress
            self.ownAddressText = ownAddressText ?? Self.recipient
            self.plan = plan
            left = balance > plan.totalInput ? balance - plan.totalInput : 0
        }
    }

    struct Actions {
        var plan: @MainActor () async throws -> Planned
        var send: @MainActor (Planned) async throws -> Void
    }

    enum Phase: Equatable {
        case planning
        case confirming(Planned)
        case moving
        case moved(UInt64)
        /// Nothing was sent.
        case failed(String)
        /// It may have been sent: `ShieldedTransfers` holds the wallet and says so.
        case held
    }

    @Published private(set) var phase: Phase = .planning
    private let walletId: Data
    private let transfers: ShieldedTransfers

    init(walletId: Data, transfers: ShieldedTransfers? = nil) {
        self.walletId = walletId
        self.transfers = transfers ?? .shared
    }

    func plan(_ actions: Actions) async {
        phase = .planning
        do {
            phase = .confirming(try await actions.plan())
        } catch {
            phase = .failed(error.localizedDescription)
        }
    }

    /// Sends what `confirming` shows, once.
    func confirm(_ actions: Actions) async {
        guard case .confirming(let planned) = phase else { return }
        phase = .moving
        do {
            let record = ShieldedTransferRecord(
                credits: planned.plan.amount, recipient: Planned.recipient, address: planned.ownAddressText,
                startedAt: Date())
            let isSent = try await transfers.run(record, from: walletId) { try await actions.send(planned) }
            phase = isSent ? .moved(planned.plan.amount) : .failed(Self.notStarted)
        } catch {
            let failure = PaymentFailure.ofPayment(error)
            phase = failure?.holdsSlot == true
                ? .held : .failed(failure?.message ?? error.localizedDescription)
        }
    }

    static let notStarted = "Another shielded transfer from this wallet is running or on hold, so nothing "
        + "was sent."
}

/// What a wallet identity was paid privately, as a tip or by a contact, and the
/// way to make it part of the wallet's shielded balance.
struct PrivateBalanceSection: View {
    let identity: PersistentIdentity
    let walletId: Data

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @ObservedObject private var transfers = ShieldedTransfers.shared
    @State private var balance: ShieldedIdentityBalance?
    @State private var received = ReceivedPaymentsRead()
    @State private var reloads = 0
    @State private var isMoveShown = false

    /// What the section offers for a balance: the wallet decides it.
    enum Offer: Equatable {
        case nothing
        /// Not current is what a busy wallet left standing: it can be spent by now.
        case move(isCurrent: Bool)
        /// A private payment would take all of it; its least fee.
        case belowFee(UInt64)
        /// Why the wallet could not say.
        case notRead(String)

        init(balance: ShieldedIdentityBalance?, received: ReceivedPaymentsRead) {
            guard case .available(_, let credits)? = balance, credits > 0 else {
                self = .nothing
                return
            }
            if let failure = received.failure {
                self = .notRead(failure)
                return
            }
            // An answer from before the account was proved has nothing to move,
            // whatever arrived
            guard let payments = received.received, payments.isAccountProved else {
                self = .nothing
                return
            }
            if payments.movableCredits > 0 {
                self = .move(isCurrent: !received.isBusy)
            } else {
                // Nor does an older answer that a busy wallet left standing speak
                // for what arrived since
                self = received.isBusy ? .nothing : .belowFee(payments.loneTransferFee)
            }
        }

        static func belowFeeText(_ fee: UInt64) -> String {
            "This cannot be moved now: the fee would take all of it. A private payment costs at least "
                + "\(formatCreditsAsDash(fee)), and more when it is made of many small ones."
        }
    }

    var body: some View {
        Section("Private balance") {
            ShieldedTipBalanceRow(
                identity: identity, reloadToken: reloads, title: "Private balance",
                identifier: "identity.privateBalance", onShown: { shown in
                    balance = shown
                    // Preparing the account changes what the list has
                    reloads += shown == nil ? 0 : 1
                })
                // On the one row that always stands: a section gives its
                // modifiers to each row, and the control that opens the sheet
                // goes while a move runs
                .readsReceivedPayments(of: identity, reload: reloads, into: $received)
                .onChange(of: transfers.permitsTransfer(from: walletId)) { _, _ in reloads += 1 }
                .sheet(isPresented: $isMoveShown) {
                    MovePrivateBalanceSheet(identity: identity, walletId: walletId)
                }
            // The balance leaves it out, as after a move that may have been sent
            if held > 0 {
                LabeledContent("Private, held by an unsettled payment", value: formatCreditsAsDash(held))
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("identity.privateBalance.held")
            }
            Text("What this identity was paid privately, as a tip or by a contact. It is not part of the "
                + "wallet's shielded balance.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("identity.privateBalance.about")
            offer
        }
    }

    /// What payments that are not settled yet hold of the identity's account.
    private var held: UInt64 {
        switch balance {
        case .available(let account, _), .unavailable(let account):
            return walletManager.heldShieldedCredits(walletId: walletId, account: account)
        case .unverified, nil:
            return 0
        }
    }

    @ViewBuilder
    private var offer: some View {
        if !transfers.permitsTransfer(from: walletId) {
            ShieldedTransferHoldRows(walletId: walletId)
        } else {
            switch Offer(balance: balance, received: received) {
            case .nothing:
                EmptyView()
            case .move(let isCurrent):
                Button {
                    isMoveShown = true
                } label: {
                    Label("Move to the wallet's shielded balance", systemImage: "arrow.right.circle")
                }
                .disabled(!isCurrent)
                .accessibilityIdentifier("identity.privateBalance.move")
            case .belowFee(let fee):
                Text(Offer.belowFeeText(fee))
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("identity.privateBalance.belowFee")
            case .notRead(let failure):
                Text("Whether this can be moved could not be read: \(failure)")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("identity.privateBalance.notRead")
            }
        }
    }
}

/// Confirms and runs the move of `identity`'s private balance.
struct MovePrivateBalanceSheet: View {
    let identity: PersistentIdentity
    let walletId: Data

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss
    @StateObject private var move: PrivateBalanceMove

    init(identity: PersistentIdentity, walletId: Data) {
        self.identity = identity
        self.walletId = walletId
        _move = StateObject(wrappedValue: PrivateBalanceMove(walletId: walletId))
    }

    private var actions: PrivateBalanceMove.Actions {
        let (manager, walletId, identityId) = (walletManager, walletId, identity.identityId)
        let network = identity.network
        return PrivateBalanceMove.Actions(
            plan: {
                let readBalance = {
                    try await manager.shieldedIdentityBalance(walletId: walletId, identityId: identityId)
                }
                let balance = try await readBalance()
                guard case .available(let account, let credits) = balance,
                      let ownAddress = try manager.shieldedDefaultAddress(walletId: walletId, account: 0)
                else {
                    throw PlatformWalletError.walletOperation("The balance is not known right now.")
                }
                let plan = try await manager.shieldedPlanSpend(
                    walletId: walletId, account: account, kind: .transfer, amount: .sweepAll)
                // Only of one moment do the two say what stays
                guard try await readBalance() == balance else {
                    throw PlatformWalletError.walletOperation(
                        "The balance changed while the move was planned. Close this and open it again.")
                }
                return .init(
                    account: account, ownAddress: ownAddress,
                    ownAddressText: DashPayProfile.paymentAddressString(
                        kind: .shielded, bytes: ownAddress, network: network),
                    plan: plan, balance: credits)
            },
            send: { planned in
                try await manager.shieldedTransfer(
                    walletId: walletId, resolver: MnemonicResolver(), account: planned.account,
                    recipientRaw43: planned.ownAddress, amount: planned.plan.amount, plan: planned.plan)
            })
    }

    var body: some View {
        NavigationStack {
            Form { content }
                .navigationTitle("Move private balance")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(isConfirming ? "Cancel" : "Close") { dismiss() }
                            .disabled(move.phase == .moving)
                            .accessibilityIdentifier("privateBalance.move.cancel")
                    }
                }
        }
        .interactiveDismissDisabled(move.phase == .moving)
        .task { await move.plan(actions) }
    }

    private var isConfirming: Bool {
        if case .confirming = move.phase { return true }
        return false
    }

    @ViewBuilder
    private var content: some View {
        switch move.phase {
        case .planning:
            ProgressView()
        case .confirming(let planned):
            Section {
                row("Arrives", planned.plan.amount, "amount")
                row("Fee", planned.plan.fee, "fee")
                if planned.left > 0 { row("Stays here", planned.left, "left") }
            } footer: {
                Text("This is a private payment to this wallet's own shielded balance. Neither the amount nor "
                    + "the destination becomes public.")
                    .accessibilityIdentifier("privateBalance.move.about")
            }
            Button("Move") { Task { await move.confirm(actions) } }
                .accessibilityIdentifier("privateBalance.move.confirm")
        case .moving:
            HStack(spacing: 10) {
                ProgressView()
                Text("Sending the private payment. This can take a minute.")
                    .accessibilityIdentifier("identity.privateBalance.moving")
            }
        case .moved(let amount):
            Label("\(formatCreditsAsDash(amount)) moved. A shielded sync shows it in the wallet's shielded "
                + "balance.", systemImage: "checkmark.circle.fill")
                .foregroundColor(.green)
                .accessibilityIdentifier("send.successMessage")
        case .failed(let message):
            Text(message)
                .foregroundColor(.red)
                .accessibilityIdentifier("send.paymentFailure")
        case .held:
            ShieldedTransferHoldRows(walletId: walletId)
        }
    }

    private func row(_ label: String, _ credits: UInt64, _ name: String) -> some View {
        LabeledContent(label, value: formatCreditsAsDash(credits))
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("privateBalance.move.\(name)")
    }
}
