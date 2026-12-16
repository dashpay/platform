// PostQuantumAddressesView.swift
// SwiftExampleApp
//
// ADDR-13: the wallet's own post-quantum (P2PQKH, `dash1q…`) Platform
// addresses, opened from the WalletDetailView Platform Balance row's ⋯ menu.
//
// Everything shown comes from the `ManagedPlatformAddressWallet` P2PQKH
// calls. Rust decides which addresses exist, which one to receive at and how
// many are missing; this view renders that and passes on the two requests:
// derive the missing addresses (reads the mnemonic) and ask Platform what
// the listed ones hold.

import SwiftUI
import SwiftDashSDK

struct PostQuantumAddressesView: View {
    private typealias Record = ManagedPlatformAddressWallet.P2pqkhAddressRecord

    /// The Platform payment account a receive address is asked for.
    private static let receiveAccountIndex: UInt32 = 0

    private enum Action {
        case deriving
        case askingPlatform
    }

    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject var walletManager: PlatformWalletManager

    let wallet: PersistentWallet

    @State private var records: [Record] = []
    @State private var balance: ManagedPlatformAddressWallet.P2pqkhBalance?
    @State private var awaitingStorage = 0
    @State private var listError: String?

    @State private var receiveAddress: ManagedPlatformAddressWallet.P2pqkhAddress?
    @State private var receiveError: String?
    @State private var copied = false

    @State private var missing: UInt64?
    @State private var missingError: String?

    @State private var isLoading = false
    @State private var loadAgain = false

    @State private var running: Action?
    @State private var actionError: String?

