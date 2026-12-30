import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Rust takes a round for stored when every callback answers 0 and the commit
/// succeeds. A write reads the row it changes first. When that read fails, the
/// write must fail the round, and not skip the row or insert a second one.
final class FailedReadFailsTheWriteTests: XCTestCase {

    private typealias Handler = PlatformWalletPersistenceHandler

    private let walletId = Data(repeating: 0x0A, count: 32)
    private let identityId = Data(repeating: 0x1D, count: 32)
    private let platformPaymentTypeTag: UInt32 = 14

    private func handler(
        _ container: ModelContainer, network: Network? = .testnet, faulting model: any PersistentModel.Type,
        afterServing served: Int = 0, faultLimit: Int = .max
    ) -> Handler {
        Handler(
            modelContainer: container, network: network,
            modelFetcher: FetchFaultInjector(faulting: model, afterServing: served, faultLimit: faultLimit))
    }

    /// The balance and the nonce of the one stored address, whose hash is zeros.
    private func storedAddress(_ container: ModelContainer) throws -> [UInt64] {
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPlatformAddress>())
        return rows.flatMap { [$0.balance, UInt64($0.nonce)] }
    }

    private func platformAddress() throws -> String {
        try XCTUnwrap(Bech32m.encode(
            hrp: Bech32m.platformHrp(mainnet: false), data: Data([0xb0]) + Data(count: 20)))
    }

    private var platformPaymentAccount: Handler.AccountLookupKey {
        .init(
            typeTag: platformPaymentTypeTag, index: 0, standardTag: 0, registrationIndex: 0,
            keyClass: 0, userIdentityId: Data(count: 32), friendIdentityId: Data(count: 32))
    }

    private func platformAddressEntry() throws -> Handler.CoreAddressEntrySnapshot {
        .init(
            address: try platformAddress(), publicKey: Data(), keyType: 0, poolTypeTag: 0,
            addressIndex: 0, isUsed: true, derivationPath: "m/9'/1'/17'/0'/0'/0")
    }

    /// A wallet with a Platform payment account and one address of it that
    /// holds 500 at nonce 3.
    private func makeStore() throws -> ModelContainer {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet, accountType: platformPaymentTypeTag, accountIndex: 0, accountTypeName: "Test")
        account.userIdentityId = Data(count: 32)
        account.friendIdentityId = Data(count: 32)
        context.insert(account)
        context.insert(PersistentPlatformAddress(
            address: try platformAddress(), addressType: 0, addressHash: Data(count: 20),
            publicKey: Data(), accountIndex: 0, addressIndex: 0, derivationPath: "m/9'/1'/17'/0'/0'/0",
            isUsed: true, balance: 500, nonce: 3, walletId: walletId))
        try context.save()
        return container
    }

    /// The answers of the balance callback and of the commit, for a round
    /// that stores 120 at nonce 4 the way Rust does.
    private func storeSpentBalance(_ handler: Handler) throws -> [Int32] {
        let callbacks = handler.makeCallbacks()
        defer { Unmanaged<Handler>.fromOpaque(callbacks.context!).release() }
        let begin = try XCTUnwrap(callbacks.on_changeset_begin_fn)
        let persist = try XCTUnwrap(callbacks.on_persist_address_balances_fn)
        let end = try XCTUnwrap(callbacks.on_changeset_end_fn)
        var entry = AddressBalanceEntryFFI()
        entry.balance = 120
        entry.nonce = 4
        return walletId.withUnsafeBytes { bytes in
            let id = bytes.bindMemory(to: UInt8.self).baseAddress
            XCTAssertEqual(begin(callbacks.context, id), 0)
            let stored = persist(callbacks.context, id, &entry, 1)
            return [stored, end(callbacks.context, id, stored == 0)]
        }
    }

    func testShouldRefuseARoundWhoseAddressBalanceCouldNotBeRead() throws {
        let container = try makeStore()

        XCTAssertEqual(
            try storeSpentBalance(handler(container, faulting: PersistentPlatformAddress.self)), [-1, 0])
        XCTAssertEqual(try storedAddress(container), [500, 3])

        XCTAssertEqual(try storeSpentBalance(Handler(modelContainer: container, network: .testnet)), [0, 0])
        XCTAssertEqual(try storedAddress(container), [120, 4])
    }

    /// Rust's own line names the callback, not the row or the error.
    func testShouldLogTheModelWhoseReadFailed() throws {
        let session = FileManager.default.temporaryDirectory
            .appendingPathComponent("failed-read-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: session) }
        XCTAssertTrue(SDKLogger.installFileSink(at: session, includeDebug: false))
        defer { SDKLogger.removeFileSink() }
        let container = try makeStore()

        _ = try storeSpentBalance(Handler(modelContainer: container, network: .testnet))
        _ = try storeSpentBalance(handler(container, faulting: PersistentPlatformAddress.self))

        SDKLogger.flush()
        let log = try String(
            contentsOf: session.appendingPathComponent("swift").appendingPathComponent("run.log"), encoding: .utf8)
        let failed = log.split(separator: "\n").filter { $0.contains("event=persistence_read_failed") }
        XCTAssertEqual(failed.count, 1)
        XCTAssertTrue(failed.allSatisfy { $0.contains("model=\"PersistentPlatformAddress\"") && $0.contains("ReadFault") })
    }

    /// Written anew, the row would say that the address holds nothing.
    func testShouldKeepTheBalanceOfAnAddressWhoseRowCouldNotBeRead() throws {
        for model in [PersistentPlatformAddress.self, PersistentAccount.self] as [any PersistentModel.Type] {
            let container = try makeStore()
            let handler = handler(container, faulting: model)
            handler.beginChangeset(walletId: walletId)
            XCTAssertFalse(handler.persistAccountAddresses(
                walletId: walletId,
                accountKey: platformPaymentAccount,
                entries: [try platformAddressEntry()]
            ), "\(model)")
            XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
            XCTAssertEqual(try storedAddress(container), [500, 3], "\(model)")
        }
    }

    private typealias Write = (name: String, reads: any PersistentModel.Type, run: (Handler) throws -> Void)

    /// Every write that throws when it cannot read a row, once per model it reads.
    private func throwingWrites(walletId: Data, identityId: Data) -> [Write] {
        let id = Data(repeating: 0x2E, count: 32)
        let syncState: (Handler) throws -> Void = {
            try $0.persistSyncState(walletId: walletId, syncHeight: 9, syncTimestamp: 9, lastKnownRecentBlock: 9)
        }
        let account: (Handler) throws -> Void = {
            var spec = AccountSpecFFI()
            spec.type_tag = 14
            try $0.persistAccount(walletId: walletId, spec: spec)
        }
        let tokenBalance: (Handler) throws -> Void = {
            try $0.persistTokenBalances(
                walletId: walletId, upserts: [.init(identityId: identityId, tokenId: id, balance: 1)], removals: [])
        }
        return [
            ("sync state", PersistentPlatformAddressesSyncState.self, syncState),
            ("sync state network", PersistentWallet.self, syncState),
            ("account", PersistentAccount.self, account),
            ("account wallet", PersistentWallet.self, account),
            ("wallet metadata", PersistentWallet.self, {
                try $0.persistWalletMetadata(
                    walletId: walletId, network: .testnet, walletGroupId: Data(), birthHeight: 1)
            }),
            ("identity key removal", PersistentPublicKey.self, {
                try $0.persistIdentityKeys(
                    walletId: walletId, upserts: [], removed: [(identityId: identityId, keyId: 1)])
            }),
            ("identity key derivation path", PersistentWallet.self, {
                try $0.persistIdentityKeys(
                    walletId: walletId,
                    upserts: [.init(
                        identityId: identityId, keyId: 0, purpose: KeyPurpose.authentication.rawValue,
                        securityLevel: SecurityLevel.high.rawValue, keyType: KeyType.ecdsaSecp256k1.rawValue,
                        readOnly: false, disabledAt: nil, totalBudget: nil, expiresAt: nil,
                        publicKeyData: Data(repeating: 0x02, count: 33), publicKeyHash: Data(count: 20),
                        walletId: walletId, derivationIndices: (identityIndex: 0, keyIndex: 0), contractBounds: nil)],
                    removed: [])
            }),
            ("token balance", PersistentTokenBalance.self, tokenBalance),
            ("token balance identity", PersistentIdentity.self, tokenBalance),
            ("token balance token", PersistentToken.self, tokenBalance),
            ("token balance removal", PersistentTokenBalance.self, {
                try $0.persistTokenBalances(
                    walletId: walletId, upserts: [], removals: [.init(identityId: identityId, tokenId: id)])
            }),
            ("spent shielded note", PersistentShieldedNote.self, {
                try $0.persistShieldedNullifiersSpent(
                    walletId: walletId, entries: [(walletId: walletId, accountIndex: 0, nullifier: id)])
            }),
            ("outgoing shielded note", PersistentShieldedOutgoingNote.self, {
                try $0.persistShieldedOutgoingNotes(walletId: walletId, snapshots: [.init(
                    walletId: walletId, accountIndex: 0, cmx: id, recipient: Data(count: 43), value: 1,
                    memo: Data(), blockHeight: 1)])
            }),
            ("shielded activity", PersistentShieldedActivity.self, {
                try $0.persistShieldedActivity(walletId: walletId, snapshots: [.init(
                    walletId: walletId, accountIndex: 0, entryId: id, kindTag: 0, direction: 0, status: 0,
                    amount: 1, fee: 0, hasFee: false, blockHeight: 1, hasBlockHeight: true, createdAtMs: 1,
                    minNotePosition: 0, hasMinNotePosition: false, identityId: Data(), counterparty: Data(),
                    memo: Data(), noteCmxs: Data(), spentNullifiers: Data())])
            }),
            ("shielded position", PersistentShieldedSyncState.self, {
                try $0.persistShieldedSyncedIndices(
                    walletId: walletId, entries: [(walletId: walletId, accountIndex: 0, lastSyncedIndex: 1)])
            }),
            ("shielded viewing key", PersistentShieldedViewingKey.self, {
                try $0.persistShieldedViewingKeys(
                    walletId: walletId, entries: [(walletId: walletId, accountIndex: 0, fvkBytes: Data(count: 96))])
            }),
        ]
    }

    func testShouldThrowFromAWriteWhoseRowCouldNotBeRead() throws {
        for (name, model, write) in throwingWrites(walletId: walletId, identityId: identityId) {
            let container = try makeStore()
            // The same write goes through when every row can be read.
            let live = Handler(modelContainer: container, network: .testnet)
            live.beginChangeset(walletId: walletId)
            XCTAssertNoThrow(try write(live), name)
            XCTAssertFalse(live.endChangeset(walletId: walletId, success: false))

            let faulting = handler(container, faulting: model)
            faulting.beginChangeset(walletId: walletId)
            XCTAssertThrowsError(try write(faulting), name) { XCTAssertTrue($0 is FetchFaultInjector.ReadFault, name) }
            XCTAssertFalse(faulting.endChangeset(walletId: walletId, success: false))
        }
    }

    /// An identity with a name and the profile of a contact.
    private func identity(_ identityId: Data, walletId: Data) -> Handler.IdentityEntrySnapshot {
        .init(
            identityId: identityId, balance: 1, revision: 1, identityIndex: 0, label: nil, status: 0,
            walletId: walletId, dpnsNames: [(label: "alice", acquiredAt: 1)], dashpayProfile: nil,
            contactProfiles: [.init(
                contactIdentityId: Data(repeating: 0x2E, count: 32), isPresent: true, displayName: "Bob",
                bio: nil, publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
                checkedAtMs: 1)])
    }

    /// A read that a migrated store cannot answer would now refuse the same
    /// round again and again.
    func testShouldReadTheRowsOfAStoreFromAnEarlierVersion() throws {
        _ = DashModelContainer.schema
        let walletId = Data(repeating: 0x31, count: 32), identityId = Data(repeating: 0x35, count: 32)
        let stores = [("dash-v1", "Fixtures/SchemaStores"), ("historical-v2", "Fixtures/SchemaStores")]
            + DashReleasedSchemaRegistry.fixtures.map { ($0.resourceName, "Fixtures/SchemaStores/releases") }
        for (name, folder) in stores {
            let source = try XCTUnwrap(
                Bundle.module.url(forResource: name, withExtension: "store", subdirectory: folder), name)
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: directory) }
            let url = directory.appendingPathComponent("migrated.store")
            try FileManager.default.copyItem(at: source, to: url)
            let handler = Handler(modelContainer: try DashModelContainer.create(url: url), network: .testnet)

            handler.beginChangeset(walletId: walletId)
            for write in throwingWrites(walletId: walletId, identityId: identityId) {
                XCTAssertNoThrow(try write.run(handler), "\(name): \(write.name)")
            }
            XCTAssertTrue(handler.persistIdentities(
                walletId: walletId, upserts: [identity(identityId, walletId: walletId)], removed: []), name)
            XCTAssertNoThrow(try handler.persistIdentityBalanceBlockTime(
                walletId: walletId, identityId: identityId,
                blockTime: BlockTime(height: 9, core_height: 8, timestamp: 7)), name)
            XCTAssertTrue(handler.persistAccountAddresses(
                walletId: walletId, accountKey: platformPaymentAccount, entries: [try platformAddressEntry()]), name)
            XCTAssertNoThrow(try handler.persistAddressBalances(
                walletId: walletId, entries: [(0, Data(count: 20), 120, 4, 0, 0, 1)]), name)
            handler.persistDashpayPayments(walletId: walletId, entriesByOwner: [identityId: [DashPayPayment(
                counterpartyId: Data(repeating: 0x2E, count: 32), amountDuffs: 7, direction: .sent,
                status: .confirmed, txid: "ab")]])
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true), name)
        }
    }

    func testShouldRefuseAnIdentityWhoseRowsCouldNotBeRead() throws {
        for model in [
            PersistentIdentity.self, PersistentWallet.self, PersistentDPNSName.self,
            PersistentDashpayContactProfile.self,
        ] as [any PersistentModel.Type] {
            let handler = handler(try makeStore(), faulting: model)
            handler.beginChangeset(walletId: walletId)
            XCTAssertFalse(handler.persistIdentities(
                walletId: walletId, upserts: [identity(identityId, walletId: walletId)], removed: []
            ), "\(model)")
            XCTAssertFalse(handler.endChangeset(walletId: walletId, success: false))
        }
    }

    /// A handler without a network takes it from the wallet row. Filed under
    /// a guessed one, the time would not be found again.
    func testShouldRefuseABalanceTimeWhoseWalletCouldNotBeRead() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .mainnet))
        try context.save()
        let time = BlockTime(height: 9, core_height: 8, timestamp: 7)

        for blockTime in [time, nil] {
            let faulting = handler(container, network: nil, faulting: PersistentWallet.self)
            faulting.beginChangeset(walletId: walletId)
            XCTAssertThrowsError(try faulting.persistIdentityBalanceBlockTime(
                walletId: walletId, identityId: identityId, blockTime: blockTime))
            XCTAssertFalse(faulting.endChangeset(walletId: walletId, success: false))
        }

        let live = Handler(modelContainer: container, network: nil)
        live.beginChangeset(walletId: walletId)
        try live.persistIdentityBalanceBlockTime(walletId: walletId, identityId: identityId, blockTime: time)
        XCTAssertTrue(live.endChangeset(walletId: walletId, success: true))
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentIdentityBalanceMetadata>())
        XCTAssertEqual(rows.map(\.networkRaw), [Network.mainnet.rawValue])
        XCTAssertEqual(try live.loadIdentityBalanceBlockTime(walletId: walletId, identityId: identityId)?.height, 9)
    }

    /// A payment whose row cannot be read is tried once more before the
    /// commit, as one whose owner is not there yet.
    func testShouldRefuseACommitWithAPaymentWhoseRowCouldNotBeRead() throws {
        let payment = DashPayPayment(
            counterpartyId: Data(repeating: 0x2E, count: 32), amountDuffs: 7, direction: .sent,
            status: .confirmed, txid: "ab")
        for (faultLimit, committed) in [(Int.max, false), (1, true)] {
            let container = try makeStore()
            let context = ModelContext(container)
            context.insert(PersistentIdentity(
                identityId: identityId, balance: 0, revision: 0, isLocal: true, network: .testnet))
            try context.save()
            let handler = handler(container, faulting: PersistentDashpayPayment.self, faultLimit: faultLimit)

            handler.beginChangeset(walletId: walletId)
            handler.persistDashpayPayments(walletId: walletId, entriesByOwner: [identityId: [payment]])
            XCTAssertEqual(handler.endChangeset(walletId: walletId, success: true), committed)

            let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentDashpayPayment>())
            XCTAssertEqual(rows.map(\.amountDuffs), committed ? [7] : [])
        }
    }
}
