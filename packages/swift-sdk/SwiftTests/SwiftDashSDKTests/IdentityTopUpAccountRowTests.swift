import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// A top-up of the identity in slot 1 updates the account row its
/// registration stored and adds none.
final class IdentityTopUpAccountRowTests: XCTestCase {
    private let walletId = Data(repeating: 0x5C, count: 32)

    /// The names Rust gives the account in both callbacks. Rust checks this
    /// fixture against what it sends (`account_name_tests.rs` in
    /// `rs-platform-wallet-ffi`), and the Kotlin SDK's test replays it too.
    private struct Sent: Decodable {
        struct Name: Decodable {
            let typeTag: UInt8
            let standardTag: UInt8
            let index: UInt32
            let registrationIndex: UInt32
            let keyClass: UInt32
            let externalHighestUsed: Int32?
        }
        let registration: Name
        let changeset: Name
    }

    private func sentByRust() throws -> Sent {
        let url = try XCTUnwrap(Bundle.module.url(
            forResource: "identity_top_up_slot_1",
            withExtension: "json",
            subdirectory: "Fixtures/AccountRows"))
        return try JSONDecoder().decode(Sent.self, from: Data(contentsOf: url))
    }

    func testShouldUpdateTheSlotsAccountRowOnATopUpAndAddNone() throws {
        let sent = try sentByRust()
        let highestUsed = try XCTUnwrap(sent.changeset.externalHighestUsed)
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        handler.beginChangeset(walletId: walletId)
        try withUnsafeBytes(of: UInt8(5)) { xpub in
            var spec = AccountSpecFFI()
            spec.type_tag = sent.registration.typeTag
            spec.standard_tag = sent.registration.standardTag
            spec.index = sent.registration.index
            spec.registration_index = sent.registration.registrationIndex
            spec.key_class = sent.registration.keyClass
            spec.account_xpub_bytes = xpub.bindMemory(to: UInt8.self).baseAddress
            spec.account_xpub_bytes_len = 1
            try handler.persistAccount(walletId: walletId, spec: spec)
        }
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
        XCTAssertEqual(try storedAccounts(container).map(\.externalHighestUsed), [-1])

        handler.beginChangeset(walletId: walletId)
        var account = AccountChangeSetFFI()
        account.type_tag = sent.changeset.typeTag
        account.standard_tag = sent.changeset.standardTag
        account.account_index = sent.changeset.index
        account.registration_index = sent.changeset.registrationIndex
        account.key_class = sent.changeset.keyClass
        account.external_highest_used = highestUsed
        account.has_external_highest_used = true
        let applied = withUnsafeMutablePointer(to: &account) { accountPtr in
            var changeset = WalletChangeSetFFI()
            changeset.accounts = accountPtr
            changeset.accounts_count = 1
            return withUnsafePointer(to: &changeset) {
                handler.persistWalletChangeset(walletId: walletId, changeset: $0)
            }
        }
        XCTAssertTrue(applied)
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))

        let rows = try storedAccounts(container)
        XCTAssertEqual(rows.count, 1, "one row for the slot's top-up account")
        XCTAssertEqual(rows.first?.externalHighestUsed, highestUsed)
        XCTAssertEqual(rows.first?.accountExtendedPubKeyBytes, Data([5]), "the row registration stored")
        XCTAssertEqual(rows.first?.registrationIndex, 1)
    }

    private func storedAccounts(_ container: ModelContainer) throws -> [PersistentAccount] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentAccount>())
    }
}
