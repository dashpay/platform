import XCTest
import SwiftData
import DashSDKFFI
@testable import SwiftDashSDK

// MARK: - DashPay persister-bridge mapping
//
// These tests feed synthetic persister payloads — the same shapes the
// Rust `on_persist_contacts_fn` callback delivers — through
// `PlatformWalletPersistenceHandler` into an in-memory ModelContainer
// and assert the SwiftData effects. No network, no FFI handles: the
// seam under test is the Swift side of the persister bridge.

final class DashPayContactPersistenceTests: XCTestCase {

    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    // Fixed fixture ids.
    private let walletId = Data(repeating: 0xAA, count: 32)
    private let ownerId = Data(repeating: 0x01, count: 32)
    private let contactId = Data(repeating: 0x02, count: 32)
    private let otherSenderId = Data(repeating: 0x03, count: 32)

    override func setUpWithError() throws {
        try super.setUpWithError()
        container = try DashModelContainer.createInMemory()
        handler = PlatformWalletPersistenceHandler(
            modelContainer: container,
            network: .testnet
        )
        // The contact persister requires the owner identity row to
        // already exist (non-optional `owner` relationship + the
        // `networkRaw` read come off it) — mirror the production
        // ordering where identities apply before contacts.
        let context = ModelContext(container)
        let owner = PersistentIdentity(
            identityId: ownerId,
            isLocal: false,
            network: .testnet
        )
        context.insert(owner)
        try context.save()
    }

    override func tearDown() {
        handler = nil
        container = nil
        super.tearDown()
    }

    // MARK: Fixtures

    private func makeSnapshot(
        contactId: Data? = nil,
        isOutgoing: Bool,
        accountReference: UInt32 = 0,
        paymentChannelBroken: Bool = false,
        encryptedPublicKey: Data = Data(repeating: 0x11, count: 96),
        encryptedAccountLabel: Data? = nil,
        contactAcceptedAccounts: [UInt32] = []
    ) -> PlatformWalletPersistenceHandler.ContactRequestSnapshot {
        .init(
            ownerIdentityId: ownerId,
            contactIdentityId: contactId ?? self.contactId,
            isOutgoing: isOutgoing,
            senderKeyIndex: 2,
            recipientKeyIndex: 3,
            accountReference: accountReference,
            encryptedPublicKey: encryptedPublicKey,
            encryptedAccountLabel: encryptedAccountLabel,
            autoAcceptProof: nil,
            coreHeightCreatedAt: 1_234_567,
            createdAtMillis: 1_700_000_000_000,
            paymentChannelBroken: paymentChannelBroken,
            contactAlias: nil,
            contactNote: nil,
            contactHidden: false,
            contactAccountLabel: nil,
            contactAcceptedAccounts: contactAcceptedAccounts
        )
    }

