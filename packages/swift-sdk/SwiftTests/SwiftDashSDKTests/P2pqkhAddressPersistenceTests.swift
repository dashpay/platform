import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

/// A wallet's own post-quantum (P2PQKH) Platform addresses round-trip
/// through SwiftData and the persistence extension's C shims, and only on a
/// handler that was asked to store them.
final class P2pqkhAddressPersistenceTests: XCTestCase {
    private let walletId = Data(repeating: 42, count: 32)
    private let otherWalletId = Data(repeating: 43, count: 32)

    private typealias Entry = PlatformWalletPersistenceHandler.P2pqkhAddressEntry

    private func entry(
        _ index: UInt32, hash: UInt8, keyType: UInt8 = 5, funds: Entry.Funds? = nil, used: Bool = false
    ) -> Entry {
        Entry(
            slot: .init(accountIndex: 0, keyClass: 1, keyType: keyType, addressIndex: index),
            hash: Data(repeating: hash, count: 32), funds: funds, used: used)
    }

    private func makeHandler(
        stores: Bool = true
    ) throws -> (ModelContainer, PlatformWalletPersistenceHandler) {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        context.insert(PersistentWallet(walletId: otherWalletId, network: .testnet))
        try context.save()
        return (container, handler(on: container, stores: stores))
    }

    private func handler(
        on container: ModelContainer, network: Network = .testnet, stores: Bool = true
    ) -> PlatformWalletPersistenceHandler {
        PlatformWalletPersistenceHandler(
            modelContainer: container, network: network, storesP2pqkhAddresses: stores)
    }

    private func round(
        _ handler: PlatformWalletPersistenceHandler, _ entries: [Entry], wallet: Data? = nil
    ) throws {
        let wallet = wallet ?? walletId
        handler.beginChangeset(walletId: wallet)
        do {
            try handler.persistP2pqkhAddresses(walletId: wallet, entries: entries)
        } catch {
            _ = handler.endChangeset(walletId: wallet, success: false)
            throw error
        }
        XCTAssertTrue(handler.endChangeset(walletId: wallet, success: true))
    }

    private func loaded(
        _ handler: PlatformWalletPersistenceHandler, _ wallet: Data? = nil
    ) throws -> [Entry] {
        try handler.loadWalletP2pqkhAddresses(walletId: wallet ?? walletId)
            .sorted { $0.slot.addressIndex < $1.slot.addressIndex }
    }

    /// Declaring the bit is what makes Rust derive these addresses, so a
    /// handler that was not asked to store them neither declares it nor wires
    /// a slot for it.
    func testShouldDeclareAndWireTheStorageOnlyWhenAsked() throws {
        let bit = PlatformWalletPersistenceCapabilities.platformP2pqkhAddresses
        XCTAssertEqual(bit, UInt64(PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES))

        let container = try DashModelContainer.createInMemory()
        let byDefault = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertEqual(byDefault.makePersistenceCapabilities().bits & bit, 0)
        let bare = byDefault.makePersistenceCallbacksExtension()
        XCTAssertNil(bare.on_persist_p2pqkh_addresses_fn)
        XCTAssertNil(bare.on_load_wallet_p2pqkh_addresses_fn)
        XCTAssertNil(bare.on_load_wallet_p2pqkh_addresses_free_fn)

        let asked = handler(on: container)
        XCTAssertEqual(
            asked.makePersistenceCapabilities().bits,
            byDefault.makePersistenceCapabilities().bits | bit)
        let wired = asked.makePersistenceCallbacksExtension()
        XCTAssertNotNil(wired.on_persist_p2pqkh_addresses_fn)
        XCTAssertNotNil(wired.on_load_wallet_p2pqkh_addresses_fn)
        XCTAssertNotNil(wired.on_load_wallet_p2pqkh_addresses_free_fn)
    }

