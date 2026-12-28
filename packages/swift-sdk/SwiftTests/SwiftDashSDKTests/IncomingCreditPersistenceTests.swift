import CoreData
import DashSDKFFI
import Foundation
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The host's part of the incoming credit contract
/// (`rs-platform-wallet/src/changeset/incoming_credits.rs`), over an on-disk store.
final class IncomingCreditPersistenceTests: XCTestCase {
    private typealias Height = IncomingCreditStore.Height
    private typealias Gap = IncomingCreditStore.Gap

    private var directory: URL!
    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    private let walletId = Data(repeating: 0xAA, count: 32)
    private let otherWalletId = Data(repeating: 0xBB, count: 32)
    private let identityId = Data(repeating: 0x11, count: 32)
    private let otherIdentityId = Data(repeating: 0x22, count: 32)
    private let strangerId = Data(repeating: 0x99, count: 32)

    override func setUpWithError() throws {
        try super.setUpWithError()
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        container = try DashModelContainer.create(url: directory.appendingPathComponent("credits.store"))
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
    }

    override func tearDownWithError() throws {
        handler = nil
        container = nil
        try FileManager.default.removeItem(at: directory)
        try super.tearDownWithError()
    }

    // MARK: - Upserts

    func testShouldKeepOneRowPerTransitionAndNeverForgetItsAmount() throws {
        store(walletId, [credit(1, amount: nil), credit(1, amount: 500), credit(1, amount: nil)])
        store(walletId, [credit(1, amount: nil)])
        store(otherWalletId, [credit(1, amount: nil)])

        let rows = try fetch(PersistentIncomingCredit.self)
        XCTAssertEqual(rows.count, 2, "one per wallet")
        XCTAssertEqual(rows.first { $0.walletId == walletId }?.amount, 500)
        XCTAssertNil(try XCTUnwrap(rows.first { $0.walletId == otherWalletId }).amount)
    }

    func testShouldMoveAHeightOnlyUpComparingUnsigned() throws {
        for height in [10, UInt64.max, 20] {
            store(walletId, heights: [Height(identityId: identityId, height: height)])
        }
        XCTAssertEqual(try fetch(PersistentIncomingCreditResumeHeight.self).map(\.height), [UInt64.max])
    }

    func testShouldKeepTheLowestStartOfAGapWithNoStartLowestAndDistinctFromZero() throws {
        func from() throws -> [UInt64?] {
            try fetch(PersistentIncomingCreditGap.self).map(\.fromHeight)
        }
        func gap(_ fromHeight: UInt64?) -> Gap {
            Gap(identityId: identityId, fromHeight: fromHeight, toHeight: UInt64.max)
        }
        store(walletId, gaps: [gap(UInt64.max - 1)])
        store(walletId, gaps: [gap(5)])
        store(walletId, gaps: [gap(7)])
        XCTAssertEqual(try from(), [5])
        store(walletId, gaps: [gap(0)])
        XCTAssertEqual(try from(), [0])
        store(walletId, gaps: [gap(nil)])
        store(walletId, gaps: [gap(0)])
        XCTAssertEqual(try from(), [nil])
    }

    func testShouldStoreUnsignedValuesAboveTheSignedRange() throws {
        store(walletId, [
            IncomingCredit(
                identityId: identityId, stateTransitionHash: hash(1), senderId: strangerId,
                blockHeight: .max, blockTimeMs: .max, amount: .max)
        ])
        let row = try XCTUnwrap(fetch(PersistentIncomingCredit.self).first)
        XCTAssertEqual([row.blockHeight, row.blockTimeMs, row.amount], [.max, .max, .max])
    }

    // MARK: - Round failure