    /// Apply one persister round the way the FFI does: bracketed by
    /// `beginChangeset` / `endChangeset(success: true)` so the writes
    /// land in the store atomically.
    private func applyContacts(
        upserts: [PlatformWalletPersistenceHandler.ContactRequestSnapshot] = [],
        removedSent: [PlatformWalletPersistenceHandler.ContactRequestRemovalSnapshot] = [],
        removedIncoming: [PlatformWalletPersistenceHandler.ContactRequestRemovalSnapshot] = [],
        ignored: [PlatformWalletPersistenceHandler.ContactIgnoredSenderSnapshot] = []
    ) {
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistContacts(
            walletId: walletId,
            upserts: upserts,
            removedSent: removedSent,
            removedIncoming: removedIncoming,
            ignored: ignored
        ))
        handler.endChangeset(walletId: walletId, success: true)
    }

    /// Read every contact-request row back through a fresh context so
    /// the assertions only see committed state.
    private func fetchContactRows() throws -> [PersistentDashpayContactRequest] {
        let context = ModelContext(container)
        return try context.fetch(
            FetchDescriptor<PersistentDashpayContactRequest>()
        )
    }

    private func fetchContactProfileRows() throws -> [PersistentDashpayContactProfile] {
        let context = ModelContext(container)
        return try context.fetch(
            FetchDescriptor<PersistentDashpayContactProfile>()
        )
    }

    /// Apply one identity persister round carrying only the given contact
    /// profiles for the fixture owner — the seam `upsertDashpayContactProfiles`
    /// runs under.
    @discardableResult
    private func applyContactProfiles(
        _ profiles: [PlatformWalletPersistenceHandler.ContactProfileSnapshot]
    ) -> Bool {
        // Bracket the round like the FFI does: `endChangeset` is the only
        // atomic `save()`, so a bare `persistIdentities` would stage the writes
        // without committing them.
        handler.beginChangeset(walletId: walletId)
        let success = handler.persistIdentities(
            walletId: walletId,
            upserts: [
                PlatformWalletPersistenceHandler.IdentityEntrySnapshot(
                    identityId: ownerId,
                    balance: 0,
                    revision: 0,
                    identityIndex: nil,
                    label: nil,
                    status: 0,
                    walletId: walletId,
                    dpnsNames: [],
                    dashpayProfile: nil,
                    contactProfiles: profiles
                )
            ],
            removed: []
        )
        return handler.endChangeset(walletId: walletId, success: success)
    }

    /// Insert the fixture wallet with one account so `loadWalletList`
    /// returns it, and attach the owner identity to it.
    private func insertRestorableWallet() throws {
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(wallet: wallet, accountType: 0, accountIndex: 0, accountTypeName: "standard")
        account.accountExtendedPubKeyBytes = Data(repeating: 0xEE, count: 78)
        context.insert(account)
        let owner = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentIdentity>()).first)
        owner.wallet = wallet
        try context.save()
    }

    // MARK: Payment addresses

    func testContactPaymentAddressesAreReplacedAndRemovedTogetherWithProfile() throws {
        let shielded = Data(repeating: 0x33, count: 43)
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Tips", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            corePaymentAddress: Data(repeating: 1, count: 21),
            platformPaymentAddress: Data(repeating: 2, count: 21),
            shieldedAddress: shielded, checkedAtMs: 1)]))
        let first = try XCTUnwrap(fetchContactProfileRows().first)
        XCTAssertEqual(first.shieldedAddress, shielded)
        XCTAssertEqual(first.corePaymentAddress, Data(repeating: 1, count: 21))
        XCTAssertEqual(first.platformPaymentAddress, Data(repeating: 2, count: 21))
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Tips", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            checkedAtMs: 2)]))
        let replaced = try XCTUnwrap(fetchContactProfileRows().first)
        XCTAssertNil(replaced.shieldedAddress)
        XCTAssertNil(replaced.corePaymentAddress)
        XCTAssertNil(replaced.platformPaymentAddress)
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentDashpayPaymentAddresses>()), 0)
    }

    func testContactProfileTombstoneRemovesItsPaymentAddresses() throws {
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Tips", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            shieldedAddress: Data(repeating: 3, count: 43), checkedAtMs: 1)]))
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentDashpayPaymentAddresses>()), 1)
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: false, displayName: nil, bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            checkedAtMs: 2)]))
        XCTAssertTrue(try fetchContactProfileRows().isEmpty)
        XCTAssertEqual(
            try ModelContext(container).fetchCount(FetchDescriptor<PersistentDashpayPaymentAddresses>()), 0)
    }

    /// The owner's profile addresses ride the identity snapshot. A later
    /// snapshot without a profile is "no update", so the profile row and its
    /// addresses stay.
    func testOwnedProfilePaymentAddressesPersistAndSurviveNoUpdateSnapshot() throws {
        func persist(_ profile: PlatformWalletPersistenceHandler.DashpayProfileSnapshot?) {
            handler.beginChangeset(walletId: walletId)
            let success = handler.persistIdentities(walletId: walletId, upserts: [.init(
                identityId: ownerId, balance: 0, revision: 0, identityIndex: nil, label: nil, status: 0,
                walletId: walletId, dpnsNames: [], dashpayProfile: profile, contactProfiles: [])],
                removed: [])
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: success))
        }
        persist(.init(displayName: "Tip recipient", bio: nil, publicMessage: nil, avatarUrl: nil,
            avatarHash: nil, avatarFingerprint: nil,
            corePaymentAddress: Data(repeating: 1, count: 21),
            shieldedAddress: Data(repeating: 3, count: 43)))
        persist(nil)

        let reader = ModelContext(container)
        let profile = try XCTUnwrap(reader.fetch(FetchDescriptor<PersistentDashpayProfile>()).first)
        XCTAssertEqual(profile.displayName, "Tip recipient")
        XCTAssertEqual(profile.corePaymentAddress, Data(repeating: 1, count: 21))
        XCTAssertNil(profile.platformPaymentAddress)
        XCTAssertEqual(profile.shieldedAddress, Data(repeating: 3, count: 43))
        XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentDashpayPaymentAddresses>()), 1)
    }

    func testContactProfilePaymentAddressesSurviveRestoreBuffer() throws {
        try insertRestorableWallet()
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Tips", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            platformPaymentAddress: Data(repeating: 2, count: 21),
            shieldedAddress: Data(repeating: 3, count: 43), checkedAtMs: 1)]))

        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let buffer = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(buffer)) }
        let identity = try XCTUnwrap(buffer[0].identities)[0]
        XCTAssertEqual(identity.contact_profiles_count, 1)
        let row = try XCTUnwrap(identity.contact_profiles)[0]
        XCTAssertFalse(row.core_payment_address_present)
        XCTAssertTrue(row.platform_payment_address_present)
        XCTAssertEqual(row.platform_payment_address_len, 21)
        XCTAssertEqual(
            Swift.withUnsafeBytes(of: row.platform_payment_address) { Data($0) },
            Data(repeating: 2, count: 21) + Data(count: 12))
        XCTAssertTrue(row.shielded_address_present)
        XCTAssertEqual(Swift.withUnsafeBytes(of: row.shielded_address) { Data($0) }, Data(repeating: 3, count: 43))
    }

    /// A post-quantum Platform address: type byte 2 (P2PQKH) and a 32-byte hash.
    private let postQuantumPlatformAddress = Data([2]) + Data(repeating: 0x5A, count: 32)

    /// A contact's post-quantum Platform address (33 bytes) is stored as is
    /// and handed back to Rust at its own length on restore.
    func testPostQuantumContactPlatformAddressSurvivesRestoreBufferAtItsLength() throws {
        try insertRestorableWallet()
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "PQ", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            platformPaymentAddress: postQuantumPlatformAddress, checkedAtMs: 1)]))
        XCTAssertEqual(try fetchContactProfileRows().first?.platformPaymentAddress, postQuantumPlatformAddress)

        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let buffer = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(buffer)) }
        let row = try XCTUnwrap(try XCTUnwrap(buffer[0].identities)[0].contact_profiles)[0]
        XCTAssertTrue(row.platform_payment_address_present)
        XCTAssertEqual(row.platform_payment_address_len, 33)
        XCTAssertEqual(
            platformPaymentAddressData(row.platform_payment_address, len: row.platform_payment_address_len),
            postQuantumPlatformAddress)
    }

    // MARK: The identity's own profile

    /// One identity round through the C callback, the way Rust sends it.
    private func persistOwner(success: Bool = true, _ configure: (inout IdentityEntryFFI) -> Void) throws {
        let callbacks = handler.makeCallbacks()
        defer { Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(callbacks.context!).release() }
        let identitiesFn = try XCTUnwrap(callbacks.on_persist_identities_fn)
        var entry = IdentityEntryFFI()
        entry.identity_id = Self.tuple32(ownerId)
        entry.wallet_id = Self.tuple32(walletId)
        entry.wallet_id_is_some = true
        configure(&entry)
        handler.beginChangeset(walletId: walletId)
        let rc = walletId.withUnsafeBytes { wid in
            withUnsafePointer(to: &entry) {
                identitiesFn(callbacks.context, wid.bindMemory(to: UInt8.self).baseAddress, $0, 1, nil, 0)
            }
        }
        XCTAssertEqual(rc, 0)
        XCTAssertEqual(handler.endChangeset(walletId: walletId, success: success), success)
    }

    /// Load the wallet list and hand its one identity to `body`, before the free callback.
    private func withRestoredOwner(_ body: (IdentityRestoreEntryFFI) throws -> Void) throws {
        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let buffer = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(buffer)) }
        try body(try XCTUnwrap(buffer[0].identities)[0])
    }

    /// dashpay/platform#8274: the own profile is handed back at the load with
    /// every stored field, its post-quantum Platform address at its length, and
    /// apart from a contact's profile.
    func testShouldHandTheOwnProfileBackWithEveryStoredField() throws {
        try insertRestorableWallet()
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Bob", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            corePaymentAddress: Data(repeating: 9, count: 21), checkedAtMs: 1)]))
        let core = Data(repeating: 1, count: 21)
        let shielded = Data(repeating: 3, count: 43)
        handler.beginChangeset(walletId: walletId)
        let success = handler.persistIdentities(walletId: walletId, upserts: [.init(
            identityId: ownerId, balance: 0, revision: 0, identityIndex: nil, label: nil, status: 0,
            walletId: walletId, dpnsNames: [],
            dashpayProfile: .init(displayName: "Alice", bio: "bio", publicMessage: "gm",
                avatarUrl: "https://x/a.png", avatarHash: Data(repeating: 5, count: 32),
                avatarFingerprint: Data(repeating: 6, count: 8), corePaymentAddress: core,
                platformPaymentAddress: postQuantumPlatformAddress, shieldedAddress: shielded),
            contactProfiles: [])], removed: [])
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: success))

        try withRestoredOwner { identity in
            let own = try XCTUnwrap(identity.dashpay_profile).pointee
            XCTAssertEqual(Swift.withUnsafeBytes(of: own.contact_id) { Data($0) }, ownerId)
            XCTAssertEqual(own.display_name.map { String(cString: $0) }, "Alice")
            XCTAssertEqual(own.bio.map { String(cString: $0) }, "bio")
            XCTAssertEqual(own.public_message.map { String(cString: $0) }, "gm")
            XCTAssertEqual(own.avatar_url.map { String(cString: $0) }, "https://x/a.png")
            XCTAssertTrue(own.avatar_hash_present)
            XCTAssertEqual(Swift.withUnsafeBytes(of: own.avatar_hash) { Data($0) }, Data(repeating: 5, count: 32))
            XCTAssertTrue(own.avatar_fingerprint_present)
            XCTAssertEqual(Swift.withUnsafeBytes(of: own.avatar_fingerprint) { Data($0) }, Data(repeating: 6, count: 8))
            XCTAssertTrue(own.core_payment_address_present)
            XCTAssertEqual(Swift.withUnsafeBytes(of: own.core_payment_address) { Data($0) }, core)
            XCTAssertTrue(own.platform_payment_address_present)
            XCTAssertEqual(
                platformPaymentAddressData(own.platform_payment_address, len: own.platform_payment_address_len),
                postQuantumPlatformAddress)
            XCTAssertTrue(own.shielded_address_present)
            XCTAssertEqual(Swift.withUnsafeBytes(of: own.shielded_address) { Data($0) }, shielded)

            XCTAssertEqual(identity.contact_profiles_count, 1)
            let contact = try XCTUnwrap(identity.contact_profiles)[0]
            XCTAssertEqual(contact.display_name.map { String(cString: $0) }, "Bob")
            XCTAssertEqual(
                Swift.withUnsafeBytes(of: contact.core_payment_address) { Data($0) }, Data(repeating: 9, count: 21))
        }
    }

    /// No row restores as unknown, a round without the profile keeps the row,
    /// and a removed profile takes its row and addresses along.
    func testShouldHandBackNoOwnProfileThatWasNeverReadOrWasRemoved() throws {
        try insertRestorableWallet()
        try persistOwner { _ in }
        try withRestoredOwner { XCTAssertNil($0.dashpay_profile) }

        try persistOwner {
            $0.dashpay_profile_present = true
            $0.dashpay_profile_core_payment_address_present = true
        }
        try persistOwner { _ in }
        try withRestoredOwner { identity in
            let own = try XCTUnwrap(identity.dashpay_profile).pointee
            XCTAssertNil(own.display_name)
            XCTAssertNil(own.bio)
            XCTAssertNil(own.avatar_url)
            XCTAssertNil(own.public_message)
            XCTAssertFalse(own.avatar_hash_present)
            XCTAssertFalse(own.avatar_fingerprint_present)
            XCTAssertTrue(own.core_payment_address_present)
            XCTAssertFalse(own.platform_payment_address_present)
            XCTAssertFalse(own.shielded_address_present)
        }

        try persistOwner { $0.dashpay_profile_removed = true }
        try withRestoredOwner { XCTAssertNil($0.dashpay_profile) }
        let reader = ModelContext(container)
        XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentDashpayProfile>()), 0)
        XCTAssertEqual(try reader.fetchCount(FetchDescriptor<PersistentDashpayPaymentAddresses>()), 0)

        // Published again after the removal.
        try persistOwner {
            $0.dashpay_profile_present = true
            $0.dashpay_profile_shielded_address_present = true
        }
        try withRestoredOwner { XCTAssertNotNil($0.dashpay_profile) }
    }

    /// A round that fails after it staged a removal leaves the profile and its
    /// addresses stored, and the next round applies.
    func testShouldKeepTheOwnProfileWhenTheRoundThatRemovesItFails() throws {
        try insertRestorableWallet()
        try persistOwner {
            $0.dashpay_profile_present = true
            $0.dashpay_profile_core_payment_address_present = true
        }

        try persistOwner(success: false) { $0.dashpay_profile_removed = true }
        try withRestoredOwner { identity in
            let own = try XCTUnwrap(identity.dashpay_profile).pointee
            XCTAssertTrue(own.core_payment_address_present)
        }

        try persistOwner { $0.dashpay_profile_removed = true }
        try withRestoredOwner { XCTAssertNil($0.dashpay_profile) }
    }

    /// A removal deletes the row beside the handler's own context, which must
    /// not go on writing to the deleted row: a profile published again is
    /// stored whole, and a later failed round rolls back cleanly.
    func testShouldStoreAProfilePublishedAgainAfterItsRowWasDeleted() throws {
        try insertRestorableWallet()
        for _ in 0..<2 {
            try persistOwner {
                $0.dashpay_profile_present = true
                $0.dashpay_profile_avatar_fingerprint_present = true
                $0.dashpay_profile_shielded_address_present = true
            }
            try persistOwner(success: false) { _ in }
            let reader = ModelContext(container)
            let profile = try XCTUnwrap(reader.fetch(FetchDescriptor<PersistentDashpayProfile>()).first)
            XCTAssertEqual(profile.avatarFingerprint, Data(count: 8))
            XCTAssertEqual(profile.shieldedAddress, Data(count: 43))

            try persistOwner { $0.dashpay_profile_removed = true }
            try persistOwner(success: false) { $0.dashpay_profile_removed = true }
            XCTAssertEqual(try ModelContext(container).fetchCount(FetchDescriptor<PersistentDashpayProfile>()), 0)
        }
    }

    /// Stored bytes that do not fit the restore buffer are handed back as no
    /// address, not cut to fit; the rest of the profile still restores.
    func testOversizedStoredPlatformAddressRestoresAsAbsent() throws {
        try insertRestorableWallet()
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Too long", bio: nil,
            publicMessage: nil, avatarUrl: nil, avatarHash: nil, avatarFingerprint: nil,
            platformPaymentAddress: Data(repeating: 2, count: 34),
            shieldedAddress: Data(repeating: 3, count: 43), checkedAtMs: 1)]))

        let (entries, _, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        let buffer = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(buffer)) }
        let row = try XCTUnwrap(try XCTUnwrap(buffer[0].identities)[0].contact_profiles)[0]
        XCTAssertFalse(row.platform_payment_address_present)
        XCTAssertEqual(row.platform_payment_address_len, 0)
        XCTAssertEqual(Swift.withUnsafeBytes(of: row.platform_payment_address) { Data($0) }, Data(count: 33))
        XCTAssertTrue(row.shielded_address_present)
    }

    /// The persist callback reads each Platform address at the length Rust
    /// sends with it: the owner's post-quantum one (33 bytes) and a
    /// contact's P2PKH one (21 bytes), ignoring the rest of the buffer.
    func testPersistCallbackReadsPlatformAddressesAtTheirLength() throws {
        let callbacks = handler.makeCallbacks()
        defer { Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(callbacks.context!).release() }
        let identitiesFn = try XCTUnwrap(callbacks.on_persist_identities_fn)

        let contactAddress = Data([0]) + Data(repeating: 0x21, count: 20)
        var contactRow = ContactProfileRowFFI()
        contactRow.contact_id = Self.tuple32(contactId)
        contactRow.is_present = true
        // Bytes past the length are not part of the address.
        XCTAssertEqual(
            copyPlatformPaymentAddress(contactAddress + Data(repeating: 0xEE, count: 12),
                                       into: &contactRow.platform_payment_address),
            33)
        contactRow.platform_payment_address_len = 21
        contactRow.platform_payment_address_present = true

        var entry = IdentityEntryFFI()
        entry.identity_id = Self.tuple32(ownerId)
        entry.wallet_id = Self.tuple32(walletId)
        entry.wallet_id_is_some = true
        entry.dashpay_profile_present = true
        entry.dashpay_profile_platform_payment_address_len = try XCTUnwrap(
            copyPlatformPaymentAddress(postQuantumPlatformAddress,
                                       into: &entry.dashpay_profile_platform_payment_address))
        entry.dashpay_profile_platform_payment_address_present = true

        handler.beginChangeset(walletId: walletId)
        let rc = walletId.withUnsafeBytes { wid in
            withUnsafePointer(to: &contactRow) { rowPtr in
                entry.contact_profiles = rowPtr
                entry.contact_profiles_count = 1
                return withUnsafePointer(to: &entry) { entryPtr in
                    identitiesFn(callbacks.context, wid.bindMemory(to: UInt8.self).baseAddress,
                                 entryPtr, 1, nil, 0)
                }
            }
        }
        XCTAssertEqual(rc, 0)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let reader = ModelContext(container)
        let profile = try XCTUnwrap(reader.fetch(FetchDescriptor<PersistentDashpayProfile>()).first)
        XCTAssertEqual(profile.platformPaymentAddress, postQuantumPlatformAddress)
        XCTAssertEqual(try fetchContactProfileRows().first?.platformPaymentAddress, contactAddress)
    }

    /// `DashPayProfile(ffi:)` takes the Platform address at its length, so a
    /// P2PKH address does not carry the buffer's zero padding.
    func testProfileFromFFIReadsThePlatformAddressAtItsLength() {
        for address in [Data([1]) + Data(repeating: 0x44, count: 20), postQuantumPlatformAddress] {
            var ffi = DashPayProfileFFI()
            ffi.platform_payment_address_len =
                copyPlatformPaymentAddress(address, into: &ffi.platform_payment_address) ?? 0
            ffi.platform_payment_address_is_some = true
            XCTAssertEqual(DashPayProfile(ffi: ffi).platformPaymentAddress, address)
        }
        XCTAssertNil(DashPayProfile(ffi: DashPayProfileFFI()).platformPaymentAddress)
    }

    func testPlatformAddressCopyRefusesBytesThatDoNotFit() {
        var buffer = DashPayProfileFFI().platform_payment_address
        XCTAssertNil(copyPlatformPaymentAddress(Data(), into: &buffer))
        XCTAssertNil(copyPlatformPaymentAddress(Data(repeating: 9, count: 34), into: &buffer))
        XCTAssertEqual(Swift.withUnsafeBytes(of: buffer) { Data($0) }, Data(count: 33))
    }

    func testPaymentAddressReadFailureRejectsProfilePersistenceRound() throws {
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet,
            modelFetcher: PaymentAddressReadFailure())
        let saved = applyContactProfiles([.init(contactIdentityId: contactId, isPresent: true,
            displayName: "Must roll back", bio: nil, publicMessage: nil, avatarUrl: nil,
            avatarHash: nil, avatarFingerprint: nil, shieldedAddress: Data(repeating: 3, count: 43),
            checkedAtMs: 1)])
        XCTAssertFalse(saved)
        XCTAssertTrue(try fetchContactProfileRows().isEmpty)
    }

    func testContactProfileReadFailureRollsBackTombstoneAddressesAndIdentityChanges() throws {
        let shielded = Data(repeating: 3, count: 43)
        XCTAssertTrue(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: true, displayName: "Keep profile",
            bio: nil, publicMessage: nil, avatarUrl: nil, avatarHash: nil,
            avatarFingerprint: nil, shieldedAddress: shielded, checkedAtMs: 1)]))
        let context = ModelContext(container)
        let owner = try XCTUnwrap(context.fetch(FetchDescriptor<PersistentIdentity>()).first)
        owner.balance = 321
        owner.revision = 5
        try context.save()

        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet,
            modelFetcher: ContactProfileReadFailure())
        XCTAssertFalse(applyContactProfiles([.init(
            contactIdentityId: contactId, isPresent: false, displayName: nil,
            bio: nil, publicMessage: nil, avatarUrl: nil, avatarHash: nil,
            avatarFingerprint: nil, checkedAtMs: 2)]))

        let restored = ModelContext(container)
        let profile = try XCTUnwrap(restored.fetch(
            FetchDescriptor<PersistentDashpayContactProfile>()).first)
        XCTAssertEqual(profile.displayName, "Keep profile")
        let addresses = try restored.fetch(FetchDescriptor<PersistentDashpayPaymentAddresses>())
        XCTAssertEqual(addresses.count, 1)
        XCTAssertEqual(addresses.first?.shieldedAddress, shielded)
        let restoredOwner = try XCTUnwrap(restored.fetch(FetchDescriptor<PersistentIdentity>()).first)
        XCTAssertEqual(restoredOwner.balance, 321)
        XCTAssertEqual(restoredOwner.revision, 5)
    }

    func testPaymentAddressReadFailureRejectsWalletRestore() throws {
        try insertRestorableWallet()
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet,
            modelFetcher: PaymentAddressReadFailure())
        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertTrue(errored)
        XCTAssertNil(entries)
        XCTAssertEqual(count, 0)
    }

    // MARK: Contact-profile tombstone delete

    /// A present profile upserts a row; a later `isPresent == false` tombstone
    /// for the same contact DELETEs it — so a contact who removed their on-chain
    /// DashPay profile can't leave a stale name/avatar behind.
    func testContactProfileTombstoneDeletesPersistedRow() throws {
        applyContactProfiles([
            .init(
                contactIdentityId: contactId,
                isPresent: true,
                displayName: "Carol",
                bio: nil,
                publicMessage: nil,
                avatarUrl: nil,
                avatarHash: nil,
                avatarFingerprint: nil,
                checkedAtMs: 111
            )
        ])
        var rows = try fetchContactProfileRows()
        XCTAssertEqual(rows.count, 1, "a present profile persists one row")
        XCTAssertEqual(rows.first?.displayName, "Carol")

        applyContactProfiles([
            .init(
                contactIdentityId: contactId,
                isPresent: false,
                displayName: nil,
                bio: nil,
                publicMessage: nil,
                avatarUrl: nil,
                avatarHash: nil,
                avatarFingerprint: nil,
                checkedAtMs: 222
            )
        ])
        rows = try fetchContactProfileRows()
        XCTAssertEqual(rows.count, 0, "a tombstone deletes the contact's stale profile row")
    }

    /// A tombstone for a contact that was never persisted is a clean no-op.
    func testContactProfileTombstoneForUnknownContactIsNoop() throws {
        applyContactProfiles([
            .init(
                contactIdentityId: contactId,
                isPresent: false,
                displayName: nil,
                bio: nil,
                publicMessage: nil,
                avatarUrl: nil,
                avatarHash: nil,
                avatarFingerprint: nil,
                checkedAtMs: 111
            )
        ])
        let rows = try fetchContactProfileRows()
        XCTAssertEqual(rows.count, 0, "deleting a never-persisted profile is a no-op")
    }

    // MARK: Upsert mapping

    func testUpsertInsertsRowWithAllFieldsMapped() throws {
        let key = Data((0..<96).map { UInt8($0) })
        let label = Data([0xDE, 0xAD, 0xBE, 0xEF])
        applyContacts(upserts: [
            makeSnapshot(
                isOutgoing: true,
                accountReference: 42,
                encryptedPublicKey: key,
                encryptedAccountLabel: label,
                contactAcceptedAccounts: [7, 42]
            )
        ])

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.ownerIdentityId, ownerId)
        XCTAssertEqual(row.contactIdentityId, contactId)
        XCTAssertTrue(row.isOutgoing)
        XCTAssertEqual(row.senderKeyIndex, 2)
        XCTAssertEqual(row.recipientKeyIndex, 3)
        XCTAssertEqual(row.accountReference, 42)
        XCTAssertEqual(row.encryptedPublicKey, key)
        XCTAssertEqual(row.encryptedAccountLabel, label)
        XCTAssertNil(row.autoAcceptProof)
        XCTAssertEqual(row.coreHeightCreatedAt, 1_234_567)
        XCTAssertEqual(row.createdAtMillis, 1_700_000_000_000)
        XCTAssertFalse(row.paymentChannelBroken)
        XCTAssertEqual(
            row.contactAcceptedAccounts, [7, 42],
            "DIP-15 accepted-account acceptances must round-trip through the persist path"
        )
        XCTAssertEqual(row.network, .testnet)
        XCTAssertEqual(row.owner.identityId, ownerId)
        XCTAssertNil(row.encryptedShieldedAddress)
        XCTAssertNil(row.contactShieldedAddress)
    }

    /// A contact request's `encryptedShieldedAddress` and the address the
    /// wallet read from it are stored as handed over, and a later round
    /// that carries neither clears them: the snapshot is authoritative.
    func testUpsertStoresTheShieldedAddressFieldsOfAContactRequest() throws {
        let encrypted = Data(repeating: 0x3C, count: 64)
        let address = Data((0..<43).map { UInt8($0) })
        var snapshot = makeSnapshot(isOutgoing: false)
        snapshot.encryptedShieldedAddress = encrypted
        snapshot.contactShieldedAddress = address
        applyContacts(upserts: [snapshot])

        var row = try XCTUnwrap(try fetchContactRows().first)
        XCTAssertEqual(row.encryptedShieldedAddress, encrypted)
        XCTAssertEqual(row.contactShieldedAddress, address)

        applyContacts(upserts: [makeSnapshot(isOutgoing: false)])
        row = try XCTUnwrap(try fetchContactRows().first)
        XCTAssertNil(row.encryptedShieldedAddress)
        XCTAssertNil(row.contactShieldedAddress)
    }

    /// G1c: `payment_channel_broken` is a property of the established
    /// relationship, so the Rust projection stamps it on BOTH direction
    /// rows of the pair — the UI must be able to disable "Send Dash"
    /// regardless of which direction row it happens to read.
    func testPaymentChannelBrokenLandsOnBothDirectionRows() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: true, paymentChannelBroken: true),
            makeSnapshot(isOutgoing: false, paymentChannelBroken: true),
        ])

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(Set(rows.map(\.isOutgoing)), [true, false])
        for row in rows {
            XCTAssertTrue(
                row.paymentChannelBroken,
                "broken-channel flag must land on the \(row.isOutgoing ? "outgoing" : "incoming") row too"
            )
        }
    }

    /// The `established` promotion re-uses the same
    /// `(network, owner, contact, direction)` unique key as the prior
    /// pending row — the upsert must refresh in place, not grow a
    /// duplicate, and a later flush can flip the broken flag on.
    func testReupsertPromotesPendingRowInPlaceWithoutDuplicate() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: false, paymentChannelBroken: false)
        ])
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: false, paymentChannelBroken: true)
        ])

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 1, "re-upsert of the same direction row must not duplicate")
        XCTAssertTrue(try XCTUnwrap(rows.first).paymentChannelBroken)
    }

    /// A contact upsert whose owner identity is not persisted fails the
    /// round instead of being skipped: the store declares the private
    /// contact request scan state, so an acknowledged round without the
    /// row would let the wallet store a read position past it. The callback
    /// reports the failure, the rolled-back round leaves nothing, and once
    /// the owner is persisted the same upsert (the next scan's) lands.
    func testUnknownOwnerIdentityFailsTheRound() throws {
        let unknownOwner = Data(repeating: 0x77, count: 32)
        var snapshot = makeSnapshot(isOutgoing: false)
        snapshot = .init(
            ownerIdentityId: unknownOwner,
            contactIdentityId: snapshot.contactIdentityId,
            isOutgoing: snapshot.isOutgoing,
            senderKeyIndex: snapshot.senderKeyIndex,
            recipientKeyIndex: snapshot.recipientKeyIndex,
            accountReference: snapshot.accountReference,
            encryptedPublicKey: snapshot.encryptedPublicKey,
            encryptedAccountLabel: snapshot.encryptedAccountLabel,
            autoAcceptProof: snapshot.autoAcceptProof,
            coreHeightCreatedAt: snapshot.coreHeightCreatedAt,
            createdAtMillis: snapshot.createdAtMillis,
            paymentChannelBroken: snapshot.paymentChannelBroken,
            contactAlias: snapshot.contactAlias,
            contactNote: snapshot.contactNote,
            contactHidden: snapshot.contactHidden,
            contactAccountLabel: snapshot.contactAccountLabel,
            contactAcceptedAccounts: snapshot.contactAcceptedAccounts
        )
        handler.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(try handler.persistContacts(
            walletId: walletId, upserts: [snapshot], removedSent: [], removedIncoming: [], ignored: []))
        // The callback's failure makes Rust end the round unsuccessfully.
        handler.endChangeset(walletId: walletId, success: false)
        XCTAssertEqual(try fetchContactRows().count, 0)

        // The callback shim reports it as a failed callback.
        let callbacks = handler.makeCallbacks()
        defer { Unmanaged<PlatformWalletPersistenceHandler>.fromOpaque(callbacks.context!).release() }
        let contactsFn = try XCTUnwrap(callbacks.on_persist_contacts_fn)
        var row = ContactRequestFFI()
        row.owner_id = Self.tuple32(unknownOwner)
        row.contact_id = Self.tuple32(contactId)
        let rc = walletId.withUnsafeBytes { wid in
            withUnsafePointer(to: &row) { rowPtr in
                contactsFn(callbacks.context, wid.bindMemory(to: UInt8.self).baseAddress,
                           rowPtr, 1, nil, 0, nil, 0, nil, 0)
            }
        }
        XCTAssertNotEqual(rc, 0)

        // A later scan, once the owner identity is persisted, stores it.
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: unknownOwner, isLocal: false, network: .testnet))
        try context.save()
        applyContacts(upserts: [snapshot])
        XCTAssertEqual(try fetchContactRows().map(\.ownerIdentityId), [unknownOwner])
    }

    /// An ignore whose owner identity is not persisted fails the round too.
    func testIgnoreForAnUnknownOwnerFailsTheRound() throws {
        handler.beginChangeset(walletId: walletId)
        XCTAssertThrowsError(try handler.persistContacts(
            walletId: walletId, upserts: [], removedSent: [], removedIncoming: [],
            ignored: [.init(
                ownerIdentityId: Data(repeating: 0x77, count: 32),
                senderIdentityId: otherSenderId,
                isIgnored: true)]))
        handler.endChangeset(walletId: walletId, success: false)
        XCTAssertEqual(try fetchIgnoredRows().count, 0)
    }

    // MARK: Ignored senders (per-sender mute, local-only)

    /// Ignore is **per-sender** — bare sender id, no accountReference. ALL
    /// of the ignored sender's incoming rows go (including a rotated,
    /// bumped-accountReference one), while a DIFFERENT sender's rows are
    /// never touched. (This is the deliberate semantic change from the old
    /// per-(sender, accountReference) reject.)
    func testIgnoreDeletesAllIncomingRowsFromTheSender() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: false, accountReference: 7),
            makeSnapshot(contactId: otherSenderId, isOutgoing: false, accountReference: 9),
        ])
        XCTAssertEqual(try fetchContactRows().count, 2)

        // Ignore the sender — its incoming row(s) go regardless of
        // accountReference; the OTHER sender's row stays. A durable
        // PersistentDashpayIgnoredSender row is written.
        applyContacts(ignored: [
            .init(ownerIdentityId: ownerId, senderIdentityId: contactId, isIgnored: true)
        ])
        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(try XCTUnwrap(rows.first).contactIdentityId, otherSenderId)
        XCTAssertEqual(try XCTUnwrap(rows.first).accountReference, 9)

        // The durable ignored-sender row exists for the ignored sender only.
        let ignoredRows = try fetchIgnoredRows()
        XCTAssertEqual(ignoredRows.count, 1)
        XCTAssertEqual(try XCTUnwrap(ignoredRows.first).ignoredSenderId, contactId)
    }

    /// Ignore only suppresses the *incoming* direction — an outgoing
    /// request the owner sent to the same identity is unrelated state and
    /// must survive.
    func testIgnoreLeavesOutgoingRowIntact() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: true, accountReference: 7),
            makeSnapshot(isOutgoing: false, accountReference: 7),
        ])

        applyContacts(ignored: [
            .init(ownerIdentityId: ownerId, senderIdentityId: contactId, isIgnored: true)
        ])

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertTrue(
            try XCTUnwrap(rows.first).isOutgoing,
            "ignore must delete the incoming row only"
        )
    }

    /// Un-ignore (an `ignored` row with `isIgnored == false`) deletes the
    /// durable ignored-sender row so the sender resurfaces on the next
    /// sweep.
    func testUnignoreDeletesTheIgnoredSenderRow() throws {
        applyContacts(ignored: [
            .init(ownerIdentityId: ownerId, senderIdentityId: contactId, isIgnored: true)
        ])
        XCTAssertEqual(try fetchIgnoredRows().count, 1)

        applyContacts(ignored: [
            .init(ownerIdentityId: ownerId, senderIdentityId: contactId, isIgnored: false)
        ])
        XCTAssertEqual(
            try fetchIgnoredRows().count, 0,
            "un-ignore must delete the durable ignored-sender row"
        )
    }

    /// Read every ignored-sender row back through a fresh context.
    private func fetchIgnoredRows() throws -> [PersistentDashpayIgnoredSender] {
        let context = ModelContext(container)
        return try context.fetch(
            FetchDescriptor<PersistentDashpayIgnoredSender>()
        )
    }

    // MARK: Removal tombstones

    /// `removed_sent` / `removed_incoming` arrive in separate FFI
    /// arrays and each must delete only its own direction row.
    func testRemovalTombstonesAreDirectionScoped() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: true),
            makeSnapshot(isOutgoing: false),
        ])

        applyContacts(removedSent: [
            .init(ownerIdentityId: ownerId, contactIdentityId: contactId)
        ])
        var rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertFalse(try XCTUnwrap(rows.first).isOutgoing)

        applyContacts(removedIncoming: [
            .init(ownerIdentityId: ownerId, contactIdentityId: contactId)
        ])
        rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 0)
    }

    // MARK: Full 10-arg C callback round-trip

    /// Drives the *real* `on_persist_contacts_fn` C trampoline (the
    /// 10-argument callback the Rust persister invokes) with synthetic
    /// `ContactRequestFFI` / `ContactIgnoredSenderFFI` payloads —
    /// pinning the FFI-struct marshalling layer (32-byte tuple copies,
    /// heap byte-buffer copies, `payment_channel_broken` projection)
    /// on top of the snapshot path the other tests exercise.
    func testPersistContactsCallbackMarshalsTenArgPayload() throws {
        let callbacks = handler.makeCallbacks()
        let beginFn = try XCTUnwrap(callbacks.on_changeset_begin_fn)
        let contactsFn = try XCTUnwrap(callbacks.on_persist_contacts_fn)
        let endFn = try XCTUnwrap(callbacks.on_changeset_end_fn)

        let encryptedKey = Data((0..<96).map { UInt8($0 ^ 0x5A) })
        let label = Data([0x01, 0x02, 0x03])
        let accepted: [UInt32] = [7, 42]
        let encryptedShielded = [UInt8](repeating: 0x3C, count: 64)
        let shieldedAddress = Data((0..<43).map { UInt8($0 &+ 1) })

        walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) in
            guard let wid = widRaw.bindMemory(to: UInt8.self).baseAddress else {
                XCTFail("wallet-id buffer must bind")
                return
            }
            _ = beginFn(callbacks.context, wid)

            encryptedKey.withUnsafeBytes { (keyRaw: UnsafeRawBufferPointer) in
                label.withUnsafeBytes { (labelRaw: UnsafeRawBufferPointer) in
                    // Keep the accepted-accounts buffer alive for the whole
                    // call — Rust owns it in production, but here the test
                    // owns it and must outlive `contactsFn`.
                    accepted.withUnsafeBufferPointer { acceptedPtr in
                    let keyPtr = keyRaw.bindMemory(to: UInt8.self).baseAddress
                    let labelPtr = labelRaw.bindMemory(to: UInt8.self).baseAddress

                    var outgoing = ContactRequestFFI()
                    outgoing.owner_id = Self.tuple32(ownerId)
                    outgoing.contact_id = Self.tuple32(contactId)
                    outgoing.is_outgoing = true
                    outgoing.sender_key_index = 5
                    outgoing.recipient_key_index = 6
                    outgoing.account_reference = 11
                    outgoing.encrypted_public_key = keyPtr
                    outgoing.encrypted_public_key_len = UInt(encryptedKey.count)
                    outgoing.encrypted_account_label = labelPtr
                    outgoing.encrypted_account_label_len = UInt(label.count)
                    outgoing.core_height_created_at = 99
                    outgoing.created_at = 1_700_000_000_123
                    outgoing.payment_channel_broken = true
                    outgoing.accepted_accounts = acceptedPtr.baseAddress
                    outgoing.accepted_accounts_len = UInt(accepted.count)
                    // Relationship-level: Rust replicates the outbound-account
                    // marker onto both established rows.
                    outgoing.has_external_account_reference = true
                    outgoing.external_account_reference = 11

                    var incoming = outgoing
                    incoming.is_outgoing = false
                    incoming.encrypted_account_label = nil
                    incoming.encrypted_account_label_len = 0
                    // A null/0 accepted-accounts pointer must map to an
                    // empty array (not a crash).
                    incoming.accepted_accounts = nil
                    incoming.accepted_accounts_len = 0
                    // The incoming row carries the request's encrypted
                    // shielded address and the address the wallet read.
                    incoming.has_contact_shielded_address = true
                    withUnsafeMutableBytes(of: &incoming.contact_shielded_address) {
                        $0.copyBytes(from: shieldedAddress)
                    }

                    encryptedShielded.withUnsafeBufferPointer { shieldedPtr in
                    incoming.encrypted_shielded_address = shieldedPtr.baseAddress
                    incoming.encrypted_shielded_address_len = UInt(encryptedShielded.count)

                    let rows = [outgoing, incoming]
                    rows.withUnsafeBufferPointer { rowsPtr in
                        let rc = contactsFn(
                            callbacks.context,
                            wid,
                            rowsPtr.baseAddress,
                            UInt(rows.count),
                            nil, 0,
                            nil, 0,
                            nil, 0
                        )
                        XCTAssertEqual(rc, 0)
                    }
                    }
                    }
                }
            }

            _ = endFn(callbacks.context, wid, true)
        }

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 2)
        for row in rows {
            XCTAssertEqual(row.ownerIdentityId, ownerId)
            XCTAssertEqual(row.contactIdentityId, contactId)
            XCTAssertEqual(row.senderKeyIndex, 5)
            XCTAssertEqual(row.recipientKeyIndex, 6)
            XCTAssertEqual(row.accountReference, 11)
            XCTAssertEqual(row.encryptedPublicKey, encryptedKey)
            XCTAssertEqual(row.coreHeightCreatedAt, 99)
            XCTAssertEqual(row.createdAtMillis, 1_700_000_000_123)
            XCTAssertTrue(row.paymentChannelBroken)
            XCTAssertEqual(
                row.externalAccountReference, 11,
                "the flagged outbound-account marker must be stored on both rows"
            )
        }
        let outgoingRow = try XCTUnwrap(rows.first(where: \.isOutgoing))
        let incomingRow = try XCTUnwrap(rows.first(where: { !$0.isOutgoing }))
        XCTAssertEqual(outgoingRow.encryptedAccountLabel, label)
        XCTAssertNil(
            incomingRow.encryptedAccountLabel,
            "null label pointer must map to nil, not empty Data"
        )
        XCTAssertEqual(
            outgoingRow.contactAcceptedAccounts, [7, 42],
            "non-null accepted-accounts pointer must marshal into an owned [UInt32]"
        )
        XCTAssertEqual(
            incomingRow.contactAcceptedAccounts, [],
            "null/0 accepted-accounts pointer must map to an empty array"
        )
        XCTAssertEqual(incomingRow.encryptedShieldedAddress, Data(encryptedShielded))
        XCTAssertEqual(incomingRow.contactShieldedAddress, shieldedAddress)
        XCTAssertNil(
            outgoingRow.encryptedShieldedAddress,
            "null encrypted-shielded-address pointer must map to nil"
        )
        XCTAssertNil(
            outgoingRow.contactShieldedAddress,
            "a row without the flag must not store the zeroed address bytes"
        )

        // Ignore leg of the same callback: ignore the sender (drop the
        // incoming row + write the durable ignored-sender row) through the
        // C signature too.
        walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) in
            guard let wid = widRaw.bindMemory(to: UInt8.self).baseAddress else {
                XCTFail("wallet-id buffer must bind")
                return
            }
            _ = beginFn(callbacks.context, wid)
            var ignore = ContactIgnoredSenderFFI()
            ignore.owner_id = Self.tuple32(ownerId)
            ignore.sender_id = Self.tuple32(contactId)
            ignore.is_ignored = true
            withUnsafePointer(to: &ignore) { ignPtr in
                let rc = contactsFn(
                    callbacks.context,
                    wid,
                    nil, 0,
                    nil, 0,
                    nil, 0,
                    ignPtr, 1
                )
                XCTAssertEqual(rc, 0)
            }
            _ = endFn(callbacks.context, wid, true)
        }

        let afterIgnore = try fetchContactRows()
        XCTAssertEqual(afterIgnore.count, 1)
        XCTAssertTrue(try XCTUnwrap(afterIgnore.first).isOutgoing)
    }

    // MARK: accepted_accounts round-trip (F11)

    /// An established contact's DIP-15 `accepted_accounts` must survive
    /// the persist path — the FFI carries them as a `(u32*, len)` pair
    /// replicated onto both direction rows, and the handler stores them
    /// on `contactAcceptedAccounts`. Against the unfixed handler (which
    /// ignored the field) the persisted rows come back empty.
    func testPersistPreservesAcceptedAccounts() throws {
        applyContacts(upserts: [
            makeSnapshot(isOutgoing: true, contactAcceptedAccounts: [7, 42]),
            makeSnapshot(isOutgoing: false, contactAcceptedAccounts: [7, 42]),
        ])

        let rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 2)
        for row in rows {
            XCTAssertEqual(
                row.contactAcceptedAccounts, [7, 42],
                "both direction rows must carry the relationship's accepted accounts"
            )
        }
    }

    /// The full relaunch restore: persist an established contact with
    /// `accepted_accounts = [7, 42]`, then drive `loadWalletList()` (the
    /// FFI load path the app runs on cold start) and assert the rebuilt
    /// `ContactRequestFFI` rows carry them back. Against the unfixed
    /// restore path (which rebuilt rows via `EstablishedContact::new`
    /// and never set `accepted_accounts`) the rebuilt rows come back
    /// empty, silently resetting the value every launch.
    func testRestoreRebuildsAcceptedAccounts() throws {
        // A restorable wallet needs at least one account carrying a
        // non-empty extended pubkey, plus the owner identity linked to
        // the wallet so `loadWalletList` walks its contact rows.
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet,
            accountType: 0,
            accountIndex: 0,
            accountTypeName: "standard"
        )
        account.accountExtendedPubKeyBytes = Data(repeating: 0xEE, count: 78)
        context.insert(account)
        let target = ownerId
        let ownerDescriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == target }
        )
        let owner = try XCTUnwrap(try context.fetch(ownerDescriptor).first)
        owner.wallet = wallet
        try context.save()

        // Persist an established contact carrying the accepted accounts.
        // Each direction carries its own `encryptedShieldedAddress`; only
        // the incoming row carries the address the wallet read from it.
        let outgoingEncrypted = Data(repeating: 0xA1, count: 64)
        let incomingEncrypted = Data(repeating: 0xB2, count: 64)
        let contactAddress = Data((0..<43).map { UInt8($0 + 1) })
        var outgoingSnapshot = makeSnapshot(isOutgoing: true, contactAcceptedAccounts: [7, 42])
        outgoingSnapshot.encryptedShieldedAddress = outgoingEncrypted
        var incomingSnapshot = makeSnapshot(isOutgoing: false, contactAcceptedAccounts: [7, 42])
        incomingSnapshot.encryptedShieldedAddress = incomingEncrypted
        incomingSnapshot.contactShieldedAddress = contactAddress
        applyContacts(upserts: [outgoingSnapshot, incomingSnapshot])

        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }

        var seen: [[UInt32]] = []
        let walletEntry = entriesPtr[0]
        XCTAssertGreaterThan(walletEntry.identities_count, 0)
        for iIdx in 0..<Int(walletEntry.identities_count) {
            let identity = walletEntry.identities![iIdx]
            for cIdx in 0..<Int(identity.contacts_count) {
                let contact = identity.contacts![cIdx]
                let encrypted = contact.encrypted_shielded_address.map {
                    Data(bytes: $0, count: Int(contact.encrypted_shielded_address_len))
                }
                let address = withUnsafeBytes(of: contact.contact_shielded_address) { Data($0) }
                if contact.is_outgoing {
                    XCTAssertEqual(encrypted, outgoingEncrypted)
                    XCTAssertFalse(contact.has_contact_shielded_address)
                } else {
                    XCTAssertEqual(encrypted, incomingEncrypted)
                    XCTAssertTrue(contact.has_contact_shielded_address)
                    XCTAssertEqual(address, contactAddress)
                }
                if let acceptedPtr = contact.accepted_accounts,
                   contact.accepted_accounts_len > 0 {
                    seen.append(Array(
                        UnsafeBufferPointer(
                            start: acceptedPtr,
                            count: Int(contact.accepted_accounts_len)
                        )
                    ))
                } else {
                    seen.append([])
                }
            }
        }

        XCTAssertEqual(seen.count, 2, "both direction rows must be rebuilt")
        for accepted in seen {
            XCTAssertEqual(
                accepted, [7, 42],
                "restore must rebuild accepted_accounts, not reset them to empty"
            )
        }
    }

    // MARK: Outbound-account marker

    /// `EstablishedContact::external_account_reference` arrives on both rows
    /// of an established contact and on no pending row. It is stored as
    /// handed over, a marker of zero included, and a later round that
    /// carries none clears it: the snapshot is authoritative.
    func testUpsertStoresTheOutboundAccountMarkerOfAnEstablishedContact() throws {
        var outgoing = makeSnapshot(isOutgoing: true, accountReference: 5)
        outgoing.externalAccountReference = 0
        var incoming = makeSnapshot(isOutgoing: false, accountReference: 9)
        incoming.externalAccountReference = 0
        let pending = makeSnapshot(contactId: otherSenderId, isOutgoing: false)
        applyContacts(upserts: [outgoing, incoming, pending])

        var rows = try fetchContactRows()
        XCTAssertEqual(rows.count, 3)
        for row in rows where row.contactIdentityId == contactId {
            XCTAssertEqual(
                row.externalAccountReference, 0,
                "a marker of zero is a marker, not its absence"
            )
        }
        let pendingRow = try XCTUnwrap(rows.first { $0.contactIdentityId == otherSenderId })
        XCTAssertNil(pendingRow.externalAccountReference)

        applyContacts(upserts: [
            makeSnapshot(isOutgoing: true, accountReference: 5),
            makeSnapshot(isOutgoing: false, accountReference: 9),
        ])
        rows = try fetchContactRows()
        for row in rows {
            XCTAssertNil(
                row.externalAccountReference,
                "a round without the marker must clear the stored one"
            )
        }
    }

    /// The stored marker is handed back on both rows of the contact when the
    /// wallet list is loaded from a store that was closed and opened again,
    /// so the Rust wallet keeps the contact's outbound account instead of
    /// rebuilding it on every launch. A contact stored without a marker is
    /// handed back without one.
    func testRestoreHandsBackTheOutboundAccountMarkerAfterTheStoreIsReopened() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("wallet.store")
        let marker: UInt32 = 0x0ABC_DEF1

        try autoreleasepool {
            let container = try DashModelContainer.create(url: url)
            let handler = PlatformWalletPersistenceHandler(
                modelContainer: container,
                network: .testnet
            )
            let context = ModelContext(container)
            let wallet = PersistentWallet(walletId: walletId, network: .testnet)
            context.insert(wallet)
            let account = PersistentAccount(
                wallet: wallet,
                accountType: 0,
                accountIndex: 0,
                accountTypeName: "standard"
            )
            account.accountExtendedPubKeyBytes = Data(repeating: 0xEE, count: 78)
            context.insert(account)
            let owner = PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet)
            owner.wallet = wallet
            context.insert(owner)
            try context.save()

            var outgoing = makeSnapshot(isOutgoing: true, accountReference: 5)
            outgoing.externalAccountReference = marker
            var incoming = makeSnapshot(isOutgoing: false, accountReference: marker)
            incoming.externalAccountReference = marker
            handler.beginChangeset(walletId: walletId)
            try handler.persistContacts(
                walletId: walletId,
                upserts: [
                    outgoing,
                    incoming,
                    makeSnapshot(contactId: otherSenderId, isOutgoing: true),
                    makeSnapshot(contactId: otherSenderId, isOutgoing: false),
                ],
                removedSent: [],
                removedIncoming: [],
                ignored: []
            )
            XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        }

        let reopened = try DashModelContainer.create(url: url)
        let handler = PlatformWalletPersistenceHandler(modelContainer: reopened, network: .testnet)
        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }

        var marked = 0
        var unmarked = 0
        let walletEntry = entriesPtr[0]
        for iIdx in 0..<Int(walletEntry.identities_count) {
            let identity = walletEntry.identities![iIdx]
            for cIdx in 0..<Int(identity.contacts_count) {
                let contact = identity.contacts![cIdx]
                let rowContactId = withUnsafeBytes(of: contact.contact_id) { Data($0) }
                if rowContactId == contactId {
                    XCTAssertTrue(contact.has_external_account_reference)
                    XCTAssertEqual(contact.external_account_reference, marker)
                    marked += 1
                } else {
                    XCTAssertFalse(
                        contact.has_external_account_reference,
                        "a contact stored without a marker must be handed back without one"
                    )
                    unmarked += 1
                }
            }
        }
        XCTAssertEqual(marked, 2, "both direction rows must carry the marker")
        XCTAssertEqual(unmarked, 2)
    }

    /// Copy a 32-byte `Data` into the C fixed-array tuple shape the
    /// FFI structs use for ids.
    private static func tuple32(_ data: Data) -> FFIByteTuple32 {
        precondition(data.count == 32)
        var tuple: FFIByteTuple32 = (
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        )
        withUnsafeMutableBytes(of: &tuple) { $0.copyBytes(from: data) }
        return tuple
    }
}

