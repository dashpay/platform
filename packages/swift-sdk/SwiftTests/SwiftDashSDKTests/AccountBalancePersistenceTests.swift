import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// The per-account balances Rust sends through the persistence extension's
/// `on_persist_wallet_changeset_account_balances_fn` slot land on the
/// stored `PersistentAccount` rows, matched by the full account tuple.
final class AccountBalancePersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 0x5A, count: 32)
    private let longAgo = Date(timeIntervalSince1970: 0)

    private typealias Change = PlatformWalletPersistenceHandler.AccountBalanceChange
    private typealias Key = PlatformWalletPersistenceHandler.AccountLookupKey

    /// The tuple of a Standard account, as Rust names it: zeroed identity
    /// ids, as registration stores them.
    private func standard(_ index: UInt32, bip32: Bool = false) -> Key {
        Key(
            typeTag: 0, index: index, standardTag: bip32 ? 1 : 0,
            registrationIndex: 0, keyClass: 0,
            userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32))
    }

    /// A wallet with a BIP44 #0 and a BIP32 #0 account row, stored the way
    /// registration stores them, with a last update long ago.
    private func makeHandler() throws -> (ModelContainer, PlatformWalletPersistenceHandler) {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        for standardTag: UInt8 in [0, 1] {
            let account = PersistentAccount(
                wallet: wallet, accountType: 0, accountIndex: 0,
                accountTypeName: standardTag == 0 ? "BIP44 Account" : "BIP32 Account")
            account.standardTag = standardTag
            account.userIdentityId = Data(count: 32)
            account.friendIdentityId = Data(count: 32)
            account.lastUpdated = longAgo
            context.insert(account)
        }
        try context.save()
        return (container, PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet))
    }

    private func round(_ handler: PlatformWalletPersistenceHandler, _ balances: [Change]) {
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistWalletChangesetAccountBalances(walletId: walletId, balances: balances))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func storedAccounts(_ container: ModelContainer) throws -> [PersistentAccount] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentAccount>())
    }

    private func storedAccount(_ container: ModelContainer, index: UInt32, standardTag: UInt8) throws -> PersistentAccount {
        try XCTUnwrap(storedAccounts(container).first {
            $0.accountType == 0 && $0.accountIndex == index && $0.standardTag == standardTag
        })
    }

    func testShouldStoreTheBalancesRustSendsOnTheAccountsRowAndOverwriteThemLater() throws {
        let (container, handler) = try makeHandler()

        // The values the row already holds: nothing is written.
        round(handler, [Change(account: standard(0), confirmed: 0, unconfirmed: 0)])
        XCTAssertEqual(try storedAccount(container, index: 0, standardTag: 0).lastUpdated, longAgo)

        round(handler, [Change(account: standard(0), confirmed: 150_000, unconfirmed: 2_500)])
        var bip44 = try storedAccount(container, index: 0, standardTag: 0)
        XCTAssertEqual(bip44.balanceConfirmed, 150_000)
        XCTAssertEqual(bip44.balanceUnconfirmed, 2_500)
        XCTAssertGreaterThan(bip44.lastUpdated, longAgo)
        let bip32 = try storedAccount(container, index: 0, standardTag: 1)
        XCTAssertEqual(bip32.balanceConfirmed, 0, "the BIP32 sibling at the same index is another account")
        XCTAssertEqual(bip32.lastUpdated, longAgo)

        // A later round's whole balance replaces the stored one.
        round(handler, [Change(account: standard(0), confirmed: 90_000, unconfirmed: 0)])
        bip44 = try storedAccount(container, index: 0, standardTag: 0)
        XCTAssertEqual(bip44.balanceConfirmed, 90_000)
        XCTAssertEqual(bip44.balanceUnconfirmed, 0)
    }

    func testShouldSkipAnAccountWithNoStoredRowWithoutFailingTheRound() throws {
        let (container, handler) = try makeHandler()
        round(handler, [
            Change(account: standard(7), confirmed: 1_000, unconfirmed: 1),
            Change(account: standard(0), confirmed: 5_000, unconfirmed: 50),
        ])
        let accounts = try storedAccounts(container)
        XCTAssertEqual(accounts.count, 2, "no row is created for the unknown account")
        XCTAssertFalse(accounts.contains { $0.accountIndex == 7 })
        let bip44 = try storedAccount(container, index: 0, standardTag: 0)
        XCTAssertEqual(bip44.balanceConfirmed, 5_000)
        XCTAssertEqual(bip44.balanceUnconfirmed, 50)

        // A wallet with no row at all changes nothing either.
        let otherWallet = Data(repeating: 0x5B, count: 32)
        handler.beginChangeset(walletId: otherWallet)
        try handler.persistWalletChangesetAccountBalances(
            walletId: otherWallet,
            balances: [Change(account: standard(0), confirmed: 1, unconfirmed: 1)])
        XCTAssertTrue(handler.endChangeset(walletId: otherWallet, success: true))
        XCTAssertEqual(try storedAccount(container, index: 0, standardTag: 0).balanceConfirmed, 5_000)
    }

    /// The changeset callback runs first in the round; an account row it
    /// creates there is found by the balance write that follows.
    func testShouldStoreTheBalanceOfAnAccountTheSameRoundsChangesetCreated() throws {
        let (container, handler) = try makeHandler()
        handler.beginChangeset(walletId: walletId)
        var account = AccountChangeSetFFI()
        account.account_index = 3
        account.type_tag = 0
        account.standard_tag = 0
        let applied = withUnsafeMutablePointer(to: &account) { accountPtr in
            var cs = WalletChangeSetFFI()
            cs.accounts = accountPtr
            cs.accounts_count = 1
            return withUnsafePointer(to: &cs) { csPtr in
                handler.persistWalletChangeset(walletId: walletId, changeset: csPtr)
            }
        }
        XCTAssertTrue(applied)
        try handler.persistWalletChangesetAccountBalances(
            walletId: walletId,
            balances: [Change(account: standard(3), confirmed: 77_000, unconfirmed: 700)])
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let created = try storedAccount(container, index: 3, standardTag: 0)
        XCTAssertEqual(created.balanceConfirmed, 77_000)
        XCTAssertEqual(created.balanceUnconfirmed, 700)
    }

    /// A rolled-back round leaves the stored balances as they were.
    func testShouldKeepTheStoredBalancesWhenTheRoundRollsBack() throws {
        let (container, handler) = try makeHandler()
        round(handler, [Change(account: standard(0), confirmed: 10, unconfirmed: 1)])
        handler.beginChangeset(walletId: walletId)
        try handler.persistWalletChangesetAccountBalances(
            walletId: walletId,
            balances: [Change(account: standard(0), confirmed: 20, unconfirmed: 2)])
        _ = handler.endChangeset(walletId: walletId, success: false)
        let bip44 = try storedAccount(container, index: 0, standardTag: 0)
        XCTAssertEqual(bip44.balanceConfirmed, 10)
        XCTAssertEqual(bip44.balanceUnconfirmed, 1)
    }

    /// A row that predates the identity columns stores `Data()` where Rust
    /// sends 32 zero bytes; it is the same account and gets its balance.
    func testShouldStoreTheBalanceOnARowThatPredatesTheIdentityColumns() throws {
        let (container, handler) = try makeHandler()
        let context = ModelContext(container)
        let legacy = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentAccount>()).first {
            $0.accountIndex == 0 && $0.standardTag == 0
        })
        legacy.userIdentityId = Data()
        legacy.friendIdentityId = Data()
        try context.save()

        round(handler, [Change(account: standard(0), confirmed: 1_349_947_400, unconfirmed: 0)])

        let bip44 = try storedAccount(container, index: 0, standardTag: 0)
        XCTAssertEqual(bip44.balanceConfirmed, 1_349_947_400)
        XCTAssertTrue(bip44.userIdentityId.isEmpty, "the row is written, not replaced")
    }

    /// An account read that fails fails the round, as every other callback
    /// of the round does, so Rust delivers the round again.
    func testShouldFailTheRoundWhenAnAccountReadFails() throws {
        let (container, _) = try makeHandler()
        let faulting = PlatformWalletPersistenceHandler(
            modelContainer: container,
            network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentAccount.self)
        )
        faulting.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(try faulting.persistWalletChangesetAccountBalances(
            walletId: walletId,
            balances: [Change(account: standard(0), confirmed: 5, unconfirmed: 0)]))
        _ = faulting.endChangeset(walletId: walletId, success: false)

        XCTAssertEqual(try storedAccount(container, index: 0, standardTag: 0).balanceConfirmed, 0)
    }

    private func ffiRow(
        index: UInt32, standardTag: UInt8, confirmed: UInt64, unconfirmed: UInt64
    ) -> AccountBalanceChangeFFI {
        var row = AccountBalanceChangeFFI()
        row.type_tag = 0
        row.standard_tag = standardTag
        row.index = index
        row.confirmed = confirmed
        row.unconfirmed = unconfirmed
        row.immature = 999
        row.locked = 888
        return row
    }

    /// The C shim Rust calls copies the rows out and stores them; the
    /// immature and locked parts have no column and change nothing else.
    func testShouldStoreTheRowsRustHandsTheCallbackShim() throws {
        let (container, handler) = try makeHandler()
        let ext = handler.makePersistenceCallbacksExtension()
        let persist = try XCTUnwrap(ext.on_persist_wallet_changeset_account_balances_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()

        let rows = [
            ffiRow(index: 0, standardTag: 1, confirmed: 42_000, unconfirmed: 420),
            ffiRow(index: 9, standardTag: 0, confirmed: 1, unconfirmed: 1),
        ]
        handler.beginChangeset(walletId: walletId)
        let rc = walletId.withUnsafeBytes { id in
            persist(context, id.bindMemory(to: UInt8.self).baseAddress, rows, UInt(rows.count))
        }
        XCTAssertEqual(rc, 0, "a row with no stored account does not fail the round")
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let bip32 = try storedAccount(container, index: 0, standardTag: 1)
        XCTAssertEqual(bip32.balanceConfirmed, 42_000)
        XCTAssertEqual(bip32.balanceUnconfirmed, 420)
        XCTAssertEqual(try storedAccount(container, index: 0, standardTag: 0).balanceConfirmed, 0)
        XCTAssertEqual(try storedAccounts(container).count, 2)

        // No rows is a valid call; rows with no array is not.
        let empty = walletId.withUnsafeBytes { id in
            persist(context, id.bindMemory(to: UInt8.self).baseAddress, nil, 0)
        }
        XCTAssertEqual(empty, 0)
        let malformed = walletId.withUnsafeBytes { id in
            persist(context, id.bindMemory(to: UInt8.self).baseAddress, nil, 1)
        }
        XCTAssertNotEqual(malformed, 0)
    }
}