    func testShouldGiveANewHandlerTheStoredAddresses() throws {
        let (container, first) = try makeHandler()
        let unproven = entry(0, hash: 0x11)
        let empty = entry(1, hash: 0x22, funds: .init(balance: 0, nonce: 0, asOfHeight: 9))
        let funded = entry(2, hash: 0x33, funds: .init(balance: 700, nonce: 4, asOfHeight: 10), used: true)
        try round(first, [unproven, empty, funded])
        try round(first, [entry(0, hash: 0x66)], wallet: otherWalletId)

        let reopened = handler(on: container)
        // An address no proof has spoken for stays apart from one proven empty.
        XCTAssertEqual(try loaded(reopened), [unproven, empty, funded])
        XCTAssertEqual(try loaded(reopened, otherWalletId), [entry(0, hash: 0x66)])
        // The same wallet id under another network holds none of them.
        XCTAssertTrue(try loaded(handler(on: container, network: .mainnet)).isEmpty)
    }

    func testShouldKeepTheProvenStateAndTheUsedMarkerAnEntryDoesNotCarry() throws {
        let (container, handler) = try makeHandler()
        let funds = Entry.Funds(balance: 700, nonce: 4, asOfHeight: 10)
        try round(handler, [entry(0, hash: 0x11, funds: funds, used: true)])
        try round(handler, [entry(0, hash: 0x11)])
        XCTAssertEqual(try loaded(handler), [entry(0, hash: 0x11, funds: funds, used: true)])

        let spent = Entry.Funds(balance: 0, nonce: 5, asOfHeight: 12)
        try round(handler, [entry(0, hash: 0x11, funds: spent)])
        XCTAssertEqual(try loaded(handler), [entry(0, hash: 0x11, funds: spent, used: true)])
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentPlatformP2pqkhAddress>()), 1)
    }

    /// SwiftData overwrites a row whose `#Unique` columns clash. A round that
    /// would do so fails instead and leaves what is stored as it was.
    func testShouldFailARoundThatMovesOrReplacesAStoredAddress() throws {
        let (_, handler) = try makeHandler()
        let stored = [entry(0, hash: 0x11), entry(1, hash: 0x22)]
        try round(handler, stored)

        XCTAssertThrowsError(try round(handler, [entry(2, hash: 0x44), entry(0, hash: 0x33)]))
        XCTAssertThrowsError(try round(handler, [entry(5, hash: 0x11)]))
        XCTAssertThrowsError(try round(handler, [entry(7, hash: 0x55), entry(8, hash: 0x55)]))
        XCTAssertEqual(try loaded(handler), stored)

        // The same index under another key type is another slot.
        try round(handler, [entry(0, hash: 0x77, keyType: 6)])
        XCTAssertEqual(try loaded(handler).count, 3)
    }

    func testShouldPurgeAWalletsAddressesWithItsData() throws {
        let (container, storing) = try makeHandler()
        try round(storing, [entry(0, hash: 0x11)])
        try round(storing, [entry(0, hash: 0x66)], wallet: otherWalletId)

        // Also by a handler that no longer stores them.
        try handler(on: container, stores: false).deleteWalletData(walletId: walletId)
        XCTAssertTrue(try loaded(handler(on: container)).isEmpty)
        XCTAssertEqual(try loaded(handler(on: container), otherWalletId), [entry(0, hash: 0x66)])
    }

    /// A wipe saves more than once, and one that stops halfway leaves a
    /// wallet that still restores for as long as its accounts are stored. At
    /// every save its addresses are there if the accounts are.
    func testShouldKeepTheAddressesForAsLongAsAWipedWalletRestores() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [entry(0, hash: 0x11)])
        let setup = ModelContext(container)
        let id = walletId
        let wallet = try XCTUnwrap(
            setup.fetch(FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == id })).first)
        setup.insert(PersistentAccount(wallet: wallet, accountType: 14, accountIndex: 0, accountTypeName: "Platform"))
        // Deleted in a save of its own, before the accounts.
        let identity = PersistentIdentity(identityId: Data(repeating: 7, count: 32), network: .testnet)
        setup.insert(identity)
        identity.wallet = wallet
        try setup.save()

        var saves: [(accounts: Int, addresses: Int)] = []
        let observer = NotificationCenter.default.addObserver(
            forName: ModelContext.didSave, object: nil, queue: nil
        ) { _ in
            let reader = ModelContext(container)
            saves.append((
                (try? reader.fetchCount(FetchDescriptor<PersistentAccount>())) ?? -1,
                (try? reader.fetchCount(FetchDescriptor<PersistentPlatformP2pqkhAddress>())) ?? -1))
        }
        defer { NotificationCenter.default.removeObserver(observer) }
        try handler.deleteWalletData(walletId: walletId)

        XCTAssertTrue(saves.contains { $0.accounts == 1 }, "no save was seen before the accounts went")
        for save in saves {
            XCTAssertEqual(save.addresses, save.accounts, "\(saves)")
        }
        XCTAssertEqual(saves.last?.addresses, 0)
    }

    /// Rows a stopped wipe left behind go on the next try, wallet row or not.
    func testShouldPurgeAddressesWhoseWalletRowIsGone() throws {
        let (container, handler) = try makeHandler()
        try round(handler, [entry(0, hash: 0x11)])
        let context = ModelContext(container)
        let id = walletId
        try context.delete(model: PersistentWallet.self, where: #Predicate { $0.walletId == id })
        try context.save()

        try handler.deleteWalletData(walletId: walletId)
        XCTAssertTrue(try loaded(self.handler(on: container)).isEmpty)
    }

    /// Through the public opt-in and the native wallet: what Rust derives at
    /// registration is stored, and a second manager restores it.
    @MainActor
    func testShouldStoreWhatANativeWalletDerivesAndRestoreIt() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let mnemonic = try Mnemonic.generate(wordCount: 12)

        let first = PlatformWalletManager()
        try first.configure(sdk: sdk, modelContainer: container, storesP2pqkhAddresses: true)
        let created = try await first.createWallet(mnemonic: mnemonic, network: sdk.network)
        let derived = try nativeHashes(created)
        XCTAssertFalse(derived.isEmpty)
        _ = await first.shutdown()
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPlatformP2pqkhAddress>())
        XCTAssertEqual(rows.count, derived.count)
        XCTAssertEqual(Set(rows.map(\.addressHash)), derived)

        let second = PlatformWalletManager()
        try second.configure(sdk: sdk, modelContainer: container, storesP2pqkhAddresses: true)
        let restored: [ManagedPlatformWallet] = try await second.loadFromPersistor()
        XCTAssertEqual(try nativeHashes(XCTUnwrap(restored.first)), derived)
        _ = await second.shutdown()

        // Without the opt-in the same wallet holds and stores none.
        let plain = try DashModelContainer.createInMemory()
        let third = PlatformWalletManager()
        try third.configure(sdk: sdk, modelContainer: plain)
        let without = try await third.createWallet(mnemonic: mnemonic, network: sdk.network)
        XCTAssertTrue(try nativeHashes(without).isEmpty)
        _ = await third.shutdown()
        XCTAssertEqual(
            try ModelContext(plain).fetchCount(FetchDescriptor<PersistentPlatformP2pqkhAddress>()), 0)
    }

    private func nativeHashes(_ wallet: ManagedPlatformWallet) throws -> Set<Data> {
        let addresses = try wallet.platformAddressWallet()
        var entries: UnsafeMutablePointer<P2pqkhAddressEntryFFI>?
        var count: UInt = 0
        try platform_address_wallet_p2pqkh_addresses(addresses.handle, &entries, &count).check()
        defer { platform_address_wallet_free_p2pqkh_addresses(entries, count) }
        return Set(UnsafeBufferPointer(start: entries, count: Int(count)).map { hashData($0.hash) })
    }

    func testShouldWriteNothingOutsideARoundOrForAWalletWithNoRow() throws {
        let (container, handler) = try makeHandler()
        XCTAssertThrowsError(
            try handler.persistP2pqkhAddresses(walletId: walletId, entries: [entry(0, hash: 0x11)]))
        try round(handler, [entry(0, hash: 0x11)], wallet: Data(repeating: 44, count: 32))
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentPlatformP2pqkhAddress>()), 0)
    }

    func testShouldForgetTheProvenStateAndKeepTheAddressOnAReset() throws {
        let (container, storing) = try makeHandler()
        try round(storing, [
            entry(0, hash: 0x11, funds: .init(balance: 700, nonce: 4, asOfHeight: 10), used: true),
        ])
        let context = ModelContext(container)
        for row in try context.fetch(FetchDescriptor<PersistentPlatformP2pqkhAddress>()) {
            row.clearProvenState()
        }
        try context.save()
        XCTAssertEqual(try loaded(handler(on: container)), [entry(0, hash: 0x11, used: true)])
    }

    /// The C shims Rust calls: what goes in through the persist slot comes
    /// back through the load slot, and the free slot returns the array.
    func testShouldRoundTripThroughTheCallbackShims() throws {
        let (container, handler) = try makeHandler()
        let ext = handler.makePersistenceCallbacksExtension()
        let persist = try XCTUnwrap(ext.on_persist_p2pqkh_addresses_fn)
        let load = try XCTUnwrap(ext.on_load_wallet_p2pqkh_addresses_fn)
        let free = try XCTUnwrap(ext.on_load_wallet_p2pqkh_addresses_free_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        defer { withExtendedLifetime(handler) {} }

        var sent = P2pqkhAddressEntryFFI()
        sent.account_index = 1
        sent.key_class = 2
        sent.address_index = 3
        sent.key_type = 5
        sent.used = true
        sent.has_funds = true
        sent.nonce = 0x0102_0304
        sent.balance = 0x0102_0304_0506_0708
        sent.as_of_height = 77
        let hash = Data((0..<32).map { UInt8($0) })
        Swift.withUnsafeMutableBytes(of: &sent.hash) { _ = hash.copyBytes(to: $0) }

        handler.beginChangeset(walletId: walletId)
        let stored = walletId.withUnsafeBytes {
            persist(context, $0.bindMemory(to: UInt8.self).baseAddress, [sent], 1)
        }
        XCTAssertEqual(stored, 0)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        func loadRows(_ wallet: Data) -> (Int32, UnsafePointer<P2pqkhAddressEntryFFI>?, UInt) {
            // Stale values: the shim resets both before it reads the store.
            var entries: UnsafePointer<P2pqkhAddressEntryFFI>? = UnsafePointer(bitPattern: 8)
            var count: UInt = 7
            let rc = wallet.withUnsafeBytes {
                load(context, $0.bindMemory(to: UInt8.self).baseAddress, &entries, &count)
            }
            return (rc, entries, count)
        }

        let (rc, entries, count) = loadRows(walletId)
        XCTAssertEqual(rc, 0)
        XCTAssertEqual(count, 1)
        let row = try XCTUnwrap(entries).pointee
        XCTAssertEqual(row.account_index, 1)
        XCTAssertEqual(row.key_class, 2)
        XCTAssertEqual(row.address_index, 3)
        XCTAssertEqual(row.key_type, 5)
        XCTAssertTrue(row.used)
        XCTAssertTrue(row.has_funds)
        XCTAssertEqual(row.nonce, 0x0102_0304)
        XCTAssertEqual(row.balance, 0x0102_0304_0506_0708)
        XCTAssertEqual(row.as_of_height, 77)
        XCTAssertEqual(hashData(row.hash), hash)
        free(context, entries, count)

        // A wallet with no address hands back a null array with a zero count.
        let none = loadRows(otherWalletId)
        XCTAssertEqual(none.0, 0)
        XCTAssertNil(none.1)
        XCTAssertEqual(none.2, 0)

        // A stored hash that names no address fails the load.
        let writer = ModelContext(container)
        writer.insert(PersistentPlatformP2pqkhAddress(
            networkRaw: Network.testnet.rawValue, walletId: walletId, accountIndex: 0, keyClass: 0,
            keyType: 5, addressIndex: 0, addressHash: Data(repeating: 9, count: 31)))
        try writer.save()
        let broken = loadRows(walletId)
        XCTAssertNotEqual(broken.0, 0)
        XCTAssertNil(broken.1)
        XCTAssertEqual(broken.2, 0)
    }
}