// MARK: - DashPay payment-history persistence

final class DashPayPaymentPersistenceTests: XCTestCase {

    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    private let ownerId = Data(repeating: 0x01, count: 32)
    private let secondOwnerId = Data(repeating: 0x04, count: 32)
    private let counterpartyId = Data(repeating: 0x02, count: 32)
    private let txid = "f0e1d2c3b4a5968778695a4b3c2d1e0f00112233445566778899aabbccddeeff"

    override func setUpWithError() throws {
        try super.setUpWithError()
        container = try DashModelContainer.createInMemory()
        handler = PlatformWalletPersistenceHandler(
            modelContainer: container,
            network: .testnet
        )
        let context = ModelContext(container)
        context.insert(
            PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet)
        )
        context.insert(
            PersistentIdentity(identityId: secondOwnerId, isLocal: false, network: .testnet)
        )
        try context.save()
    }

    override func tearDown() {
        handler = nil
        container = nil
        super.tearDown()
    }

    private func fetchPaymentRows() throws -> [PersistentDashpayPayment] {
        let context = ModelContext(container)
        return try context.fetch(FetchDescriptor<PersistentDashpayPayment>())
    }

    private func makePayment(
        status: DashPayPaymentStatus = .pending,
        direction: DashPayPaymentDirection = .sent,
        memo: String? = nil
    ) -> DashPayPayment {
        DashPayPayment(
            counterpartyId: counterpartyId,
            amountDuffs: 250_000,
            direction: direction,
            status: status,
            txid: txid,
            memo: memo
        )
    }

    /// One round with `payments` of `owner`. Returns whether it was stored.
    @discardableResult
    private func store(_ payments: [DashPayPayment], of owner: Data) -> Bool {
        let walletId = Data(repeating: 0xAA, count: 32)
        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(walletId: walletId, entriesByOwner: [owner: payments])
        return handler.endChangeset(walletId: walletId, success: true)
    }

    /// A refresh stores the whole Rust `dashpay_payments` map again,
    /// so re-upserting the same txid must refresh the row
    /// in place (status is the field that actually moves) and never
    /// grow a duplicate.
    func testReupsertSameTxidUpdatesInPlaceWithoutDuplicate() throws {
        store([makePayment(status: .pending)], of: ownerId)
        store([makePayment(status: .confirmed, memo: "lunch")], of: ownerId)

        let rows = try fetchPaymentRows()
        XCTAssertEqual(rows.count, 1, "same (owner, txid) must upsert, not duplicate")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.status, .confirmed)
        XCTAssertEqual(row.memo, "lunch")
        XCTAssertEqual(row.amountDuffs, 250_000)
        XCTAssertEqual(row.direction, .sent)
        XCTAssertEqual(row.txid, txid)
        XCTAssertEqual(row.counterpartyIdentityId, counterpartyId)
        XCTAssertEqual(row.ownerIdentityId, ownerId)
        XCTAssertEqual(row.network, .testnet)
    }

    /// The unique key is `(network, owner, txid)` — the same txid seen
    /// from two wallet-managed identities (e.g. an in-wallet transfer
    /// between own identities) is two distinct history rows.
    func testSameTxidAcrossDifferentOwnersCreatesSeparateRows() throws {
        store([makePayment(direction: .sent)], of: ownerId)
        store([makePayment(direction: .received)], of: secondOwnerId)

        let rows = try fetchPaymentRows()
        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(
            Set(rows.map(\.ownerIdentityId)),
            [ownerId, secondOwnerId]
        )

        // The owner-scoped predicate the views query through must
        // partition the rows.
        let context = ModelContext(container)
        let ownerRows = try context.fetch(
            FetchDescriptor<PersistentDashpayPayment>(
                predicate: PersistentDashpayPayment.predicate(ownerIdentityId: ownerId)
            )
        )
        XCTAssertEqual(ownerRows.count, 1)
        XCTAssertEqual(try XCTUnwrap(ownerRows.first).direction, .sent)
    }

    /// The refresh goes through Rust, which stores what it holds in a round of
    /// its own: a missing row and one that is behind both come back.
    @MainActor
    func testShouldRefreshStoredPaymentsFromTheWalletThroughRust() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let first = PlatformWalletManager()
        try first.configure(sdk: sdk, modelContainer: container)
        let walletId = try await first.createWallet(
            mnemonic: Mnemonic.generate(wordCount: 12), network: sdk.network
        ).walletId
        _ = await first.shutdown()

        let other = String(txid.reversed())
        let seed = ModelContext(container)
        let owner = PersistentIdentity(identityId: ownerId, network: sdk.network)
        seed.insert(owner)
        owner.wallet = try XCTUnwrap(
            seed.fetch(FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == walletId })).first
        )
        for txid in [txid, other] {
            seed.insert(PersistentDashpayPayment(
                owner: owner, counterpartyIdentityId: counterpartyId, amountDuffs: 5,
                direction: .sent, status: .failed, txid: txid, memo: "rent"
            ))
        }
        try seed.save()

        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)
        let _: [ManagedPlatformWallet] = try await manager.loadFromPersistor()
        for row in try seed.fetch(FetchDescriptor<PersistentDashpayPayment>()) {
            if row.txid == other { seed.delete(row) } else { row.status = .pending }
        }
        try seed.save()

        let returned = try manager.refreshDashPayPayments(walletId: walletId, identityId: ownerId)

        XCTAssertEqual(Set(returned.map(\.txid)), [txid, other])
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentDashpayPayment>())
        XCTAssertEqual(Set(rows.map(\.txid)), [txid, other])
        XCTAssertEqual(rows.map(\.status), [.failed, .failed])
        XCTAssertEqual(rows.map(\.memo), ["rent", "rent"])
        XCTAssertThrowsError(
            try manager.refreshDashPayPayments(walletId: walletId, identityId: secondOwnerId)
        ) { error in
            guard case PlatformWalletError.identityNotFound = error else {
                return XCTFail("unexpected \(error)")
            }
        }
        _ = await manager.shutdown()
    }

    /// Through Rust, for a restored wallet: each contact's answer comes back at its place, for a
    /// list and alone, and a question that Rust refuses is an error.
    @MainActor
    func testShouldAskRustHowTheRequestsToManyContactsWent() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let first = PlatformWalletManager()
        try first.configure(sdk: sdk, modelContainer: container)
        let walletId = try await first.createWallet(
            mnemonic: Mnemonic.generate(wordCount: 12), network: sdk.network
        ).walletId
        _ = await first.shutdown()

        let (sentTo, receivedFrom) = (Data(repeating: 0x5D, count: 32), counterpartyId)
        let stranger = Data(repeating: 0x5E, count: 32)
        let seed = ModelContext(container)
        let owner = PersistentIdentity(identityId: ownerId, network: sdk.network)
        seed.insert(owner)
        owner.wallet = try XCTUnwrap(
            seed.fetch(FetchDescriptor<PersistentWallet>(predicate: #Predicate { $0.walletId == walletId })).first
        )
        for (contact, isOutgoing) in [(sentTo, true), (receivedFrom, false)] {
            seed.insert(PersistentDashpayContactRequest(
                owner: owner, contactIdentityId: contact, isOutgoing: isOutgoing, senderKeyIndex: 2,
                recipientKeyIndex: 3, accountReference: 0,
                encryptedPublicKey: Data(repeating: 0x11, count: 96),
                coreHeightCreatedAt: 1_234_567, createdAtMillis: 1_700_000_000_000
            ))
        }
        try seed.save()

        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)
        let _: [ManagedPlatformWallet] = try await manager.loadFromPersistor()

        let asked = [stranger, receivedFrom, sentTo, stranger]
        let answers = try await manager.latestContactRequests(
            walletId: walletId, identityId: ownerId, contactIds: asked)
        XCTAssertEqual(answers.map(\.sent), [.none, .none, .olderType, .none])
        XCTAssertEqual(answers.map(\.received), [.none, .olderType, .none, .none])
        for (contact, answer) in zip(asked, answers) {
            let alone = try await manager.latestContactRequests(
                walletId: walletId, identityId: ownerId, contactId: contact)
            XCTAssertEqual(alone, answer)
        }
        let none = try await manager.latestContactRequests(walletId: walletId, identityId: ownerId, contactIds: [])
        XCTAssertEqual(none, [])

        do {
            _ = try await manager.latestContactRequests(
                walletId: walletId, identityId: secondOwnerId, contactIds: asked)
            XCTFail("the wallet does not hold that identity")
        } catch PlatformWalletError.identityNotFound {}
        do {
            _ = try await manager.latestContactRequests(
                walletId: walletId, identityId: ownerId, contactIds: [sentTo, Data(count: 31)])
            XCTFail("a contact id of 31 bytes")
        } catch PlatformWalletError.invalidParameter {}
        _ = await manager.shutdown()
    }

    /// Defensive path: an empty txid (degraded FFI row) is skipped.
    func testSkipsEmptyTxid() throws {
        let emptyTxid = DashPayPayment(
            counterpartyId: counterpartyId,
            amountDuffs: 1,
            direction: .sent,
            status: .pending,
            txid: "",
            memo: nil
        )
        XCTAssertTrue(store([emptyTxid], of: ownerId))
        XCTAssertEqual(try fetchPaymentRows().count, 0)
    }

    // MARK: Changeset persister-callback path (event-driven durability)

    /// The event-driven write half of the payment durability loop: a
    /// batch delivered by the `on_persist_dashpay_payments_fn` round —
    /// no UI refresh ever running — must commit with the round and
    /// round-trip through the cold-start restore buffer with the Sent
    /// entry's memo intact. Against the getter-only era this exact
    /// flow lost the row on relaunch unless `ContactDetailView`
    /// happened to appear first.
    func testChangesetRoundPersistsSentEntryAndRestoreBufferRoundTripsIt() throws {
        // Restorable-wallet scaffolding for the load half (mirrors
        // testRestoreRebuildsAcceptedAccounts): loadWalletList only
        // walks identities linked to a wallet with a restorable
        // account.
        let walletId = Data(repeating: 0xAA, count: 32)
        let context = ModelContext(container)
        let wallet = PersistentWallet(walletId: walletId, network: .testnet)
        context.insert(wallet)
        let account = PersistentAccount(
            wallet: wallet,
            accountType: 0,
            accountIndex: 0,
            accountTypeName: "standard"
        )
        account.accountExtendedPubKeyBytes = Data(repeating: 0xEE, count: 78)
        context.insert(account)
        let target = ownerId
        let ownerDescriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == target }
        )
        let owner = try XCTUnwrap(try context.fetch(ownerDescriptor).first)
        owner.wallet = wallet
        try context.save()

        // The persister round: begin → payments batch → end.
        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [ownerId: [makePayment(status: .pending, memo: "rent + utilities")]]
        )
        // Mid-round: staged, not committed.
        XCTAssertEqual(
            try fetchPaymentRows().count, 0,
            "the callback must ride the round's atomic commit, not flush early"
        )
        handler.endChangeset(walletId: walletId, success: true)

        let rows = try fetchPaymentRows()
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.memo, "rent + utilities")
        XCTAssertEqual(row.status, .pending)
        XCTAssertEqual(row.direction, .sent)
        XCTAssertEqual(row.ownerIdentityId, ownerId)
        XCTAssertEqual(row.txid, txid)

        // Cold-start restore: the row must ride the identity restore
        // buffer's payments array back into Rust.
        let (entries, count, errored) = handler.loadWalletList()
        XCTAssertFalse(errored)
        XCTAssertEqual(count, 1)
        let entriesPtr = try XCTUnwrap(entries)
        defer { handler.loadWalletListFree(entries: UnsafeRawPointer(entriesPtr)) }

        var restored: [(txid: String, memo: String?)] = []
        let walletEntry = entriesPtr[0]
        for iIdx in 0..<Int(walletEntry.identities_count) {
            let identity = walletEntry.identities![iIdx]
            guard let paymentsPtr = identity.payments, identity.payments_count > 0 else {
                continue
            }
            for pIdx in 0..<Int(identity.payments_count) {
                let p = paymentsPtr[pIdx]
                restored.append((
                    txid: p.txid.map { String(cString: $0) } ?? "",
                    memo: p.memo.map { String(cString: $0) }
                ))
            }
        }
        XCTAssertEqual(restored.count, 1, "the persisted payment must rehydrate at load")
        XCTAssertEqual(restored.first?.txid, txid)
        XCTAssertEqual(restored.first?.memo, "rent + utilities")
    }

    /// The confirm sweep re-records the same `(owner, txid)` with
    /// status Confirmed and the next round re-emits the row — the flip
    /// must persist in place through the callback path, never
    /// duplicate.
    func testChangesetRoundStatusFlipRepersistsTheSameRow() throws {
        let walletId = Data(repeating: 0xAA, count: 32)
        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [ownerId: [makePayment(status: .pending)]]
        )
        handler.endChangeset(walletId: walletId, success: true)
        XCTAssertEqual(try fetchPaymentRows().first?.status, .pending)

        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [ownerId: [makePayment(status: .confirmed)]]
        )
        handler.endChangeset(walletId: walletId, success: true)

        let rows = try fetchPaymentRows()
        XCTAssertEqual(rows.count, 1, "a status flip must upsert in place, not duplicate")
        XCTAssertEqual(rows.first?.status, .confirmed)
    }

    /// A payments batch whose owner identity is staged LATER in the
    /// same round parks mid-round and is staged again by `endChangeset`
    /// BEFORE the round's single save — so the payment rows commit in
    /// the same atomic transaction as the owner identity, never in a
    /// second post-commit save a process kill could separate from the
    /// round.
    func testRowsForAnOwnerStagedLaterInTheRoundCommitAtomically() throws {
        let walletId = Data(repeating: 0xAA, count: 32)
        let lateOwner = Data(repeating: 0x33, count: 32)
        // Wallet row so `persistIdentities` can resolve the network
        // for the brand-new identity.
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()

        handler.beginChangeset(walletId: walletId)
        // Payments land before the owner's identity row this round.
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [lateOwner: [makePayment(memo: "parked")]]
        )
        handler.persistIdentities(
            walletId: walletId,
            upserts: [
                PlatformWalletPersistenceHandler.IdentityEntrySnapshot(
                    identityId: lateOwner,
                    balance: 0,
                    revision: 0,
                    identityIndex: nil,
                    label: nil,
                    status: 0,
                    walletId: walletId,
                    dpnsNames: [],
                    dashpayProfile: nil,
                    contactProfiles: []
                )
            ],
            removed: []
        )
        let committed = handler.endChangeset(walletId: walletId, success: true)
        XCTAssertTrue(committed, "a resolvable parked owner must not fail the round")

        let rows = try fetchPaymentRows()
        XCTAssertEqual(
            rows.count, 1,
            "parked rows must commit with the round's single save"
        )
        XCTAssertEqual(rows.first?.ownerIdentityId, lateOwner)
        XCTAssertEqual(rows.first?.memo, "parked")
    }

    /// The changeset-end C shim answers a commit that failed with nonzero, so
    /// Rust reports the round failed; a rollback answers `0` (it always
    /// completes), so Rust keeps the failing callback's own classification.
    func testEndCallbackAnswersNonzeroOnlyForAFailedCommit() throws {
        let walletId = Data(repeating: 0xAA, count: 32)
        let ghostOwner = Data(repeating: 0x55, count: 32)
        let callbacks = handler.makeCallbacks()
        let endFn = try XCTUnwrap(callbacks.on_changeset_end_fn)
        try walletId.withUnsafeBytes { raw in
            let wid = try XCTUnwrap(raw.bindMemory(to: UInt8.self).baseAddress)
            for success in [true, false] {
                handler.beginChangeset(walletId: walletId)
                handler.persistDashpayPayments(
                    walletId: walletId,
                    entriesByOwner: [ghostOwner: [makePayment(memo: "orphaned")]]
                )
                XCTAssertEqual(endFn(callbacks.context, wid, success), success ? 1 : 0)
                XCTAssertEqual(try fetchPaymentRows().count, 0)
            }
            handler.beginChangeset(walletId: walletId)
            XCTAssertEqual(endFn(callbacks.context, wid, true), 0)
        }
    }

    /// A payments batch whose owner identity never appears — neither
    /// pre-existing nor staged by the round — must FAIL the round:
    /// `endChangeset` rolls back and reports failure to Rust (which
    /// then rolls its in-memory entry back), instead of committing the
    /// rest of the round while silently dropping payment rows.
    func testUnresolvableOwnerFailsTheRoundInsteadOfDroppingRows() throws {
        let walletId = Data(repeating: 0xAA, count: 32)
        let ghostOwner = Data(repeating: 0x55, count: 32)

        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [
                ownerId: [makePayment()],
                ghostOwner: [makePayment(memo: "orphaned")],
            ]
        )
        let committed = handler.endChangeset(walletId: walletId, success: true)

        XCTAssertFalse(
            committed,
            "an unresolvable payment owner must fail the round, not drop the rows"
        )
        XCTAssertEqual(
            try fetchPaymentRows().count, 0,
            "the failed round must roll back everything it staged"
        )
    }

    /// A failed round discards BOTH staged and parked payment rows —
    /// the Rust side rolled the entries back out of its in-memory map,
    /// so persisting them later would fabricate history.
    func testFailedRoundRollsBackStagedAndParkedPaymentRows() throws {
        let walletId = Data(repeating: 0xAA, count: 32)
        let unknownOwner = Data(repeating: 0x44, count: 32)
        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            walletId: walletId,
            entriesByOwner: [
                ownerId: [makePayment()],
                unknownOwner: [makePayment(memo: "will park")],
            ]
        )
        handler.endChangeset(walletId: walletId, success: false)
        XCTAssertEqual(try fetchPaymentRows().count, 0)

        // Make the parked group's owner appear and run a healthy round:
        // the failed round's parked rows must NOT resurrect.
        let context = ModelContext(container)
        context.insert(
            PersistentIdentity(identityId: unknownOwner, isLocal: false, network: .testnet)
        )
        try context.save()
        handler.beginChangeset(walletId: walletId)
        handler.endChangeset(walletId: walletId, success: true)
        XCTAssertEqual(
            try fetchPaymentRows().count, 0,
            "rolled-back parked rows must be discarded, not replayed"
        )
    }
}