    var body: some View {
        NavigationStack {
            List {
                receiveSection
                balanceSection
                deriveSection
                addressesSection
            }
            .accessibilityIdentifier("pqAddresses.list")
            .navigationTitle("Post-Quantum Addresses")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("pqAddresses.done")
                }
            }
            .task { await load() }
            .onReceive(walletManager.$lastPlatformAddressSyncEvent) { event in
                // A sync may have brought credits to a listed address.
                guard event?.result(for: wallet.walletId)?.success == true else { return }
                Task { await load() }
            }
        }
    }

    // MARK: - Sections

    private var receiveSection: some View {
        Section {
            if let receiveAddress {
                Text(receiveAddress.bech32m)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .accessibilityIdentifier("pqAddresses.receive.address")
                Button {
                    UIPasteboard.general.string = receiveAddress.bech32m
                    copied = true
                } label: {
                    Label(
                        copied ? "Copied!" : "Copy Address",
                        systemImage: copied ? "checkmark" : "doc.on.doc")
                }
                .accessibilityIdentifier("pqAddresses.receive.copy")
            } else if let receiveError {
                errorRow(receiveError, identifier: "pqAddresses.receive.error")
            } else {
                ProgressView()
            }
        } header: {
            Text("Receive")
        } footer: {
            Text(
                "Platform has these addresses from protocol version 16. Credits cannot arrive at one before that. "
                + "This app cannot spend from them yet.")
        }
    }

    private var balanceSection: some View {
        Section {
            if let balance {
                LabeledContent("Proven balance", value: KeyLimitsFormatting.dash(balance.proven))
                    .accessibilityIdentifier("pqAddresses.balance.proven")
                LabeledContent("Addresses not proven yet", value: "\(balance.unprovenAddresses)")
                    .accessibilityIdentifier("pqAddresses.balance.unproven")
            }
            if awaitingStorage > 0 {
                LabeledContent("Addresses not saved yet", value: "\(awaitingStorage)")
                    .accessibilityIdentifier("pqAddresses.balance.awaitingStorage")
            }
            if let listError {
                errorRow(listError, identifier: "pqAddresses.list.error")
            }
            Button {
                Task { await askPlatform() }
            } label: {
                actionLabel("Ask Platform Now", systemImage: "arrow.clockwise", action: .askingPlatform)
            }
            .disabled(running != nil || records.isEmpty)
            .accessibilityIdentifier("pqAddresses.refresh")
        } header: {
            Text("Balance")
        } footer: {
            Text(
                "What the last proofs showed. The wallet card's Platform Balance leaves these addresses out. "
                    + "Asking now tells the answering node that the addresses belong together; "
                    + "the regular sync does not need it.")
        }
    }

    private var deriveSection: some View {
        Section {
            if let missing {
                LabeledContent("Addresses to derive", value: "\(missing)")
                    .accessibilityIdentifier("pqAddresses.derive.missing")
            }
            if let missingError {
                errorRow(missingError, identifier: "pqAddresses.derive.missingError")
            }
            Button {
                Task { await derive() }
            } label: {
                actionLabel("Derive Missing Addresses", systemImage: "key", action: .deriving)
            }
            .disabled(running != nil || (missing ?? 0) == 0)
            .accessibilityIdentifier("pqAddresses.derive.button")
            if let actionError {
                errorRow(actionError, identifier: "pqAddresses.action.error")
            }
        } header: {
            Text("Derivation")
        } footer: {
            Text("Deriving reads this wallet's recovery phrase from the Keychain.")
        }
    }

    private var addressesSection: some View {
        Section {
            if records.isEmpty {
                Text("This wallet holds no post-quantum addresses yet.")
                    .font(.subheadline)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("pqAddresses.empty")
            }
            ForEach(records, id: \.address) { record in
                addressRow(record)
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier(
                        "pqAddresses.row.\(record.accountIndex).\(record.keyType).\(record.addressIndex)")
            }
        } header: {
            Text("Addresses (\(records.count))")
        }
    }

    // MARK: - Rows

    private func addressRow(_ record: Record) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text("Account \(record.accountIndex) · #\(record.addressIndex)")
                    .font(.subheadline)
                    .fontWeight(.medium)
                if record.isUsed {
                    Text("Used")
                        .font(.caption2)
                        .foregroundColor(.orange)
                }
                Spacer()
                if let funds = record.funds {
                    Text(KeyLimitsFormatting.dash(funds.balance))
                        .font(.subheadline)
                } else {
                    Text("Not proven yet")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
            Text(record.address.bech32m)
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.vertical, 2)
    }

    private func actionLabel(_ title: String, systemImage: String, action: Action) -> some View {
        HStack {
            if running == action {
                ProgressView()
            } else {
                Image(systemName: systemImage)
            }
            Text(title)
        }
    }

    private func errorRow(_ message: String, identifier: String) -> some View {
        Label(message, systemImage: "exclamationmark.triangle")
            .font(.caption)
            .foregroundColor(.red)
            .accessibilityIdentifier(identifier)
    }

    // MARK: - Loading

    private func addressWallet() throws -> ManagedPlatformAddressWallet {
        guard let managed = walletManager.wallet(for: wallet.walletId) else {
            throw PlatformWalletError.walletOperation("Wallet handle not found in the wallet manager.")
        }
        return try managed.platformAddressWallet()
    }

    /// Read every section again, one pass at a time, so that an earlier pass
    /// cannot overwrite what a later one read. A call during a pass adds one
    /// more pass after it.
    private func load() async {
        guard !isLoading else {
            loadAgain = true
            return
        }
        isLoading = true
        defer { isLoading = false }
        repeat {
            loadAgain = false
            await readSections()
        } while loadAgain
    }

    /// Each section keeps its own error, as one can fail alone: below
    /// protocol version 16 the list reads and no receive address is offered.
    private func readSections() async {
        do {
            let addresses = try addressWallet()
            records = try addresses.p2pqkhAddresses()
            balance = try addresses.p2pqkhBalance()
            awaitingStorage = try addresses.p2pqkhAddressesAwaitingStorage().count
            listError = nil
        } catch {
            listError = error.localizedDescription
        }
        do {
            missing = try await addressWallet().p2pqkhAddressesToDerive()
            missingError = nil
        } catch {
            missing = nil
            missingError = error.localizedDescription
        }
        do {
            let next = try await addressWallet().p2pqkhReceiveAddress(
                accountIndex: Self.receiveAccountIndex)
            if next != receiveAddress { copied = false }
            receiveAddress = next
            receiveError = nil
        } catch {
            receiveAddress = nil
            receiveError = error.localizedDescription
        }
    }

    private func derive() async {
        await run(.deriving) { try await $0.deriveP2pqkhAddresses() }
    }

    private func askPlatform() async {
        let addresses = records.map(\.address)
        await run(.askingPlatform) { try await $0.refreshP2pqkhAddresses(addresses) }
    }

    /// Run one request and read the wallet again, also after a failure: the
    /// wallet may hold what part of the request recorded.
    private func run(
        _ action: Action, _ request: (ManagedPlatformAddressWallet) async throws -> [Record]
    ) async {
        guard running == nil else { return }
        running = action
        defer { running = nil }
        do {
            _ = try await request(addressWallet())
            actionError = nil
        } catch {
            actionError = error.localizedDescription
        }
        await load()
    }
}
