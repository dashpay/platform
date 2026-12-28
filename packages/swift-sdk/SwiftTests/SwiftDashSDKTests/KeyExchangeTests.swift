import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// A wrapping key store a test scripts: what it answers, and what it was asked.
private final class ScriptedWrappingKeyStorage: KeyExchangeWrappingKeyStorage, @unchecked Sendable {
    var readAnswer: KeyExchangeWrappingKeyRead = .notFound
    var writeAnswer: KeyExchangeWrappingKeyWrite = .stored
    private(set) var readWalletIds: [Data] = []
    private(set) var written: [(key: Data, walletId: Data)] = []

    func readWrappingKey(walletId: Data) -> KeyExchangeWrappingKeyRead {
        readWalletIds.append(walletId)
        return readAnswer
    }

    func storeWrappingKey(_ key: Data, walletId: Data) -> KeyExchangeWrappingKeyWrite {
        written.append((key, walletId))
        return writeAnswer
    }
}

final class KeyExchangeTests: XCTestCase {
    private let walletId = Data(repeating: 0x41, count: 32)
    private let key = Data((0..<32).map { UInt8($0) })

    // MARK: - The secret store's callbacks, called as Rust calls them

    private func read(
        _ store: KeyExchangeSecretStore,
        into out: inout [UInt8]
    ) -> UInt8 {
        let context = Unmanaged.passUnretained(store).toOpaque()
        return walletId.withUnsafeBytes { wid in
            out.withUnsafeMutableBufferPointer { outKey in
                keyExchangeSecretStoreReadTrampoline(
                    context: context,
                    walletId: wid.bindMemory(to: UInt8.self).baseAddress,
                    outKey: outKey.baseAddress
                )
            }
        }
    }

    private func write(_ store: KeyExchangeSecretStore, _ key: Data) -> UInt8 {
        let context = Unmanaged.passUnretained(store).toOpaque()
        return walletId.withUnsafeBytes { wid in
            key.withUnsafeBytes { keyBytes in
                keyExchangeSecretStoreWriteTrampoline(
                    context: context,
                    walletId: wid.bindMemory(to: UInt8.self).baseAddress,
                    key: keyBytes.bindMemory(to: UInt8.self).baseAddress
                )
            }
        }
    }

    func testShouldCreateARustHandleForTheStore() {
        let store = KeyExchangeSecretStore(storage: ScriptedWrappingKeyStorage())
        XCTAssertNotNil(store.handle)
    }

    func testShouldCopyTheStoredKeyOutForTheWalletAsked() {
        let storage = ScriptedWrappingKeyStorage()
        storage.readAnswer = .found(key)
        let store = KeyExchangeSecretStore(storage: storage)
        var out = [UInt8](repeating: 0xEE, count: 32)

        let code = read(store, into: &out)

        XCTAssertEqual(code, UInt8(KEY_EXCHANGE_SECRET_STORE_FOUND))
        XCTAssertEqual(Data(out), key)
        XCTAssertEqual(storage.readWalletIds, [walletId])
    }

    func testShouldAnswerNotFoundLockedAndFailedWithoutWritingAKey() {
        let answers: [(KeyExchangeWrappingKeyRead, Int32)] = [
            (.notFound, KEY_EXCHANGE_SECRET_STORE_NOT_FOUND),
            (.locked, KEY_EXCHANGE_SECRET_STORE_LOCKED),
            (.failed, KEY_EXCHANGE_SECRET_STORE_FAILED),
        ]
        for (answer, expected) in answers {
            let storage = ScriptedWrappingKeyStorage()
            storage.readAnswer = answer
            let store = KeyExchangeSecretStore(storage: storage)
            var out = [UInt8](repeating: 0xEE, count: 32)

            XCTAssertEqual(read(store, into: &out), UInt8(expected), "\(answer)")
            XCTAssertEqual(out, [UInt8](repeating: 0xEE, count: 32), "\(answer)")
        }
    }