    func testShouldStoreNothingOfAFailedRound() throws {
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistIncomingCredits(
            walletId: walletId, credits: [credit(1)],
            heights: [Height(identityId: identityId, height: 9)], gaps: []))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        try assertRecordCounts(0, 0, 0)
    }

    func testShouldFailTheRoundWhenAnyRecordCannotBeRead() throws {
        for faulting: any PersistentModel.Type in [
            PersistentIncomingCredit.self, PersistentIncomingCreditResumeHeight.self,
            PersistentIncomingCreditGap.self,
        ] {
            let failing = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet, modelFetcher: FetchFaultInjector(faulting: faulting))
            failing.beginChangeset(walletId: walletId)
            XCTAssertFalse(failing.persistIncomingCredits(
                walletId: walletId, credits: [credit(1)],
                heights: [Height(identityId: identityId, height: 9)],
                gaps: [Gap(identityId: identityId, fromHeight: nil, toHeight: 3)]), "\(faulting)")
            failing.endChangeset(walletId: walletId, success: false)

            failing.beginChangeset(walletId: walletId)
            XCTAssertFalse(
                failing.persistIdentities(walletId: walletId, upserts: [], removed: [identityId]),
                "removal: \(faulting)")
            failing.endChangeset(walletId: walletId, success: false)
        }
        try assertRecordCounts(0, 0, 0)
    }

    func testShouldRefuseIncomingCreditsOutsideARound() throws {
        XCTAssertFalse(handler.persistIncomingCredits(
            walletId: walletId, credits: [credit(1)], heights: [], gaps: []))
    }

    // MARK: - Callbacks

    func testShouldCarryARoundAndItsHeightsAcrossTheCallbacks() throws {
        let callbacks = handler.makePersistenceCallbacksExtension()
        let persist = try XCTUnwrap(callbacks.on_persist_incoming_credits_fn)
        let load = try XCTUnwrap(callbacks.on_load_incoming_credit_resume_heights_fn)
        let free = try XCTUnwrap(callbacks.on_load_incoming_credit_resume_heights_free_fn)
        let context = Unmanaged.passUnretained(handler).toOpaque()
        let wallet = [UInt8](walletId)

        var row = IncomingCreditRowFFI()
        row.block_height = 7
        row.amount = 0
        row.has_amount = false
        var height = IncomingCreditResumeHeightFFI()
        height.height = .max
        var gap = IncomingCreditGapFFI()
        gap.to_height = 4
        gap.has_from_height = false

        handler.beginChangeset(walletId: walletId)
        XCTAssertNotEqual(
            persist(context, wallet, nil, 1, nil, 0, nil, 0), 0,
            "a count with no buffer refuses the store")
        XCTAssertEqual(persist(context, wallet, &row, 1, &height, 1, &gap, 1), 0)

        var out: UnsafePointer<IncomingCreditResumeHeightFFI>?
        var count: UInt = 9
        XCTAssertEqual(load(context, wallet, &out, &count), 0)
        XCTAssertNil(out, "staged heights are not durable")
        XCTAssertEqual(count, 0)

        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        XCTAssertEqual(load(context, wallet, &out, &count), 0)
        XCTAssertEqual(count, 1)
        XCTAssertEqual(out?.pointee.height, .max)
        free(context, out, count)

        XCTAssertNil(try XCTUnwrap(fetch(PersistentIncomingCredit.self).first).amount)
        XCTAssertNil(try XCTUnwrap(fetch(PersistentIncomingCreditGap.self).first).fromHeight)
    }

    func testShouldFailTheLoadWhenTheHeightsCannotBeRead() throws {
        let failing = PlatformWalletPersistenceHandler(
            modelContainer: container, network: .testnet,
            modelFetcher: FetchFaultInjector(faulting: PersistentIncomingCreditResumeHeight.self))
        let load = try XCTUnwrap(
            failing.makePersistenceCallbacksExtension().on_load_incoming_credit_resume_heights_fn)
        var out: UnsafePointer<IncomingCreditResumeHeightFFI>?
        var count: UInt = 0
        let rc = load(
            Unmanaged.passUnretained(failing).toOpaque(), [UInt8](walletId), &out, &count)
        XCTAssertNotEqual(rc, 0)
    }

    // MARK: - Identity removal

    /// The removed identity's records go in the round, before its upserts, so what the
    /// same round stores for it added again stays: the same unique keys are deleted and
    /// inserted in one save.
    func testShouldDeleteARemovedIdentityBeforeTheRoundsRecordsOnAnOnDiskStore() throws {
        let gaps = [Gap(identityId: identityId, fromHeight: 1, toHeight: 3)]
        store(walletId, [credit(1, amount: 500), credit(2)],
              heights: [Height(identityId: identityId, height: 900)], gaps: gaps)
        store(walletId, [credit(3, identity: otherIdentityId)])
        store(otherWalletId, [credit(1)])

        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistIdentities(walletId: walletId, upserts: [], removed: [identityId]))
        XCTAssertTrue(handler.persistIncomingCredits(
            walletId: walletId, credits: [credit(1, amount: nil)],
            heights: [Height(identityId: identityId, height: 100)],
            gaps: [Gap(identityId: identityId, fromHeight: 2, toHeight: 3)]))
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let rows = try fetch(PersistentIncomingCredit.self)
        XCTAssertEqual(rows.count, 3)
        let again = rows.filter { $0.walletId == walletId && $0.identityId == identityId }
        XCTAssertEqual(again.map(\.stateTransitionHash), [hash(1)])
        XCTAssertNil(try XCTUnwrap(again.first).amount, "the old row's amount went with it")
        XCTAssertEqual(try fetch(PersistentIncomingCreditResumeHeight.self).map(\.height), [100])
        XCTAssertEqual(try fetch(PersistentIncomingCreditGap.self).map(\.fromHeight), [2])
    }

    func testShouldKeepARemovedIdentitysRecordsWhenTheRoundFails() throws {
        store(walletId, [credit(1)], heights: [Height(identityId: identityId, height: 9)])
        handler.beginChangeset(walletId: walletId)
        XCTAssertTrue(handler.persistIdentities(walletId: walletId, upserts: [], removed: [identityId]))
        XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        try assertRecordCounts(1, 1, 0)
    }

    func testShouldDeleteAnIdentitysRecordsInEveryWallet() throws {
        for wallet in [walletId, otherWalletId] {
            store(wallet, [credit(1), credit(2, identity: otherIdentityId)],
                  heights: [Height(identityId: identityId, height: 9)],
                  gaps: [Gap(identityId: identityId, fromHeight: nil, toHeight: 3)])
        }
        try handler.deleteIncomingCreditRecords(identityId: identityId)
        XCTAssertEqual(
            try fetch(PersistentIncomingCredit.self).map(\.identityId),
            [otherIdentityId, otherIdentityId])
        try assertRecordCounts(2, 0, 0)
    }

    func testShouldKeepAnotherNetworksRecordsOfARemovedIdentity() throws {
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: otherWalletId, network: .mainnet))
        try context.save()
        for wallet in [walletId, otherWalletId] {
            store(wallet, [credit(1)], heights: [Height(identityId: identityId, height: 9)])
        }
        try handler.deleteIncomingCreditRecords(identityId: identityId)
        XCTAssertEqual(try fetch(PersistentIncomingCredit.self).map(\.walletId), [otherWalletId])
        try assertRecordCounts(1, 1, 0)
    }

    func testShouldLoadTheStoredHeightsAfterARestart() throws {
        store(walletId, heights: [Height(identityId: identityId, height: .max)])
        handler = nil
        container = nil
        container = try DashModelContainer.create(
            url: directory.appendingPathComponent("credits.store"))
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertEqual(
            handler.loadIncomingCreditResumeHeights(walletId: walletId),
            [Height(identityId: identityId, height: .max)])
    }

    @MainActor
    func testShouldDeleteRecordsOnRemovalAndLeaveRecordingAsItWas() async throws {
        SDK.initialize()
        let manager = PlatformWalletManager()
        try manager.configure(sdk: try SDK(mockVectorsDirectory: nil), modelContainer: container)
        XCTAssertFalse(try manager.recordsIncomingCredits(), "off on a new manager")

        for recording in [false, true] {
            try manager.setRecordIncomingCredits(recording)
            store(walletId, [credit(1)], heights: [Height(identityId: identityId, height: 9)])
            XCTAssertFalse(try manager.removeIdentityFromLiveWallets(identityId: identityId))
            try assertRecordCounts(0, 0, 0)
            XCTAssertEqual(try manager.recordsIncomingCredits(), recording)
        }
        await manager.shutdown()
    }

    // MARK: - Wallet deletion

    func testShouldDeleteAWalletsRecordsWithOrWithoutItsRow() throws {
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        for wallet in [walletId, otherWalletId] {
            store(wallet, [credit(1)], heights: [Height(identityId: identityId, height: 9)],
                  gaps: [Gap(identityId: identityId, fromHeight: nil, toHeight: 3)])
        }

        try handler.deleteWalletData(walletId: walletId)
        try assertRecordCounts(1, 1, 1)
        // No row for this one, as on the retry of an interrupted deletion.
        try handler.deleteWalletData(walletId: otherWalletId)
        try assertRecordCounts(0, 0, 0)
    }

    func testShouldNotDeleteAWalletWhileARoundIsOpen() throws {
        store(walletId, [credit(1)])
        handler.beginChangeset(walletId: otherWalletId)
        XCTAssertTrue(handler.persistIncomingCredits(
            walletId: otherWalletId, credits: [credit(2)], heights: [], gaps: []))

        let deleted = expectation(description: "deleted")
        let handler = try XCTUnwrap(self.handler)
        let walletId = self.walletId
        DispatchQueue.global().async {
            do {
                try handler.deleteWalletData(walletId: walletId)
            } catch {
                XCTFail("\(error)")
            }
            deleted.fulfill()
        }
        Thread.sleep(forTimeInterval: 0.2)
        try assertRecordCounts(1, 0, 0)

        XCTAssertFalse(handler.endChangeset(walletId: otherWalletId, success: false))
        wait(for: [deleted], timeout: 10)
        try assertRecordCounts(0, 0, 0)
    }

    // MARK: - Reading

    func testShouldHideRowsFromTheUsersOwnIdentitiesOfTheNetwork() throws {
        let context = ModelContext(container)
        let reading = PersistentWallet(walletId: walletId, network: .testnet)
        let sibling = PersistentWallet(walletId: otherWalletId, network: .testnet)
        let elsewhere = PersistentWallet(walletId: Data(repeating: 0xCC, count: 32), network: .devnet)
        [reading, sibling, elsewhere].forEach(context.insert)
        // (byte, wallet, index presence, hidden)
        let senders: [(UInt8, PersistentWallet?, Bool?, Bool)] = [
            (1, reading, true, true),
            (2, sibling, true, true),
            (3, sibling, nil, true),
            (4, sibling, false, false),
            (5, elsewhere, true, false),
            (6, nil, true, false),
        ]
        for (byte, wallet, present, _) in senders {
            // The identity's own network column is not what decides.
            let identity = PersistentIdentity(identityId: sender(byte), network: .mainnet)
            context.insert(identity)
            identity.wallet = wallet
            identity.identityIndexPresent = present
        }
        try context.save()
        store(walletId, senders.map { credit($0.0, sender: sender($0.0), height: UInt64($0.0)) }
            + [credit(7, sender: strangerId, height: .max)])

        let rows = try handler.incomingCredits(walletId: walletId, identityId: identityId)

        XCTAssertEqual(rows.map(\.senderId), [strangerId, sender(6), sender(5), sender(4)])
    }

    func testShouldThrowRatherThanAnswerWithAnUnfilteredList() throws {
        XCTAssertThrowsError(
            try handler.incomingCredits(walletId: walletId, identityId: identityId),
            "no wallet row: its network is unknown")
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        store(walletId, [credit(1)])
        for faulting: any PersistentModel.Type in [
            PersistentWallet.self, PersistentIncomingCredit.self, PersistentIdentity.self,
        ] {
            let failing = PlatformWalletPersistenceHandler(
                modelContainer: container, network: .testnet, modelFetcher: FetchFaultInjector(faulting: faulting))
            XCTAssertThrowsError(
                try failing.incomingCredits(walletId: walletId, identityId: identityId),
                "\(faulting)")
        }
    }

    func testShouldNotWaitForeverForARoundThatStaysOpen() throws {
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        store(walletId, [credit(1)])
        handler.beginChangeset(walletId: otherWalletId)
        XCTAssertTrue(handler.persistIncomingCredits(
            walletId: otherWalletId, credits: [credit(2)], heights: [], gaps: []))
        handler.betweenRoundsTimeout = 0.05

        XCTAssertThrowsError(try handler.deleteWalletData(walletId: walletId))
        // Nothing of the deletion ran, and the round was neither committed nor rolled back.
        try assertRecordCounts(1, 0, 0)
        XCTAssertTrue(handler.endChangeset(walletId: otherWalletId, success: true))
        try assertRecordCounts(2, 0, 0)

        try handler.deleteWalletData(walletId: walletId)
        try assertRecordCounts(1, 0, 0)
        XCTAssertEqual(try fetch(PersistentWallet.self).count, 0)
    }

    // MARK: - Clearing everything

    @MainActor
    func testShouldDeleteEveryRecordWhenAllDataIsCleared() throws {
        store(walletId, [credit(1)], heights: [Height(identityId: identityId, height: 9)],
              gaps: [Gap(identityId: identityId, fromHeight: nil, toHeight: 3)])

        try DataManager(modelContext: ModelContext(container), currentNetwork: .testnet)
            .clearAllData()

        try assertRecordCounts(0, 0, 0)
    }

    // MARK: - Index presence

    func testShouldRecordWhetherASnapshotCarriedAnIndexAndKeepItWhileTheLinkStays() throws {
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        context.insert(PersistentWallet(walletId: otherWalletId, network: .testnet))
        try context.save()

        func apply(wallet: Data?, index: UInt32?, scope: Data) throws -> Bool? {
            handler.beginChangeset(walletId: scope)
            XCTAssertTrue(handler.persistIdentities(
                walletId: scope,
                upserts: [.init(
                    identityId: identityId, balance: 0, revision: 0, identityIndex: index,
                    label: nil, status: 0, walletId: wallet, dpnsNames: [], dashpayProfile: nil,
                    contactProfiles: [])],
                removed: []))
            XCTAssertTrue(handler.endChangeset(walletId: scope, success: true))
            return try fetch(PersistentIdentity.self).first?.identityIndexPresent
        }

        XCTAssertEqual(try apply(wallet: walletId, index: nil, scope: walletId), false)
        XCTAssertEqual(try apply(wallet: walletId, index: 0, scope: walletId), true)
        XCTAssertEqual(try apply(wallet: walletId, index: nil, scope: walletId), true)
        // Another wallet observing it leaves the link and the fact.
        XCTAssertEqual(try apply(wallet: nil, index: nil, scope: otherWalletId), true)
        // The link moves: the index was never the new wallet's.
        XCTAssertEqual(try apply(wallet: otherWalletId, index: nil, scope: otherWalletId), false)
    }

    func testShouldLeaveAnUnknownPresenceUntilTheLinkedWalletSaysOtherwise() throws {
        let context = ModelContext(container)
        let owner = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(owner)
        context.insert(PersistentWallet(walletId: otherWalletId, network: .testnet))
        // Linked before the fact was recorded.
        let identity = PersistentIdentity(identityId: identityId, network: .testnet)
        context.insert(identity)
        identity.wallet = owner
        try context.save()

        func apply(wallet: Data?, scope: Data) throws -> Bool? {
            handler.beginChangeset(walletId: scope)
            XCTAssertTrue(handler.persistIdentities(
                walletId: scope,
                upserts: [.init(
                    identityId: identityId, balance: 0, revision: 0, identityIndex: nil,
                    label: nil, status: 0, walletId: wallet, dpnsNames: [], dashpayProfile: nil,
                    contactProfiles: [])],
                removed: []))
            XCTAssertTrue(handler.endChangeset(walletId: scope, success: true))
            return try fetch(PersistentIdentity.self).first?.identityIndexPresent
        }

        XCTAssertNil(try apply(wallet: nil, scope: otherWalletId))
        XCTAssertEqual(try apply(wallet: walletId, scope: walletId), false)
        // The link goes, and what was recorded for it goes too.
        XCTAssertNil(try apply(wallet: nil, scope: walletId))
    }

    // MARK: - Earlier V7 store

    /// V7 is unreleased and takes these tables and `identityIndexPresent` in place, so a
    /// development store written with the earlier V7 shape has no migration: the factory
    /// refuses it and leaves it as it was.
    func testShouldRefuseAnEarlierDevelopmentV7StoreAndLeaveItUntouched() throws {
        let url = directory.appendingPathComponent("earlier.store")
        let added: Set = [
            "PersistentIncomingCredit", "PersistentIncomingCreditResumeHeight",
            "PersistentIncomingCreditGap",
        ]
        try autoreleasepool {
            let current = try XCTUnwrap(NSManagedObjectModel.makeManagedObjectModel(
                for: DashModelContainer.modelTypes,
                mergedWith: nil))
            let model = try XCTUnwrap(current.copy() as? NSManagedObjectModel)
            model.entities = model.entities.filter { !added.contains($0.name ?? "") }
            let identity = try XCTUnwrap(model.entities.first { $0.name == "PersistentIdentity" })
            identity.properties = identity.properties.filter { $0.name != "identityIndexPresent" }
            model.versionIdentifiers = ["7.0.0"]
            let coordinator = NSPersistentStoreCoordinator(managedObjectModel: model)
            let store = try coordinator.addPersistentStore(
                ofType: NSSQLiteStoreType, configurationName: nil, at: url)
            // The test runs on the main thread, this context's queue.
            let context = NSManagedObjectContext(concurrencyType: .mainQueueConcurrencyType)
            context.persistentStoreCoordinator = coordinator
            let row = NSEntityDescription.insertNewObject(
                forEntityName: "PersistentWalletManagerMetadata", into: context)
            row.setValue(Int64(Network.testnet.rawValue), forKey: "networkRaw")
            row.setValue(0, forKey: "combinedSyncHeight")
            row.setValue(0, forKey: "walletCount")
            row.setValue(Date(), forKey: "createdAt")
            row.setValue(Date(), forKey: "lastUpdated")
            try context.save()
            try coordinator.remove(store)
        }

        let before = try DashLegacyStoreSQLite.rawDigest(url)
        XCTAssertThrowsError(try DashModelContainer.create(url: url))
        XCTAssertEqual(try DashLegacyStoreSQLite.rawDigest(url), before)
    }

    // MARK: - Helpers

    private func hash(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func sender(_ byte: UInt8) -> Data { Data(repeating: 0x40 + byte, count: 32) }

    private func credit(
        _ byte: UInt8,
        identity: Data? = nil,
        sender: Data? = nil,
        height: UInt64 = 10,
        amount: UInt64? = 1
    ) -> IncomingCredit {
        IncomingCredit(
            identityId: identity ?? identityId, stateTransitionHash: hash(byte),
            senderId: sender ?? strangerId, blockHeight: height, blockTimeMs: 1, amount: amount)
    }

    private func store(
        _ wallet: Data,
        _ credits: [IncomingCredit] = [],
        heights: [IncomingCreditStore.Height] = [],
        gaps: [IncomingCreditStore.Gap] = []
    ) {
        handler.beginChangeset(walletId: wallet)
        XCTAssertTrue(handler.persistIncomingCredits(
            walletId: wallet, credits: credits, heights: heights, gaps: gaps))
        XCTAssertTrue(handler.endChangeset(walletId: wallet, success: true))
    }

    private func fetch<T: PersistentModel>(_ type: T.Type) throws -> [T] {
        try ModelContext(container).fetch(FetchDescriptor<T>())
    }

    private func assertRecordCounts(
        _ rows: Int, _ heights: Int, _ gaps: Int,
        file: StaticString = #filePath, line: UInt = #line
    ) throws {
        XCTAssertEqual(
            [try fetch(PersistentIncomingCredit.self).count,
             try fetch(PersistentIncomingCreditResumeHeight.self).count,
             try fetch(PersistentIncomingCreditGap.self).count],
            [rows, heights, gaps], file: file, line: line)
    }
}