// MARK: - Payment-address rows on identity deletion

/// `PersistentDashpayPaymentAddresses` rows are keyed by owner identity id,
/// not by a relationship, so deleting an identity reaches them only through
/// `removeOwned`. These tests pin the deletion paths outside the persistence
/// handler.
final class DashPayPaymentAddressIdentityDeletionTests: XCTestCase {

    private var container: ModelContainer!

    private let ownerId = Data(repeating: 0x01, count: 32)
    private let contactId = Data(repeating: 0x02, count: 32)
    private let otherOwnerId = Data(repeating: 0x04, count: 32)

    override func setUpWithError() throws {
        try super.setUpWithError()
        container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        for id in [ownerId, otherOwnerId] {
            let identity = PersistentIdentity(identityId: id, isLocal: false, network: .testnet)
            context.insert(identity)
            // The identity's own profile addresses and one cached contact's.
            for profileId in [id, contactId] {
                context.insert(PersistentDashpayPaymentAddresses(
                    networkRaw: identity.networkRaw, ownerIdentityId: id, profileIdentityId: profileId,
                    shieldedAddress: Data(repeating: 3, count: 43)))
            }
        }
        try context.save()
    }

    override func tearDown() {
        container = nil
        super.tearDown()
    }

    /// The owner id of every committed address row, read through a fresh context.
    private func addressOwners() throws -> [Data] {
        try ModelContext(container)
            .fetch(FetchDescriptor<PersistentDashpayPaymentAddresses>())
            .map(\.ownerIdentityId)
    }