    /// Rust reads exactly 32 bytes: a store that gives another length gave
    /// no key, and nothing is copied.
    func testShouldFailAReadWhoseKeyIsNot32Bytes() {
        for length in [0, 31, 33] {
            let storage = ScriptedWrappingKeyStorage()
            storage.readAnswer = .found(Data(repeating: 7, count: length))
            let store = KeyExchangeSecretStore(storage: storage)
            var out = [UInt8](repeating: 0xEE, count: 32)

            XCTAssertEqual(
                read(store, into: &out), UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED), "\(length)")
            XCTAssertEqual(out, [UInt8](repeating: 0xEE, count: 32), "\(length)")
        }
    }

    func testShouldHandTheStoreACopyOfTheNewKey() {
        let answers: [(KeyExchangeWrappingKeyWrite, Int32)] = [
            (.stored, KEY_EXCHANGE_SECRET_STORE_STORED),
            (.locked, KEY_EXCHANGE_SECRET_STORE_LOCKED),
            (.failed, KEY_EXCHANGE_SECRET_STORE_FAILED),
        ]
        for (answer, expected) in answers {
            let storage = ScriptedWrappingKeyStorage()
            storage.writeAnswer = answer
            let store = KeyExchangeSecretStore(storage: storage)

            XCTAssertEqual(write(store, key), UInt8(expected), "\(answer)")
            XCTAssertEqual(storage.written.count, 1)
            XCTAssertEqual(storage.written.first?.key, key)
            XCTAssertEqual(storage.written.first?.walletId, walletId)
        }
    }

    func testShouldFailACallbackWithANullPointer() {
        let store = KeyExchangeSecretStore(storage: ScriptedWrappingKeyStorage())
        let context = Unmanaged.passUnretained(store).toOpaque()
        var out = [UInt8](repeating: 0, count: 32)
        let failed = UInt8(KEY_EXCHANGE_SECRET_STORE_FAILED)

        XCTAssertEqual(
            keyExchangeSecretStoreReadTrampoline(context: nil, walletId: nil, outKey: &out), failed)
        XCTAssertEqual(
            keyExchangeSecretStoreReadTrampoline(context: context, walletId: nil, outKey: &out),
            failed)
        XCTAssertEqual(
            keyExchangeSecretStoreWriteTrampoline(context: context, walletId: nil, key: nil), failed)
    }

    // MARK: - The Keychain store

    /// A Keychain store over a service of this test's own, skipped where the
    /// Keychain cannot be written.
    private func makeKeychainStorage() throws -> KeychainKeyExchangeWrappingKeyStorage {
        let storage = KeychainKeyExchangeWrappingKeyStorage(
            keychainService: "org.dashfoundation.tests.keyexchange.\(UUID().uuidString)")
        let ids = [walletId, Data(repeating: 0x42, count: 32)]
        addTeardownBlock {
            for id in ids { try? storage.deleteWrappingKey(walletId: id) }
        }
        guard storage.storeWrappingKey(key, walletId: ids[1]) == .stored else {
            throw XCTSkip("the Keychain is not available here")
        }
        return storage
    }

    func testShouldKeepAWrappingKeyPerWalletInTheKeychain() throws {
        let storage = try makeKeychainStorage()

        XCTAssertEqual(storage.readWrappingKey(walletId: walletId), .notFound)
        XCTAssertEqual(storage.storeWrappingKey(key, walletId: walletId), .stored)
        XCTAssertEqual(storage.readWrappingKey(walletId: walletId), .found(key))

        try storage.deleteWrappingKey(walletId: walletId)
        XCTAssertEqual(storage.readWrappingKey(walletId: walletId), .notFound)
        // Deleting what is not there is not an error.
        try storage.deleteWrappingKey(walletId: walletId)
    }

    /// A second key for a wallet is refused and the first stays: replacing it
    /// would drop the key another caller already wraps with.
    func testShouldNotReplaceAWrappingKeyTheKeychainHolds() throws {
        let storage = try makeKeychainStorage()
        XCTAssertEqual(storage.storeWrappingKey(key, walletId: walletId), .stored)

        let other = Data(repeating: 9, count: 32)
        XCTAssertEqual(storage.storeWrappingKey(other, walletId: walletId), .failed)
        XCTAssertEqual(storage.readWrappingKey(walletId: walletId), .found(key))
    }

    // MARK: - What Rust gives, copied out

    func testShouldCopyASyncReportFieldForField() throws {
        let result = try KeyExchangeSyncResult(ffi: KeyExchangeSyncReportFFI(
            entries_read: 40,
            exchanges_opened: 2,
            deferred_entries: 5,
            entries_not_served: 11,
            buckets_read_count: 3,
            identities_replaced_count: 1,
            wrapping_key_unavailable: true,
            disposition: 3
        ))

        XCTAssertEqual(result.entriesRead, 40)
        XCTAssertEqual(result.exchangesOpened, 2)
        XCTAssertEqual(result.deferredEntries, 5)
        XCTAssertEqual(result.entriesNotServed, 11)
        XCTAssertEqual(result.bucketsReadCount, 3)
        XCTAssertEqual(result.identitiesReplacedCount, 1)
        XCTAssertTrue(result.wrappingKeyUnavailable)
        XCTAssertEqual(result.disposition, .readAgain)
    }

    private func row(counterparty: UInt8, position: UInt64, byOwner: Bool) -> KeyExchangeFFI {
        var ffi = KeyExchangeFFI()
        withUnsafeMutableBytes(of: &ffi.counterparty_id) { bytes in
            for i in bytes.indices { bytes[i] = counterparty }
        }
        ffi.position = position
        ffi.block_height = 4_321
        ffi.block_time_ms = 1_800_000_000_123
        ffi.initiator_key_id = 3
        ffi.recipient_key_id = 6
        ffi.bucket = 201
        ffi.initiated_by_owner = byOwner
        return ffi
    }

    func testShouldCopyAKeptExchangeFieldForField() {
        let exchange = KeyExchange(ffi: row(counterparty: 0xC7, position: 17, byOwner: true))

        XCTAssertEqual(exchange.counterpartyId, Data(repeating: 0xC7, count: 32))
        XCTAssertTrue(exchange.initiatedByOwner)
        XCTAssertEqual(exchange.initiatorKeyId, 3)
        XCTAssertEqual(exchange.recipientKeyId, 6)
        XCTAssertEqual(exchange.bucket, 201)
        XCTAssertEqual(exchange.position, 17)
        XCTAssertEqual(exchange.blockHeight, 4_321)
        XCTAssertEqual(exchange.blockTimeMs, 1_800_000_000_123)
    }

    func testShouldCopyTheRowsOfAnArrayInRustsOrder() {
        var rows = [
            row(counterparty: 0xC7, position: 17, byOwner: true),
            row(counterparty: 0xD7, position: 4, byOwner: false),
        ]
        let copied = rows.withUnsafeMutableBufferPointer { buffer in
            KeyExchange.rows(of: KeyExchangeArrayFFI(items: buffer.baseAddress, count: 2))
        }

        XCTAssertEqual(copied.map(\.position), [17, 4])
        XCTAssertEqual(copied.map(\.initiatedByOwner), [true, false])
        XCTAssertEqual(copied[1].counterpartyId, Data(repeating: 0xD7, count: 32))
        XCTAssertEqual(KeyExchange.rows(of: KeyExchangeArrayFFI(items: nil, count: 0)), [])
    }

    func testShouldCopyASentExchangeAndWhetherItIsProved() {
        let proved = KeyExchangeSendResult(ffi: KeyExchangeSentFFI(
            initiator_key_id: 3, recipient_key_id: 6, bucket: 201, proved: true))
        let notYet = KeyExchangeSendResult(ffi: KeyExchangeSentFFI(
            initiator_key_id: 3, recipient_key_id: 6, bucket: 201, proved: false))

        XCTAssertTrue(proved.proved)
        XCTAssertEqual(proved.bucket, 201)
        XCTAssertEqual(proved.initiatorKeyId, 3)
        XCTAssertEqual(proved.recipientKeyId, 6)
        XCTAssertFalse(notYet.proved)
    }

    func testShouldTakeEveryCountOfAContactRequestReport() throws {
        let result = try KeyExchangeContactRequestsResult(
            ffi: PrivateContactRequestV2SyncReportFFI(
                entries_read: 1, requests_opened: 2, requests_rejected: 3,
                entries_not_yet: 4, entries_not_served: 5, buckets_read_count: 6,
                identities_waiting_count: 7, unpersisted_identity_count: 8,
                identities_replaced_count: 9, wrapping_key_unavailable: true,
                disposition: 3),
            requests: [])

        XCTAssertEqual(
            [result.entriesRead, result.requestsOpened, result.requestsRejected,
             result.entriesNotYet, result.entriesNotServed],
            [1, 2, 3, 4, 5])
        XCTAssertEqual(
            [result.bucketsReadCount, result.identitiesWaitingCount,
             result.unpersistedIdentityCount, result.identitiesReplacedCount],
            [6, 7, 8, 9])
        XCTAssertTrue(result.wrappingKeyUnavailable)
        XCTAssertEqual(result.disposition, .readAgain)
    }

    /// Whether a read is complete is Rust's word alone. A count that says
    /// otherwise changes nothing, and a number this SDK does not know, or the 0 of
    /// a call that failed, is an error and no answer.
    func testShouldTakeWhetherAReadIsCompleteFromRustAlone() throws {
        for (number, expected) in [
            (KEY_EXCHANGE_READ_COMPLETE, .complete), (KEY_EXCHANGE_READ_BLOCKED, .blocked),
            (KEY_EXCHANGE_READ_AGAIN, .readAgain), (0, nil), (4, nil),
        ] as [(Int32, KeyExchangeReadDisposition?)] {
            for left in [UInt64(0), 1] {
                var requests = PrivateContactRequestV2SyncReportFFI()
                requests.entries_not_yet = left
                requests.disposition = UInt8(number)
                var exchanges = KeyExchangeSyncReportFFI()
                exchanges.deferred_entries = left
                exchanges.disposition = UInt8(number)
                XCTAssertEqual(
                    try? KeyExchangeContactRequestsResult(ffi: requests, requests: []).disposition, expected,
                    "\(number)")
                XCTAssertEqual(try? KeyExchangeSyncResult(ffi: exchanges).disposition, expected, "\(number)")
            }
        }
    }

    /// A number this SDK does not know is never "possible".
    func testShouldTakeHowTheLatestContactRequestsWent() throws {
        func latest(_ sent: Int32, _ received: Int32, _ rotation: Int32) throws -> LatestContactRequests {
            try LatestContactRequests(ffi: LatestContactRequestsFFI(
                sent: UInt8(sent), received: UInt8(received), rotation: UInt8(rotation)))
        }
        for (number, kind) in [
            (LATEST_CONTACT_REQUEST_NONE, .none), (LATEST_CONTACT_REQUEST_OLDER_TYPE, .olderType),
            (LATEST_CONTACT_REQUEST_KEY_EXCHANGE, .throughKeyExchange),
        ] as [(Int32, LatestContactRequest)] {
            XCTAssertEqual(try latest(number, 1, 1).sent, kind)
            XCTAssertEqual(try latest(1, number, 1).received, kind)
        }
        for (number, readiness) in [
            (KEY_EXCHANGE_ROTATION_POSSIBLE, .possible),
            (KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW, .nothingToFollow),
            (KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED, .earlierUnsettled),
            (KEY_EXCHANGE_ROTATION_REFERENCES_USED_UP, .referencesUsedUp),
            (KEY_EXCHANGE_ROTATION_NOT_READ_YET, .notReadYet),
        ] as [(Int32, KeyExchangeRotationReadiness)] {
            XCTAssertEqual(try latest(3, 3, number).rotation, readiness)
        }
        for (sent, received, rotation) in [(0, 1, 1), (1, 0, 1), (1, 1, 0), (4, 1, 1), (1, 4, 1), (1, 1, 6)]
            as [(Int32, Int32, Int32)] {
            XCTAssertThrowsError(try latest(sent, received, rotation))
        }
    }

    func testShouldNameTheIdentitiesAPublicReadMissed() {
        let ids = (1...4).map { Data(repeating: UInt8($0), count: 32) }
        var bytes = [UInt8](ids.reduce(Data(), +))
        func rows<Row>(_ raw: UnsafeMutableRawPointer, as _: UnsafeMutablePointer<Row>?) -> UnsafeMutablePointer<Row> {
            raw.assumingMemoryBound(to: Row.self)
        }
        let result: PublicContactRequestsResult = bytes.withUnsafeMutableBufferPointer { buffer in
            let base = UnsafeMutableRawPointer(buffer.baseAddress!)
            func array(_ from: Int, _ count: UInt) -> IdentifierArray {
                var array = IdentifierArray()
                array.items = rows(base.advanced(by: from * 32), as: array.items)
                array.count = count
                return array
            }
            var report = ContactSyncReportFFI()
            report.failed_identities = array(0, 2)
            report.degraded_identities = array(2, 1)
            report.unpersisted_identities = array(3, 1)
            report.identities_attempted = 5
            report.reached_none = true
            return PublicContactRequestsResult(ffi: report, requests: [])
        }
        XCTAssertEqual(result.failedIdentities, [ids[0], ids[1]])
        XCTAssertEqual(result.degradedIdentities, [ids[2]])
        XCTAssertEqual(result.unpersistedIdentities, [ids[3]])
        XCTAssertEqual(result.identitiesAttempted, 5)
        XCTAssertTrue(result.reachedNone)
        XCTAssertFalse(result.isComplete)

        let clean = PublicContactRequestsResult(ffi: ContactSyncReportFFI(), requests: [])
        XCTAssertTrue((clean.failedIdentities + clean.degradedIdentities + clean.unpersistedIdentities).isEmpty)
    }

    /// The wallet's own parser reads the code. The error says nothing of the key.
    func testShouldReadTheUsernameOfAContactCodeAsTheWalletDoes() throws {
        // As the wallet writes one: the type, when it expires, the length, the key
        let key = (Data([0, 0, 0, 3, 0xE7, 32]) + Data(repeating: 9, count: 32)).toBase58String()
        for (code, username) in [
            ("dash:?du=alice&dapk=\(key)", "alice"),
            ("dash:?dapk=\(key)&du=alice.dash", "alice.dash"),
            ("dash:XaddressOfAMerchant?du=alice&dapk=\(key)", "alice"),
        ] {
            XCTAssertEqual(try ManagedPlatformWallet.contactCodeUsername(code), username)
        }
        for code in [
            "", "alice", "https://dash.org/?du=alice&dapk=\(key)", "dash:?dapk=\(key)", "dash:?du=alice",
            "dash:?du=alice&dapk=\(key.dropLast(8))", "dash:?du=alice&dapk=\(key)\0",
        ] {
            XCTAssertThrowsError(try ManagedPlatformWallet.contactCodeUsername(code), code) {
                XCTAssertFalse($0.localizedDescription.contains(String(key.dropLast(8))), "\($0)")
            }
        }
    }

    // MARK: - Contact codes

    /// The text of a code as the wallet writes one: the type of its key, when it
    /// expires, the length, the key.
    private func contactCode(type: UInt8) -> String {
        let key = Data([type, 0, 0, 3, 0xE7, 32]) + Data(repeating: 9, count: 32)
        return "dash:?du=alice&dapk=\(key.toBase58String())"
    }

    /// The wallet's own parser says which kind it is, and refuses what it refuses
    /// for the username.
    func testShouldReadWhichKindOfRequestAContactCodeHoldsAKeyFor() throws {
        XCTAssertEqual(try ManagedPlatformWallet.contactCodeKind(contactCode(type: 0)), .olderRequest)
        XCTAssertEqual(try ManagedPlatformWallet.contactCodeKind(contactCode(type: 0x80)), .keyExchangeRequest)
        XCTAssertEqual(try ManagedPlatformWallet.contactCodeUsername(contactCode(type: 0x80)), "alice")
        for code in ["", "alice", String(contactCode(type: 0x80).dropLast(8)), contactCode(type: 0x80) + "\0"] {
            XCTAssertThrowsError(try ManagedPlatformWallet.contactCodeKind(code), code)
        }
        XCTAssertThrowsError(try ContactCodeKind(ffi: 0), "what a failed call leaves")
        XCTAssertThrowsError(try ContactCodeKind(ffi: 3))
    }

    func testShouldTakeACodeToShowAsRustGivesIt() throws {
        // A text Rust allocated, as the one of a code to show is
        var name: UnsafeMutablePointer<CChar>?
        try platform_wallet_contact_code_username(contactCode(type: 0), &name).check()
        defer { platform_wallet_string_free(name) }
        for (kind, expected, recorded) in [
            (CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST, ContactCodeKind.keyExchangeRequest, true),
            (CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST, .keyExchangeRequest, false),
            (CONTACT_CODE_KIND_OLDER_REQUEST, .olderRequest, false),
        ] {
            let shown = try ShownContactCode(ffi: ShownContactCodeFFI(
                code: name, valid_until: 1_800_000_000, kind: UInt8(kind), recorded: recorded))
            XCTAssertEqual(shown, ShownContactCode(
                code: "alice", validUntil: Date(timeIntervalSince1970: 1_800_000_000),
                kind: expected, recorded: recorded))
        }
        XCTAssertThrowsError(try ShownContactCode(ffi: ShownContactCodeFFI(
            code: name, valid_until: 1, kind: 9, recorded: true)), "a kind this SDK does not know")
        XCTAssertThrowsError(try ShownContactCode(ffi: ShownContactCodeFFI(
            code: nil, valid_until: 1, kind: 2, recorded: true)))
    }

    /// Rust judges the proof. A request that is gone was not asked.
    func testShouldTellARequestWithoutTheProofOfACode() throws {
        for (encryptedKey, coreHeight) in [(Data(), UInt32(0)), (Data(repeating: 1, count: 96), 900)] {
            let request = ContactRequest(
                handle: try makeRequest(encryptedKey: encryptedKey, coreHeight: coreHeight))
            XCTAssertFalse(try request.hasContactCodeProof())
        }
        XCTAssertThrowsError(try ContactRequest(handle: NULL_HANDLE).hasContactCodeProof()) {
            guard case PlatformWalletError.notFound = $0 else { return XCTFail("\($0)") }
        }
    }

    /// "There is none" is nil. A snapshot that is gone was not asked anything.
    func testShouldTellAGoneSnapshotFromOneWithoutTheRequest() throws {
        let identity = try ManagedIdentity.fromIdentityBytes(Data([0]) + walletId + Data(count: 3))
        let contact = Data(repeating: 0xC7, count: 32)
        XCTAssertNil(try identity.getSentContactRequest(recipientId: contact))
        XCTAssertNil(try identity.getIncomingContactRequest(senderId: contact))
        XCTAssertNil(try identity.getEstablishedContact(contactId: contact))

        XCTAssertEqual(PlatformWalletResult(managed_identity_destroy(identity.handle)).code, .success)
        for lookup in [
            { _ = try identity.getSentContactRequest(recipientId: contact) },
            { _ = try identity.getIncomingContactRequest(senderId: contact) },
            { _ = try identity.getEstablishedContact(contactId: contact) },
        ] {
            XCTAssertThrowsError(try lookup()) {
                guard case PlatformWalletError.invalidHandle = $0 else { return XCTFail("\($0)") }
            }
        }
    }

    /// Rust makes the requests: one with no encrypted key and no Core height
    /// is one through a key exchange.
    func testShouldTellARequestThroughAKeyExchange() throws {
        for (encryptedKey, coreHeight, expected) in [
            (Data(), UInt32(0), true),
            (Data(repeating: 1, count: 96), 0, false),
            (Data(repeating: 1, count: 96), 900, false),
        ] {
            let handle = try makeRequest(encryptedKey: encryptedKey, coreHeight: coreHeight)
            XCTAssertEqual(try ContactRequest(handle: handle).cameThroughKeyExchange(), expected)
        }
    }

    /// Each request owns its handle: Rust drops it with the request, not with
    /// the array it came in.
    func testShouldTakeTheRequestsOfAnArrayInOrder() throws {
        let handles = try [11, 22, 33].map { try makeRequest(accountReference: $0) }
        var rows = handles
        var requests: [ContactRequest] = rows.withUnsafeMutableBufferPointer {
            ContactRequest.owned(
                from: ContactRequestHandleArray(handles: $0.baseAddress, count: UInt($0.count)))
        }

        XCTAssertEqual(try requests.map { try $0.getAccountReference() }, [11, 22, 33])
        requests.removeAll()
        for handle in handles {
            var reference: UInt32 = 0
            let gone = PlatformWalletResult(
                contact_request_get_account_reference(handle, &reference))
            XCTAssertEqual(gone.code, .notFound)
        }
        XCTAssertTrue(ContactRequest.owned(from: ContactRequestHandleArray()).isEmpty)
    }

    /// The two requests of a contact, each with a handle of its own: Rust drops
    /// it with the request, not with the contact it was read from.
    func testShouldGiveBothRequestsOfAnEstablishedContact() throws {
        let contactId = Data(repeating: 0xC7, count: 32)
        // As Rust encodes an identity: its version, its id, and no keys, no
        // balance and revision 0
        let identity = try ManagedIdentity.fromIdentityBytes(Data([0]) + walletId + Data(count: 3))
        try identity.sendContactRequest(ContactRequest(handle: makeRequest(
            from: walletId, to: contactId,
            encryptedKey: Data(repeating: 1, count: 96), coreHeight: 900, accountReference: 11)))
        try identity.acceptContactRequest(ContactRequest(handle: makeRequest(accountReference: 22)))

        var contact = try identity.getEstablishedContact(contactId: contactId)
        let outgoing = try XCTUnwrap(contact).getOutgoingRequest()
        var incoming: ContactRequest? = try XCTUnwrap(contact).getIncomingRequest()
        contact = nil

        XCTAssertEqual(try outgoing.getSenderId(), walletId)
        XCTAssertEqual(try outgoing.getAccountReference(), 11)
        XCTAssertFalse(try outgoing.cameThroughKeyExchange())
        XCTAssertEqual(try incoming?.getSenderId(), contactId)
        XCTAssertEqual(try incoming?.getAccountReference(), 22)
        XCTAssertEqual(try incoming?.cameThroughKeyExchange(), true)

        let handle = try XCTUnwrap(incoming).handle
        incoming = nil
        var reference: UInt32 = 0
        XCTAssertEqual(
            PlatformWalletResult(contact_request_get_account_reference(handle, &reference)).code, .notFound)
    }

    func testShouldReportTheRequestsOfAContactRustDoesNotKnow() {
        let contact = EstablishedContact(handle: NULL_HANDLE)
        for read in [contact.getOutgoingRequest, contact.getIncomingRequest] {
            XCTAssertThrowsError(try read()) { error in
                guard case PlatformWalletError.notFound = error else { return XCTFail("\(error)") }
            }
        }
    }

    /// A request made by Rust, unless said otherwise to `walletId`'s bytes as
    /// an identity.
    private func makeRequest(
        from senderId: Data = Data(repeating: 0xC7, count: 32),
        to recipientId: Data? = nil,
        encryptedKey: Data = Data(),
        coreHeight: UInt32 = 0,
        accountReference: UInt32 = 7
    ) throws -> Handle {
        var handle: Handle = NULL_HANDLE
        // A pointer even for no bytes: Rust refuses a null one
        var key = [UInt8](encryptedKey) + [0]
        try senderId.withFFIBytes { senderPtr in
            try (recipientId ?? walletId).withFFIBytes { recipientPtr in
                try contact_request_create(
                    senderPtr, recipientPtr, 0, 0, accountReference, &key,
                    UInt(encryptedKey.count), coreHeight, 1_800_000_000_000, &handle
                ).check()
            }
        }
        return handle
    }

    // MARK: - The route, the intent and the outcome of a send

    func testShouldReadEveryRouteRustNamesAndRefuseAnyOther() throws {
        XCTAssertEqual(try ContactRequestRoute(ffi: 0), .classical)
        XCTAssertEqual(try ContactRequestRoute(ffi: 1), .keyExchange)
        XCTAssertEqual(try ContactRequestRoute(ffi: 2), .keyExchangeKeysMissing)
        XCTAssertEqual(try ContactRequestRoute(ffi: 3), .classicalKeysMissing)
        for unknown in [UInt8(4), .max] {
            XCTAssertThrowsError(try ContactRequestRoute(ffi: unknown)) { error in
                guard case PlatformWalletError.deserialization = error else {
                    return XCTFail("\(unknown): \(error)")
                }
            }
        }
    }

    func testShouldPassTheUsersIntentAsRustNumbersIt() {
        XCTAssertEqual(KeyExchangeRequestIntent.first.ffi, 0)
        XCTAssertEqual(KeyExchangeRequestIntent.rotation.ffi, 1)
    }

    /// An outcome this SDK does not know comes after the payment: whatever it
    /// is, it must not read as a refusal the user can answer with a second one.
    func testShouldTellASendThatPaidFromARequestAlreadySent() throws {
        let sent = try KeyExchangeRequestOutcome(
            ffi: 0, request: ContactRequest(handle: makeRequest(accountReference: 11)))
        guard case .sent = sent else { return XCTFail("\(sent)") }
        XCTAssertEqual(try sent.request.getAccountReference(), 11)

        let adopted = try KeyExchangeRequestOutcome(
            ffi: 1, request: ContactRequest(handle: makeRequest(accountReference: 22)))
        guard case .alreadySent = adopted else { return XCTFail("\(adopted)") }
        XCTAssertEqual(try adopted.request.getAccountReference(), 22)

        XCTAssertThrowsError(try PlatformWalletError.readingPaidOutput {
            try KeyExchangeRequestOutcome(ffi: .max, request: ContactRequest(handle: makeRequest()))
        }) { error in
            XCTAssertEqual((error as? PlatformWalletError)?.delivery, .maybeSent)
        }
    }

    // MARK: - Calls Rust refuses without a wallet

    func testShouldReportAWalletHandleRustDoesNotKnow() {
        var array = KeyExchangeArrayFFI()
        let listed = walletId.withUnsafeBytes { owner in
            PlatformWalletResult(platform_wallet_get_key_exchanges(
                NULL_HANDLE, owner.bindMemory(to: UInt8.self).baseAddress, &array))
        }
        let forgot = PlatformWalletResult(
            platform_wallet_forget_key_exchange_wrapping_key(NULL_HANDLE))

        XCTAssertEqual(listed.code, .notFound)
        XCTAssertEqual(forgot.code, .notFound)
        XCTAssertNil(array.items)
        platform_wallet_key_exchange_array_free(&array)
    }

    // MARK: - The manager's part

    private final class Recorded<T>: @unchecked Sendable {
        var values: [T] = []
    }

    @MainActor
    private func makeManager(handle: Handle) -> PlatformWalletManager {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletManager.makeForTesting(
            handle: handle,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
                dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok
            )
        )
    }

    /// Locking a wallet drops the wrapping key Rust holds for it, so a host
    /// that locks through the manager need not know of the key.
    @MainActor
    func testShouldForgetTheWrappingKeyOfALoadedWalletOnLock() async {
        let manager = makeManager(handle: 0x7FFF_FD41)
        let forgotten = Recorded<Handle>()
        manager.nativeForgetKeyExchangeWrappingKeyCall = { handle in
            forgotten.values.append(handle)
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        manager.lockWallet(walletId: walletId)
        XCTAssertEqual(forgotten.values, [], "a wallet that is not loaded holds no key here")

        manager.setWalletForTesting(
            ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId, manager: manager))
        manager.lockWallet(walletId: walletId)
        XCTAssertEqual(forgotten.values, [NULL_HANDLE])

        manager.removeAllWalletsForTesting()
        await manager.shutdown()
    }

    /// A sync holds its manager's admission while Rust runs and gives it back
    /// after, and is refused before it reaches Rust once a shutdown began.
    @MainActor
    func testShouldHoldTheManagersAdmissionForASync() async {
        await assertHoldsTheManagersAdmission(handle: 0x7FFF_FD42, "syncKeyExchanges") {
            _ = try await $0.syncKeyExchanges(secretStore: $1)
        }
    }

    @MainActor
    func testShouldHoldTheManagersAdmissionForAReadOfContactRequests() async {
        await assertHoldsTheManagersAdmission(
            handle: 0x7FFF_FD43, "syncKeyExchangeContactRequests"
        ) {
            _ = try await $0.syncKeyExchangeContactRequests(secretStore: $1)
        }
    }

    /// It stores what it reads, so a manager that shuts down waits for it.
    @MainActor
    func testShouldHoldTheManagersAdmissionForAReadOfPublicContactRequests() async {
        await assertHoldsTheManagersAdmission(handle: 0x7FFF_FD46, "syncContactRequestsReporting") { wallet, _ in
            _ = try await wallet.syncContactRequestsReporting()
        }
    }

    /// The route is asked for a contact and for none.
    @MainActor
    func testShouldHoldTheManagersAdmissionForARoute() async {
        for (handle, contactId) in [
            (Handle(0x7FFF_FD44), Data(repeating: 0x42, count: 32)), (0x7FFF_FD45, nil),
        ] as [(Handle, Data?)] {
            let identityId = walletId
            await assertHoldsTheManagersAdmission(handle: handle, "contactRequestRoute") { wallet, _ in
                _ = try await wallet.contactRequestRoute(identityId: identityId, contactId: contactId)
            }
        }
    }

    /// Showing a code records it, and the read of the requests from one waits for
    /// the shielded store: a manager that shuts down waits for both.
    @MainActor
    func testShouldHoldTheManagersAdmissionForContactCodes() async {
        let identityId = walletId
        await assertHoldsTheManagersAdmission(handle: 0x7FFF_FD49, "showContactCode") { wallet, _ in
            _ = try await wallet.showContactCode(ownerIdentityId: identityId, username: "alice")
        }
        // The text of the same code alone
        await assertHoldsTheManagersAdmission(handle: 0x7FFF_FD4D, "showContactCode") { wallet, _ in
            _ = try await wallet.buildAutoAcceptQR(ownerIdentityId: identityId, username: "alice")
        }
        await assertHoldsTheManagersAdmission(handle: 0x7FFF_FD4A, "contactRequestsFromCode") { wallet, _ in
            _ = try await wallet.contactRequestsFromCode(identityId: identityId)
        }
    }

    func testShouldRefuseAContactCodeForAnIdThatIsNot32Bytes() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        let (id, short) = (walletId, Data(repeating: 1, count: 31))
        for call in [
            { _ = try await wallet.showContactCode(ownerIdentityId: short, username: "alice") },
            { _ = try await wallet.showContactCode(ownerIdentityId: id, username: "ali\0ce") },
            { _ = try await wallet.buildAutoAcceptQR(ownerIdentityId: short, username: "alice") },
            { _ = try await wallet.buildAutoAcceptQR(ownerIdentityId: id, username: "ali\0ce") },
            { _ = try await wallet.contactRequestsFromCode(identityId: short) },
        ] as [() async throws -> Void] {
            do {
                try await call()
                XCTFail("a bad argument reached Rust")
            } catch {
                guard case PlatformWalletError.invalidParameter = error else { return XCTFail("\(error)") }
            }
        }
    }

    func testShouldRefuseARouteForAnIdThatIsNot32Bytes() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        let short = Data(repeating: 1, count: 31)
        for (identityId, contactId) in [(short, walletId), (walletId, short)] {
            do {
                _ = try await wallet.contactRequestRoute(identityId: identityId, contactId: contactId)
                XCTFail("a short id reached Rust")
            } catch {
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("\(error)")
                }
            }
        }
    }

    /// Rust knows neither manager: what matters is that both calls reach it,
    /// admitted, and that its refusal says nothing was sent.
    @MainActor
    func testShouldReportThatARefusedSendOrAcceptSentNothing() async throws {
        let request = ContactRequest(handle: try makeRequest())
        let (walletId, contactId) = (self.walletId, Data(repeating: 0x42, count: 32))
        try await assertPaidCall(handle: 0x7FFF_FD46, "sendKeyExchangeContactRequest") { manager, store in
            _ = try await manager.sendKeyExchangeContactRequest(
                walletId: walletId, resolver: MnemonicResolver(), secretStore: store,
                senderIdentityId: walletId, recipientIdentityId: contactId,
                intent: .rotation, accountLabel: "Main")
        }
        let code = contactCode(type: 0x80)
        try await assertPaidCall(
            handle: 0x7FFF_FD4B, "sendKeyExchangeContactRequestFromCode"
        ) { manager, store in
            _ = try await manager.sendKeyExchangeContactRequest(
                walletId: walletId, resolver: MnemonicResolver(), secretStore: store,
                senderIdentityId: walletId, recipientIdentityId: contactId, contactCode: code)
        }
        try await assertPaidCall(
            handle: 0x7FFF_FD47, "acceptContactRequestThroughKeyExchange"
        ) { manager, store in
            _ = try await manager.acceptContactRequestThroughKeyExchange(
                walletId: walletId, resolver: MnemonicResolver(), secretStore: store, request: request)
        }
    }

    /// The C string ends at the NUL, so the contact would get the text before it
    /// in a request that is paid for.
    @MainActor
    func testShouldRefuseAnAccountLabelWithANULBeforeAnythingIsPaid() async {
        let manager = makeManager(handle: 0x7FFF_FD48)
        let admitted = Recorded<String>()
        manager.nativeOpAdmissionObserver = { admitted.values.append($0) }
        do {
            _ = try await manager.sendKeyExchangeContactRequest(
                walletId: walletId, resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(storage: ScriptedWrappingKeyStorage()),
                senderIdentityId: walletId, recipientIdentityId: walletId,
                intent: .first, accountLabel: "Main\0account")
            XCTFail("the label was cut")
        } catch {
            guard case PlatformWalletError.invalidParameter(let message, _) = error else {
                return XCTFail("\(error)")
            }
            XCTAssertTrue(message.contains("accountLabel"), message)
        }
        XCTAssertEqual(admitted.values, [], "Rust was asked")
        await manager.shutdown()
    }

    /// The same for a scanned code: another text than the scanned one would be read.
    @MainActor
    func testShouldRefuseAContactCodeWithANULBeforeAnythingIsPaid() async {
        let manager = makeManager(handle: 0x7FFF_FD4C)
        let admitted = Recorded<String>()
        manager.nativeOpAdmissionObserver = { admitted.values.append($0) }
        do {
            _ = try await manager.sendKeyExchangeContactRequest(
                walletId: walletId, resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(storage: ScriptedWrappingKeyStorage()),
                senderIdentityId: walletId, recipientIdentityId: walletId,
                contactCode: contactCode(type: 0x80) + "\0")
            XCTFail("the code was cut")
        } catch {
            guard case PlatformWalletError.invalidParameter = error else { return XCTFail("\(error)") }
        }
        XCTAssertEqual(admitted.values, [], "Rust was asked")
        await manager.shutdown()
    }

    @MainActor
    private func assertPaidCall(
        handle: Handle,
        _ operation: String,
        _ call: (PlatformWalletManager, KeyExchangeSecretStore) async throws -> Void
    ) async throws {
        let manager = makeManager(handle: handle)
        let admitted = Recorded<String>()
        manager.nativeOpAdmissionObserver = { admitted.values.append($0) }
        let storage = ScriptedWrappingKeyStorage()
        let store = KeyExchangeSecretStore(storage: storage)

        do {
            try await call(manager, store)
            XCTFail("Rust knows no such manager")
        } catch let error as PlatformWalletError {
            XCTAssertEqual(error.delivery, .notSent, "\(error)")
        }
        XCTAssertEqual(admitted.values, [operation])
        XCTAssertNoThrow(
            try manager.ensureSyncNativeOpAllowed("deleteWallet"), "the admission was not given back")

        await manager.shutdown()
        do {
            try await call(manager, store)
            XCTFail("a payment started after shutdown")
        } catch {
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertEqual(admitted.values, [operation], "a payment was admitted after shutdown")
        XCTAssertEqual(storage.readWalletIds, [], "the store was asked for a key")
    }

    func testShouldReportAPendingReadOfAnIdentityRustDoesNotKnow() {
        XCTAssertThrowsError(
            try ManagedIdentity(handle: NULL_HANDLE).isKeyExchangeRequestPending(contactId: walletId)
        ) { error in
            guard case PlatformWalletError.notFound = error else { return XCTFail("\(error)") }
        }
    }

    @MainActor
    private func assertHoldsTheManagersAdmission(
        handle: Handle,
        _ operation: String,
        _ call: (ManagedPlatformWallet, KeyExchangeSecretStore) async throws -> Void
    ) async {
        let manager = makeManager(handle: handle)
        let admitted = Recorded<String>()
        manager.nativeOpAdmissionObserver = { admitted.values.append($0) }
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId, manager: manager)
        let storage = ScriptedWrappingKeyStorage()
        let store = KeyExchangeSecretStore(storage: storage)

        do {
            try await call(wallet, store)
            XCTFail("Rust knows no such wallet handle")
        } catch {
            guard case PlatformWalletError.notFound = error else {
                return XCTFail("expected Rust's unknown handle, got \(error)")
            }
        }
        XCTAssertEqual(admitted.values, [operation])
        XCTAssertNoThrow(
            try manager.ensureSyncNativeOpAllowed("deleteWallet"), "the admission was not given back")

        await manager.shutdown()
        do {
            try await call(wallet, store)
            XCTFail("a sync ran after shutdown")
        } catch {
            guard case PlatformWalletError.invalidHandle = error else {
                return XCTFail("expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertEqual(admitted.values, [operation], "a sync was admitted after shutdown")
        XCTAssertEqual(storage.readWalletIds, [], "the store was asked for a key")
    }
}
