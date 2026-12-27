import Foundation
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// An outbound DashPay account (`accountType == 13`) that Rust registers
/// again keeps only the pool rows that round writes: rows are kept by account
/// and address, so the previous xpub's addresses would otherwise stay under the
/// account beside the new ones.
@MainActor
final class OutboundAccountPoolResetPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 0x0A, count: 32)
    private let outboundTypeTag: UInt32 = 13
    private let owner = Data(repeating: 0x01, count: 32)
    private let contact = Data(repeating: 0x02, count: 32)
    private let otherContact = Data(repeating: 0x03, count: 32)
    private let newContact = Data(repeating: 0x04, count: 32)

    private func key(friend: Data) -> PlatformWalletPersistenceHandler.AccountLookupKey {
        .init(typeTag: outboundTypeTag, index: 0, standardTag: 0, registrationIndex: 0,
              keyClass: 0, userIdentityId: owner, friendIdentityId: friend)
    }

    private func entry(
        _ address: String, index: UInt32
    ) -> PlatformWalletPersistenceHandler.CoreAddressEntrySnapshot {
        .init(address: address, publicKey: Data(count: 33), keyType: 0, poolTypeTag: 0,
              addressIndex: index, isUsed: false, derivationPath: "m/\(index)")
    }

    /// A wallet with the outbound account of `contact`, two pool rows of its
    /// previous xpub and a TXO linked to the first, the outbound account of
    /// another contact with one row, and one of a third contact with no row
    /// yet. Every account carries highest-used indices.
    private func seed(_ container: ModelContainer) throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        for (friend, addresses) in [
            (contact, ["yOldXpubAddress0", "yOldXpubAddress1"]),
            (otherContact, ["yOtherContactAddress0"]),
            (newContact, []),
        ] {
            let account = PersistentAccount(
                wallet: wallet, accountType: outboundTypeTag, accountIndex: 0, accountTypeName: "Contact")
            account.userIdentityId = owner
            account.friendIdentityId = friend
            account.externalHighestUsed = 4
            account.internalHighestUsed = 2
            context.insert(account)
            for (index, address) in addresses.enumerated() {
                let row = PersistentCoreAddress(
                    address: address, poolTypeTag: 0, addressIndex: UInt32(index),
                    derivationPath: "m/\(index)", isUsed: index == 0, walletId: walletId)
                row.account = account
                context.insert(row)
            }
        }
        let tx = PersistentTransaction(txid: Data(repeating: 7, count: 32), transactionData: Data())
        context.insert(tx)
        context.insert(PersistentTxo(transaction: tx, vout: 0, amount: 1_000, address: "yOldXpubAddress0"))
        try context.save()
        let txo = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
        txo.coreAddress = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentCoreAddress>(
            predicate: #Predicate { $0.address == "yOldXpubAddress0" })).first)
        try context.save()
    }

    /// `[external, internal]` highest-used indices stored for `friend`'s account.
    private func highestUsed(_ container: ModelContainer, friend: Data) throws -> [Int32] {
        let account = try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentAccount>())
            .first { $0.friendIdentityId == friend })
        return [account.externalHighestUsed, account.internalHighestUsed]
    }

    private func storedAddresses(_ container: ModelContainer) throws -> [String] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentCoreAddress>())
            .map(\.address).sorted()
    }

    func testResetDropsThePreviousXpubsRowsAndKeepsTheirTxos() throws {
        let container = try DashModelContainer.createInMemory()
        try seed(container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        XCTAssertThrowsError(
            try handler.resetAccountAddressPools(walletId: walletId, keys: [key(friend: contact)]),
            "a reset outside a changeset could not roll back with its round")
        XCTAssertEqual(try storedAddresses(container).count, 3)

        handler.beginChangeset(walletId: walletId)
        try handler.resetAccountAddressPools(walletId: walletId, keys: [key(friend: contact)])
        XCTAssertTrue(handler.persistAccountAddresses(
            walletId: walletId, accountKey: key(friend: contact),
            entries: [entry("yNewXpubAddress0", index: 0)]))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        XCTAssertEqual(
            try storedAddresses(container), ["yNewXpubAddress0", "yOtherContactAddress0"],
            "only the reset account's rows are replaced")
        let txos = try ModelContext(container).fetch(FetchDescriptor<PersistentTxo>())
        XCTAssertEqual(txos.count, 1, "the reset keeps funds history")
        XCTAssertNil(txos.first?.coreAddress)
        XCTAssertEqual(
            try highestUsed(container, friend: contact), [-1, -1],
            "the indices described the pool that was dropped")
        XCTAssertEqual(try highestUsed(container, friend: otherContact), [4, 2])
    }

    /// A rebuild from the same xpub derives the same addresses: the row is
    /// stored once, as the new pool carries it, and its TXO is linked again.
    func testAnAddressTheNewPoolCarriesAgainIsStoredOnceWithItsTxoLinked() throws {
        let container = try DashModelContainer.createInMemory()
        try seed(container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        handler.beginChangeset(walletId: walletId)
        try handler.resetAccountAddressPools(walletId: walletId, keys: [key(friend: contact)])
        XCTAssertTrue(handler.persistAccountAddresses(
            walletId: walletId, accountKey: key(friend: contact),
            entries: [entry("yOldXpubAddress0", index: 0)]))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        XCTAssertEqual(try storedAddresses(container), ["yOldXpubAddress0", "yOtherContactAddress0"])
        let context = ModelContext(container)
        let row = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentCoreAddress>(
            predicate: #Predicate { $0.address == "yOldXpubAddress0" })).first)
        XCTAssertFalse(row.isUsed, "the row holds what the new pool carries")
        XCTAssertEqual(row.account?.friendIdentityId, contact)
        let txo = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentTxo>()).first)
        XCTAssertEqual(txo.coreAddress?.address, "yOldXpubAddress0")
    }

    func testAResetRolledBackWithItsRoundDropsNothing() throws {
        let container = try DashModelContainer.createInMemory()
        try seed(container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        handler.beginChangeset(walletId: walletId)
        try handler.resetAccountAddressPools(walletId: walletId, keys: [key(friend: contact)])
        _ = handler.endChangeset(walletId: walletId, success: false)

        XCTAssertEqual(
            try storedAddresses(container),
            ["yOldXpubAddress0", "yOldXpubAddress1", "yOtherContactAddress0"])
        let txo = try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentTxo>()).first)
        XCTAssertEqual(txo.coreAddress?.address, "yOldXpubAddress0")
        XCTAssertEqual(try highestUsed(container, friend: contact), [4, 2])
    }

    /// The reset deletes at the commit every row the round did not write
    /// again, so the new pool of a reset account that cannot be written (its
    /// account read fails here, after the reset's own read was served) fails
    /// the round instead of being skipped: skipped, the round would commit
    /// the account with its pool gone. The same holds for a reset account
    /// that had no row yet (a first registration): skipped, the round would
    /// commit the account without the pool it carries. An account the round
    /// did not reset keeps the tolerant skip.
    func testAPoolThatCannotBeWrittenToAResetAccountFailsTheRound() throws {
        for reset in [contact, newContact] {
            let container = try DashModelContainer.createInMemory()
            try seed(container)
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet,
                modelFetcher: FetchFaultInjector(faulting: PersistentAccount.self, afterServing: 1))

            handler.beginChangeset(walletId: walletId)
            try handler.resetAccountAddressPools(walletId: walletId, keys: [key(friend: reset)])
            XCTAssertTrue(
                handler.persistAccountAddresses(
                    walletId: walletId, accountKey: key(friend: otherContact),
                    entries: [entry("yOtherContactAddress1", index: 1)]),
                "an account the round did not reset keeps the tolerant skip")
            XCTAssertFalse(
                handler.persistAccountAddresses(
                    walletId: walletId, accountKey: key(friend: reset),
                    entries: [entry("yNewXpubAddress0", index: 0)]),
                "the pool of a reset account that could not be written fails the round")
            _ = handler.endChangeset(walletId: walletId, success: false)

            XCTAssertEqual(
                try storedAddresses(container),
                ["yOldXpubAddress0", "yOldXpubAddress1", "yOtherContactAddress0"])
            let txo = try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentTxo>()).first)
            XCTAssertEqual(txo.coreAddress?.address, "yOldXpubAddress0")
            XCTAssertEqual(try highestUsed(container, friend: reset), [4, 2])
        }
    }

    /// An account Rust registers for the first time has no row to drop.
    func testResettingAnAccountWithNothingStoredIsNotAnError() throws {
        let container = try DashModelContainer.createInMemory()
        try seed(container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        handler.beginChangeset(walletId: walletId)
        try handler.resetAccountAddressPools(
            walletId: walletId, keys: [key(friend: Data(repeating: 0x09, count: 32))])
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        XCTAssertEqual(try storedAddresses(container).count, 3)
    }
}