    private func identity(_ id: Data, in context: ModelContext) throws -> PersistentIdentity {
        try XCTUnwrap(context.fetch(FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == id })).first)
    }

    func testDeleteChildrenFirstRemovesOwnedAddressRowsAndKeepsOtherOwners() throws {
        let context = ModelContext(container)
        try PersistentIdentity.deleteChildrenFirst(try identity(ownerId, in: context), in: context)

        XCTAssertEqual(try addressOwners(), [otherOwnerId, otherOwnerId])
        let identities = try ModelContext(container).fetch(FetchDescriptor<PersistentIdentity>())
        XCTAssertEqual(identities.map(\.identityId), [otherOwnerId])
    }

    func testRemoveDeletesIdentityWithItsAddressRowsOnSave() throws {
        let context = ModelContext(container)
        XCTAssertTrue(try PersistentIdentity.remove(in: context, identityId: ownerId))
        try context.save()

        XCTAssertEqual(try addressOwners(), [otherOwnerId, otherOwnerId])
        XCTAssertFalse(try PersistentIdentity.remove(in: ModelContext(container), identityId: ownerId))
    }

    /// A batch `delete(model:where:)` would write through at once; the
    /// staged deletes must wait for the save and be undone by a rollback.
    func testRemoveOwnedIsUndoneByRollback() throws {
        let context = ModelContext(container)
        let networkRaw = try identity(ownerId, in: context).networkRaw
        try PersistentDashpayPaymentAddresses.removeOwned(
            in: context, networkRaw: networkRaw, ownerIdentityId: ownerId)
        XCTAssertEqual(try addressOwners().filter { $0 == ownerId }.count, 2)
        context.rollback()
        try context.save()

        XCTAssertEqual(try addressOwners().filter { $0 == ownerId }.count, 2)
    }
}

