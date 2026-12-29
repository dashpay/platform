import SwiftUI
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Whom a form with the recipient picker pays (TEST_PLAN ID-04). The forms are
/// on while there is a selection and send to it, so "pays nobody" is no
/// selection. Twin of KotlinExampleApp's `RecipientPickerTest`.
@MainActor
final class RecipientEntryTests: XCTestCase {
    private struct Offline: Error {}

    private let sender = Data(repeating: 0x01, count: 32)
    private let alice = Data(repeating: 0x0a, count: 32)
    private let bob = Data(repeating: 0x0b, count: 32)

    private let entry = RecipientEntry(debounce: .zero)
    private var selection: RecipientSelection?
    /// The lookups that wait for an answer, oldest first, each with its task.
    private var lookups: [(name: String, answer: CheckedContinuation<Data?, Error>, task: Task<Void, Never>?)] = []

    private var form: RecipientEntry.Form {
        .init(
            selection: Binding(get: { self.selection }, set: { self.selection = $0 }),
            exclude: sender,
            resolveName: { name in
                try await withCheckedThrowingContinuation { self.lookups.append((name, $0, self.entry.lookup)) }
            })
    }

    /// Wait until `count` lookups wait for an answer.
    private func lookups(_ count: Int) async throws {
        for _ in 0..<1_000 where lookups.count < count { try await Task.sleep(for: .milliseconds(1)) }
        XCTAssertEqual(lookups.count, count)
    }

    /// Answer the oldest lookup, which must be of `name`, and wait until the entry took or dropped it.
    private func answer(_ name: String, _ result: Result<Data?, Error>) async throws {
        try await lookups(max(1, lookups.count))
        let lookup = lookups.removeFirst()
        XCTAssertEqual(lookup.name, name)
        lookup.answer.resume(with: result)
        let task = try XCTUnwrap(lookup.task)
        await task.value
    }

    func testShouldPayNobodyWhileAChangedNameIsLookedUp() async throws {
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        XCTAssertNil(selection)
        try await answer("alice.dash", .success(alice))
        XCTAssertEqual(selection, RecipientSelection(identityId: alice, label: "alice.dash"))

        entry.setName("bob.dash", in: form)
        XCTAssertNil(selection, "at once, not when the lookup ends")
        XCTAssertEqual(entry.nameState, .resolving)
        try await lookups(1)
        XCTAssertNil(selection)
        try await answer("bob.dash", .success(bob))
        XCTAssertEqual(selection?.identityId, bob)

        entry.setName("nobody.dash", in: form)
        XCTAssertNil(selection)
        try await answer("nobody.dash", .success(nil))
        XCTAssertNil(selection)
        XCTAssertEqual(entry.nameState, .notFound)

        entry.setName("bob.dash", in: form)
        try await answer("bob.dash", .success(bob))
        XCTAssertEqual(selection?.identityId, bob)
        entry.setName("", in: form)
        XCTAssertNil(selection)
        XCTAssertEqual(entry.nameState, .idle)
    }

    func testShouldPayNobodyAfterAFailedLookup() async throws {
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        try await answer("alice.dash", .success(alice))
        entry.setName("bob.dash", in: form)
        try await answer("bob.dash", .failure(Offline()))
        XCTAssertNil(selection)
        guard case .failed = entry.nameState else { return XCTFail("\(entry.nameState)") }
    }

    /// Also when the name is typed again: only its latest lookup counts.
    func testShouldNotTakeTheAnswerToANameThatWasChangedMeanwhile() async throws {
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        try await lookups(1)
        entry.setName("bob.dash", in: form)
        try await lookups(2)
        entry.setName("alice.dash", in: form)
        try await lookups(3)

        try await answer("alice.dash", .success(alice))
        XCTAssertNil(selection)
        try await answer("bob.dash", .success(bob))
        XCTAssertNil(selection)
        XCTAssertEqual(entry.nameState, .resolving)
        try await answer("alice.dash", .success(alice))
        XCTAssertEqual(selection?.identityId, alice)
    }

