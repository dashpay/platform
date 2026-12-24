import Foundation
import SwiftDashSDK

/// The credits one Platform payment account holds over both of its address
/// types, for a screen to show and to offer the account by.
///
/// The classical (P2PKH, `dash1k…`) part is the sum of the account's
/// `PersistentPlatformAddress` rows; the post-quantum (P2PQKH, `dash1q…`)
/// part is the sum the wallet's last proofs showed
/// (`ManagedPlatformAddressWallet.p2pqkhAddresses()`). Both are what the
/// wallet last saw. Which addresses a spend draws from, and what it keeps for
/// the fee, stays Rust's: the `…WithP2pqkh` and `…FromAccountAddresses` calls
/// and their preflights decide that.
struct PlatformAccountFunds: Equatable {
    let accountIndex: UInt32
    /// Credits on the account's P2PKH addresses.
    let classical: UInt64
    /// Credits proven on the account's P2PQKH addresses.
    let postQuantum: UInt64

    /// Both parts together, saturating.
    var total: UInt64 {
        let (sum, overflow) = classical.addingReportingOverflow(postQuantum)
        return overflow ? .max : sum
    }
}

enum OwnPlatformFunds {
    /// One address's account and credits.
    typealias Entry = (accountIndex: UInt32, credits: UInt64)

    /// Sums the entries of each account. An account appears when it has an
    /// entry of either type, also with no credits.
    static func byAccount(classical: [Entry], postQuantum: [Entry]) -> [UInt32: PlatformAccountFunds] {
        var classicalSums: [UInt32: UInt64] = [:]
        var postQuantumSums: [UInt32: UInt64] = [:]
        for entry in classical {
            classicalSums[entry.accountIndex] = saturatingSum(classicalSums[entry.accountIndex] ?? 0, entry.credits)
        }
        for entry in postQuantum {
            postQuantumSums[entry.accountIndex] = saturatingSum(
                postQuantumSums[entry.accountIndex] ?? 0, entry.credits)
        }
        var funds: [UInt32: PlatformAccountFunds] = [:]
        for accountIndex in Set(classicalSums.keys).union(postQuantumSums.keys) {
            funds[accountIndex] = PlatformAccountFunds(
                accountIndex: accountIndex,
                classical: classicalSums[accountIndex] ?? 0,
                postQuantum: postQuantumSums[accountIndex] ?? 0
            )
        }
        return funds
    }

    /// The wallet's P2PQKH addresses, one entry each, with the credits the
    /// last proof showed. An address no proof has spoken for yet is listed
    /// with no credits, so that its account is still offered: its balance
    /// is not known, which is not zero, and Rust reads Platform again when
    /// it plans a spend.
    static func postQuantumEntries(
        _ records: [ManagedPlatformAddressWallet.P2pqkhAddressRecord]
    ) -> [Entry] {
        records.map { record in
            (accountIndex: record.accountIndex, credits: record.funds?.balance ?? 0)
        }
    }

    /// The wallet's P2PQKH address records as Rust holds them now, empty
    /// when the wallet is not loaded or stores none. No network call and no
    /// mnemonic.
    @MainActor
    static func postQuantumRecords(
        walletManager: PlatformWalletManager,
        walletId: Data
    ) -> [ManagedPlatformAddressWallet.P2pqkhAddressRecord] {
        guard let managed = walletManager.wallet(for: walletId),
              let addresses = try? managed.platformAddressWallet(),
              let records = try? addresses.p2pqkhAddresses()
        else { return [] }
        return records
    }

    private static func saturatingSum(_ lhs: UInt64, _ rhs: UInt64) -> UInt64 {
        let (sum, overflow) = lhs.addingReportingOverflow(rhs)
        return overflow ? .max : sum
    }
}