// MARK: - DashPayPayment FFI value-struct marshalling

final class DashPayPaymentFFIMarshallingTests: XCTestCase {

    private let counterpartyId = Data((0..<32).map { UInt8($0 + 1) })

    private static func tuple32(_ data: Data) -> FFIByteTuple32 {
        precondition(data.count == 32)
        var tuple: FFIByteTuple32 = (
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        )
        withUnsafeMutableBytes(of: &tuple) { $0.copyBytes(from: data) }
        return tuple
    }

    func testInitFromFFICopiesAllFields() throws {
        let txidCString = strdup("ab12cd34")
        let memoCString = strdup("coffee ☕")
        defer {
            free(txidCString)
            free(memoCString)
        }

        var ffi = DashpayPaymentFFI()
        ffi.counterparty_id = Self.tuple32(counterpartyId)
        ffi.amount_duffs = 123_456_789
        ffi.direction = DashPayPaymentDirection.received.rawValue
        ffi.status = DashPayPaymentStatus.confirmed.rawValue
        ffi.txid = txidCString
        ffi.memo = memoCString

        let payment = DashPayPayment(ffi: ffi)
        XCTAssertEqual(payment.counterpartyId, counterpartyId)
        XCTAssertEqual(payment.amountDuffs, 123_456_789)
        XCTAssertEqual(payment.direction, .received)
        XCTAssertEqual(payment.status, .confirmed)
        XCTAssertEqual(payment.txid, "ab12cd34")
        XCTAssertEqual(payment.memo, "coffee ☕")
    }