    func testShouldNotLetALateAnswerReplaceTheIdEnteredMeanwhile() async throws {
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        try await lookups(1)
        entry.setMode(.paste, in: form)
        XCTAssertNil(selection)
        entry.setPastedId(bob.toBase58String(), in: form)
        XCTAssertEqual(selection?.identityId, bob)
        try await answer("alice.dash", .success(alice))
        XCTAssertEqual(selection?.identityId, bob)

        // Back to the name, which is still in its field: looked up again.
        entry.setMode(.dpns, in: form)
        XCTAssertNil(selection)
        try await answer("alice.dash", .success(alice))
        XCTAssertEqual(selection?.identityId, alice)
        entry.setMode(.local, in: form)
        XCTAssertNil(selection)
    }

    /// Closing the keyboard at the press writes the text back unchanged.
    func testShouldKeepTheRecipientWhenTheTextIsNotChanged() async throws {
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        try await answer("alice.dash", .success(alice))
        entry.setName("alice.dash", in: form)
        XCTAssertEqual(selection?.identityId, alice)
        XCTAssertTrue(lookups.isEmpty)
    }

    func testShouldDropAnIdWhenItIsChanged() {
        let id = alice.toBase58String()
        entry.setMode(.paste, in: form)
        entry.setPastedId(id, in: form)
        XCTAssertEqual(selection?.identityId, alice)
        entry.setPastedId(String(id.dropLast()), in: form)
        XCTAssertNil(selection)
        entry.setPastedId(" \(id)\n", in: form)
        XCTAssertEqual(selection?.identityId, alice)
        entry.setMode(.local, in: form)
        XCTAssertNil(selection)
        entry.setMode(.paste, in: form)
        XCTAssertEqual(selection?.identityId, alice, "the id is still in the field")
        entry.setPastedId("", in: form)
        XCTAssertNil(selection)
    }

    func testShouldNotTakeTheSender() async throws {
        entry.setMode(.paste, in: form)
        entry.setPastedId(sender.toBase58String(), in: form)
        XCTAssertNil(selection)
        entry.setMode(.dpns, in: form)
        entry.setName("me.dash", in: form)
        try await answer("me.dash", .success(sender))
        XCTAssertNil(selection)
        XCTAssertEqual(entry.nameState, .failed("That's the sender."))
    }

    func testShouldLookANameUpAgainAfterThePickerLeftTheScreen() async throws {
        entry.appear(in: form)
        entry.setMode(.dpns, in: form)
        entry.setName("alice.dash", in: form)
        try await lookups(1)
        entry.suspend()
        try await answer("alice.dash", .success(alice))
        XCTAssertNil(selection)
        entry.appear(in: form)
        try await answer("alice.dash", .success(alice))
        XCTAssertEqual(selection?.identityId, alice)
        entry.suspend()
        entry.appear(in: form)
        XCTAssertEqual(selection?.identityId, alice, "nothing was left to look up")
        XCTAssertTrue(lookups.isEmpty)
    }

    /// "Mint to self" on and off: the new picker shows empty fields.
    func testShouldDropTheRecipientOfAnEarlierPicker() {
        selection = RecipientSelection(identityId: alice, label: "alice.dash")
        entry.appear(in: form)
        XCTAssertNil(selection)

        // Picked from the local list, whose screen hides the picker.
        selection = RecipientSelection(identityId: bob, label: "bob")
        entry.suspend()
        entry.appear(in: form)
        XCTAssertEqual(selection?.identityId, bob)
    }

    /// The shielded funding form: a typed address, or this wallet's own for none.
    func testShouldShieldToNobodyWhileTheTypedAddressIsIncomplete() {
        let own = Data(repeating: 0x0c, count: 43)
        let other = Data(repeating: 0x0d, count: 43)
        var ownReads = 0
        func recipient(_ text: String) -> Data? {
            ShieldedFundFromAssetLockView.recipient(typed: text, own: { ownReads += 1; return own }())
        }
        XCTAssertEqual(recipient(" "), own)
        XCTAssertEqual(ownReads, 1)
        XCTAssertEqual(recipient(other.toHexString()), other)
        XCTAssertNil(recipient(String(other.toHexString().dropLast())))
        XCTAssertNil(recipient(other.toHexString() + "00"))
        XCTAssertNil(recipient(String(repeating: "z", count: 86)))
        XCTAssertEqual(ownReads, 1, "the wallet is asked only for an empty field")
    }
}