    /// Optional memo: a null pointer mirrors the Rust `Option::None`
    /// and must come through as `nil`, not an empty string.
    func testNullMemoMapsToNil() throws {
        let txidCString = strdup("ff00")
        defer { free(txidCString) }

        var ffi = DashpayPaymentFFI()
        ffi.counterparty_id = Self.tuple32(counterpartyId)
        ffi.amount_duffs = 1
        ffi.direction = DashPayPaymentDirection.sent.rawValue
        ffi.status = DashPayPaymentStatus.pending.rawValue
        ffi.txid = txidCString
        ffi.memo = nil

        let payment = DashPayPayment(ffi: ffi)
        XCTAssertNil(payment.memo)
        XCTAssertEqual(payment.txid, "ff00")
    }

    /// Forward compatibility: unknown direction / status discriminants
    /// from a newer Rust enum must degrade to the documented fallbacks
    /// (`.sent` / `.pending`) instead of making history unreadable; a
    /// (contract-violating) null txid degrades to "" instead of
    /// trapping.
    func testUnknownDiscriminantsAndNullTxidDegradeGracefully() throws {
        var ffi = DashpayPaymentFFI()
        ffi.counterparty_id = Self.tuple32(counterpartyId)
        ffi.amount_duffs = 42
        ffi.direction = 99
        ffi.status = 99
        ffi.txid = nil
        ffi.memo = nil

        let payment = DashPayPayment(ffi: ffi)
        XCTAssertEqual(payment.direction, .sent)
        XCTAssertEqual(payment.status, .pending)
        XCTAssertEqual(payment.txid, "")
    }
}

private struct PaymentAddressReadFailure: ModelFetching {
    struct ReadError: Error {}
    func fetch<T: PersistentModel>(_ descriptor: FetchDescriptor<T>, in context: ModelContext) throws -> [T] {
        if T.self == PersistentDashpayPaymentAddresses.self { throw ReadError() }
        return try context.fetch(descriptor)
    }
}

private struct ContactProfileReadFailure: ModelFetching {
    struct ReadError: Error {}
    func fetch<T: PersistentModel>(_ descriptor: FetchDescriptor<T>, in context: ModelContext) throws -> [T] {
        if T.self == PersistentDashpayContactProfile.self { throw ReadError() }
        return try context.fetch(descriptor)
    }
}
