import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// Above 2^53, the largest integer a double holds exactly.
private let beyondDouble: UInt64 = (1 << 53) + 1

// MARK: - Filters

/// The filters encode to exactly the `filters_json` `dash_sdk_subscription_open` reads.
final class PlatformEventFilterEncodingTests: XCTestCase {

    func testShouldEncodeADocumentFilterWithOnlyItsContract() {
        let json = PlatformEventFilter.json([.documents(DocumentEventFilter(dataContractId: "Contract1"))])

        XCTAssertEqual(json, #"[{"documents":{"dataContractId":"Contract1"}}]"#)
    }

    func testShouldEncodeEveryFieldOfADocumentFilterWithClauseTextAsItIs() throws {
        let filter = DocumentEventFilter(
            dataContractId: "Contract1",
            documentTypeName: "note",
            batchOwnerId: "Owner1",
            actions: [
                DocumentEventActionMatch(
                    action: .create,
                    newDocumentWhereJSON: #"[{"field": "label", "operator": "==", "value": "a"}]"#),
                DocumentEventActionMatch(
                    action: .delete,
                    originalDocumentWhereJSON: #"[{"field":"$id","operator":"in","value":["x","y"]}]"#),
                DocumentEventActionMatch(action: .transfer, ownerIds: ["Recipient1", "Recipient2"]),
                DocumentEventActionMatch(
                    action: .updatePrice,
                    priceJSON: #"{"operator": "<=", "value": 18446744073709551615}"#),
            ])

        let json = PlatformEventFilter.json([.documents(filter)])

        XCTAssertEqual(
            json,
            #"[{"documents":{"dataContractId":"Contract1","documentTypeName":"note","batchOwnerId":"Owner1","actions":["#
                + #"{"action":"create","newDocumentWhere":[{"field": "label", "operator": "==", "value": "a"}]},"#
                + #"{"action":"delete","originalDocumentWhere":[{"field":"$id","operator":"in","value":["x","y"]}]},"#
                + #"{"action":"transfer","ownerIds":["Recipient1","Recipient2"]},"#
                + #"{"action":"updatePrice","price":{"operator": "<=", "value": 18446744073709551615}}"#
                + "]}}]")
        // The whole text is one JSON array.
        XCTAssertNoThrow(try JSONSerialization.jsonObject(with: Data(json.utf8)))
    }

    func testShouldEncodeEveryDocumentActionByItsJSONName() {
        let names = DocumentEventAction.allCases.map { action in
            DocumentEventActionMatch(action: action).json
        }

        XCTAssertEqual(names, [
            #"{"action":"create"}"#,
            #"{"action":"replace"}"#,
            #"{"action":"delete"}"#,
            #"{"action":"transfer"}"#,
            #"{"action":"updatePrice"}"#,
            #"{"action":"purchase"}"#,
        ])
    }

    func testShouldKeepAnEmptyActionListApartFromNone() {
        let json = DocumentEventFilter(dataContractId: "C", actions: []).json

        XCTAssertEqual(json, #"{"dataContractId":"C","actions":[]}"#)
    }

    func testShouldEncodeAnAddressFilterWithoutARoleAndWithEachRole() {
        let addresses = ["tdash1aaa", "tdash1bbb"]

        XCTAssertEqual(
            PlatformEventFilter.json([.addresses(AddressEventFilter(addresses: addresses))]),
            #"[{"addresses":{"addresses":["tdash1aaa","tdash1bbb"]}}]"#)
        XCTAssertEqual(
            AddressEventRole.allCases.map { AddressEventFilter(addresses: ["a"], role: $0).json },
            [
                #"{"addresses":["a"],"role":"any"}"#,
                #"{"addresses":["a"],"role":"sender"}"#,
                #"{"addresses":["a"],"role":"recipient"}"#,
            ])
    }

    func testShouldEncodeSeveralFiltersInTheirOrder() {
        let json = PlatformEventFilter.json([
            .addresses(AddressEventFilter(addresses: ["a"], role: .recipient)),
            .documents(DocumentEventFilter(dataContractId: "C", documentTypeName: "post")),
        ])

        XCTAssertEqual(
            json,
            #"[{"addresses":{"addresses":["a"],"role":"recipient"}},{"documents":{"dataContractId":"C","documentTypeName":"post"}}]"#)
    }

    func testShouldEscapeStringsAsJSONStrings() throws {
        let name = "a\"b\\c\nd\te\u{01}f\u{08}g\u{0C}h/é😀"

        let json = DocumentEventFilter(dataContractId: "C", documentTypeName: name).json

        XCTAssertEqual(
            json,
            #"{"dataContractId":"C","documentTypeName":"a\"b\\c\nd\te\u0001f\bg\fh/é😀"}"#)
        let decoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: String])
        XCTAssertEqual(decoded["documentTypeName"], name)
    }
}

// MARK: - Settings

/// Each setting given sets its `has_*` flag; one left nil leaves the flag false, so Rust keeps
/// its default.
final class PlatformEventSubscriptionConfigTests: XCTestCase {

    func testShouldLeaveEveryFlagFalseWhenNothingIsGiven() {
        let ffi = PlatformEventSubscriptionConfig().ffi

        XCTAssertFalse(ffi.has_sources)
        XCTAssertFalse(ffi.has_idle_timeout_ms)
        XCTAssertFalse(ffi.has_max_backoff_ms)
        XCTAssertFalse(ffi.has_interrupted_after_failures)
    }

    func testShouldSetOnlyTheFlagOfEachSettingGiven() {
        let sources = PlatformEventSubscriptionConfig(sources: 3).ffi
        XCTAssertTrue(sources.has_sources)
        XCTAssertEqual(sources.sources, 3)
        XCTAssertFalse(sources.has_idle_timeout_ms)
        XCTAssertFalse(sources.has_max_backoff_ms)
        XCTAssertFalse(sources.has_interrupted_after_failures)

        let idle = PlatformEventSubscriptionConfig(idleTimeoutMilliseconds: beyondDouble).ffi
        XCTAssertTrue(idle.has_idle_timeout_ms)
        XCTAssertEqual(idle.idle_timeout_ms, beyondDouble)
        XCTAssertFalse(idle.has_sources)
        XCTAssertFalse(idle.has_max_backoff_ms)
        XCTAssertFalse(idle.has_interrupted_after_failures)

        let backoff = PlatformEventSubscriptionConfig(maxBackoffMilliseconds: UInt64.max).ffi
        XCTAssertTrue(backoff.has_max_backoff_ms)
        XCTAssertEqual(backoff.max_backoff_ms, UInt64.max)
        XCTAssertFalse(backoff.has_sources)
        XCTAssertFalse(backoff.has_idle_timeout_ms)
        XCTAssertFalse(backoff.has_interrupted_after_failures)

        let failures = PlatformEventSubscriptionConfig(interruptedAfterFailures: 0).ffi
        XCTAssertTrue(failures.has_interrupted_after_failures)
        XCTAssertEqual(failures.interrupted_after_failures, 0)
        XCTAssertFalse(failures.has_sources)
        XCTAssertFalse(failures.has_idle_timeout_ms)
        XCTAssertFalse(failures.has_max_backoff_ms)
    }

    func testShouldSetEveryFlagWhenEverySettingIsGiven() {
        let ffi = PlatformEventSubscriptionConfig(
            sources: 2,
            idleTimeoutMilliseconds: 30_000,
            maxBackoffMilliseconds: 60_000,
            interruptedAfterFailures: 5
        ).ffi

        XCTAssertTrue(ffi.has_sources)
        XCTAssertEqual(ffi.sources, 2)
        XCTAssertTrue(ffi.has_idle_timeout_ms)
        XCTAssertEqual(ffi.idle_timeout_ms, 30_000)
        XCTAssertTrue(ffi.has_max_backoff_ms)
        XCTAssertEqual(ffi.max_backoff_ms, 60_000)
        XCTAssertTrue(ffi.has_interrupted_after_failures)
        XCTAssertEqual(ffi.interrupted_after_failures, 5)
    }
}

// MARK: - Events

/// `dash_sdk_subscription_next`'s C event is copied out, every field its kind sets, exactly.
final class PlatformEventConversionTests: XCTestCase {

    func testShouldCopyEveryFieldOfAMatchedStateTransition() throws {
        let hash = (0..<32).map { UInt8($0) }
        let event = FakeEvent.stateTransition(
            blockHeight: UInt64.max,
            blockTimeMs: beyondDouble,
            protocolVersion: 16,
            hash: hash,
            transition: [0x01, 0x02, 0xFF],
            matchedFilters: [0, 15],
            matchedBatchPositions: [2, 4, 6])
        let ffi = event.allocate()
        defer { FakeEvent.free(ffi) }

        let outcome = try PlatformEventOutcome(ffi: ffi.pointee)

        XCTAssertEqual(outcome, .event(.stateTransition(StateTransitionEvent(
            blockHeight: UInt64.max,
            blockTimeMs: beyondDouble,
            protocolVersion: 16,
            stateTransitionHash: Data(hash),
            stateTransition: Data([0x01, 0x02, 0xFF]),
            matchedFilters: [0, 15],
            matchedBatchPositions: [2, 4, 6]))))
    }

    func testShouldReadNullListsAsEmpty() throws {
        let ffi = FakeEvent.stateTransition(
            blockHeight: 1, blockTimeMs: 2, protocolVersion: 16, hash: Array(repeating: 9, count: 32),
            transition: [], matchedFilters: [], matchedBatchPositions: []
        ).allocate()
        defer { FakeEvent.free(ffi) }
        XCTAssertNil(ffi.pointee.state_transition)
        XCTAssertNil(ffi.pointee.matched_filters)

        guard case .event(.stateTransition(let event)) = try PlatformEventOutcome(ffi: ffi.pointee) else {
            return XCTFail("expected a state transition")
        }
        XCTAssertEqual(event.stateTransition, Data())
        XCTAssertEqual(event.matchedFilters, [])
        XCTAssertEqual(event.matchedBatchPositions, [])
        XCTAssertEqual(event.stateTransitionHash, Data(repeating: 9, count: 32))
    }

    func testShouldCarryACheckpointHeightAboveTwoToTheFiftyThirdExactly() throws {
        let ffi = FakeEvent.checkpoint(beyondDouble).allocate()
        defer { FakeEvent.free(ffi) }

        XCTAssertEqual(try PlatformEventOutcome(ffi: ffi.pointee), .event(.checkpoint(blockHeight: beyondDouble)))
    }

    func testShouldConvertInterruptedResumedAndCancelled() throws {
        for (event, expected) in [
            (FakeEvent.interrupted, PlatformEventOutcome.event(.interrupted)),
            (FakeEvent.resumed, .event(.resumed)),
            (FakeEvent.cancelled, .cancelled),
        ] {
            let ffi = event.allocate()
            defer { FakeEvent.free(ffi) }
            XCTAssertEqual(try PlatformEventOutcome(ffi: ffi.pointee), expected)
        }
    }

    func testShouldRefuseAnUnknownEventKind() {
        var ffi = DashSDKSubscriptionEvent()
        ffi.kind = DashSDKSubscriptionEventKind(rawValue: 99)

        XCTAssertThrowsError(try PlatformEventOutcome(ffi: ffi)) { error in
            guard case SDKError.serializationError = error else {
                return XCTFail("expected serializationError, got \(error)")
            }
        }
    }
}

// MARK: - Iteration, cancel and release

/// Reading, cancelling and releasing a subscription, through a fake of the C calls (no network
/// serves a stream to these tests).
final class PlatformEventSubscriptionIterationTests: XCTestCase {

    private func subscription(_ fake: FakeSubscriptionCalls) -> PlatformEventSubscription {
        PlatformEventSubscription(handle: fake.handle, calls: fake)
    }

    func testShouldDeliverEventsInOrderAndEndWithoutAnErrorOnCancelled() async throws {
        let fake = FakeSubscriptionCalls(steps: [
            .event(.checkpoint(10)), .event(.interrupted), .event(.resumed), .event(.cancelled),
        ])
        let subscription = subscription(fake)

        var events: [PlatformEvent] = []
        for try await event in subscription {
            events.append(event)
        }

        XCTAssertEqual(events, [.checkpoint(blockHeight: 10), .interrupted, .resumed])
        XCTAssertEqual(fake.nextCount, 4)
        XCTAssertEqual(fake.liveAllocations, 0, "every event was freed")
    }

    func testShouldReadOneEventPerElementAskedFor() async throws {
        let fake = FakeSubscriptionCalls(steps: [.event(.checkpoint(1)), .event(.checkpoint(2)), .event(.checkpoint(3))])
        let subscription = subscription(fake)
        var iterator = subscription.makeAsyncIterator()

        _ = try await iterator.next()
        _ = try await iterator.next()

        XCTAssertEqual(fake.nextCount, 2, "nothing is read ahead of the consumer")
    }

    func testShouldRunTheBlockingReadOnTheSubscriptionQueueNotTheCooperativePool() async throws {
        let fake = FakeSubscriptionCalls(steps: [.event(.checkpoint(1))])
        let subscription = subscription(fake)
        var iterator = subscription.makeAsyncIterator()

        _ = try await iterator.next()

        XCTAssertEqual(fake.nextQueueLabels, ["org.dash.swift-dash-sdk.event-subscription"])
    }

    func testShouldThrowTheSDKErrorWithItsCodeAndThenEnd() async throws {
        let fake = FakeSubscriptionCalls(steps: [
            .event(.checkpoint(9)),
            .error(code: 5, message: "subscribeToEvents requires protocol version 16"),
        ])
        let subscription = subscription(fake)
        var iterator = subscription.makeAsyncIterator()

        let first = try await iterator.next()
        XCTAssertEqual(first, .checkpoint(blockHeight: 9))
        do {
            _ = try await iterator.next()
            XCTFail("expected the SDK's error")
        } catch let error as SDKError {
            guard case .protocolError(let message) = error else {
                return XCTFail("expected protocolError, got \(error)")
            }
            XCTAssertEqual(message, "subscribeToEvents requires protocol version 16")
            XCTAssertEqual(error.resultCode, 5)
        }
        let afterError = try await iterator.next()
        XCTAssertNil(afterError, "an ended subscription reads nothing more")
        XCTAssertEqual(fake.nextCount, 2, "no read after the error")
        XCTAssertEqual(try subscription.resumeHeight, 10, "readable after an error")
        XCTAssertEqual(fake.freedErrors, 1)
        XCTAssertEqual(fake.liveAllocations, 0)
    }

    func testShouldEndABlockedReadNormallyOnAnExplicitCancel() async throws {
        let fake = FakeSubscriptionCalls(steps: [.event(.checkpoint(5)), .blockUntilCancelled])
        let subscription = subscription(fake)
        let reader = Task {
            var events: [PlatformEvent] = []
            for try await event in subscription {
                events.append(event)
            }
            return events
        }

        try await fake.waitUntilAReadIsBlocked()
        XCTAssertEqual(try subscription.resumeHeight, 6, "readable while a read waits")
        subscription.cancel()
        let events = try await reader.value

        XCTAssertEqual(events, [.checkpoint(blockHeight: 5)])
        XCTAssertEqual(try subscription.resumeHeight, 6, "readable after a cancel")
        XCTAssertGreaterThanOrEqual(fake.cancelCount, 1)
        XCTAssertEqual(fake.violations, [])
    }

    func testShouldCancelABlockedReadWhenTheReadingTaskIsCancelled() async throws {
        let fake = FakeSubscriptionCalls(steps: [.blockUntilCancelled])
        let subscription = subscription(fake)
        let reader = Task {
            var count = 0
            for try await _ in subscription {
                count += 1
            }
            return count
        }

        try await fake.waitUntilAReadIsBlocked()
        reader.cancel()
        let count = try await reader.value

        XCTAssertEqual(count, 0, "the sequence ended without an error")
        XCTAssertGreaterThanOrEqual(fake.cancelCount, 1)
        XCTAssertEqual(fake.violations, [])
    }

    func testShouldCancelTheSubscriptionWhenALoopBreaksEarly() async throws {
        let fake = FakeSubscriptionCalls(steps: [.event(.checkpoint(1)), .event(.checkpoint(2))])
        let subscription = subscription(fake)

        for try await _ in subscription {
            break
        }

        XCTAssertEqual(fake.cancelCount, 1)
        XCTAssertEqual(fake.nextCount, 1)
        var iterator = subscription.makeAsyncIterator()
        let next = try await iterator.next()
        XCTAssertNil(next, "a cancelled subscription ends at once")
    }

    func testShouldDestroyTheHandleOnlyAfterABlockedReadReturns() async throws {
        let fake = FakeSubscriptionCalls(steps: [.blockUntilCancelled])
        var subscription: PlatformEventSubscription? = subscription(fake)
        let reader = Task { [subscription = subscription!] in
            for try await _ in subscription {}
        }
        subscription = nil

        try await fake.waitUntilAReadIsBlocked()
        XCTAssertEqual(fake.destroyCount, 0, "a read in progress holds the subscription")
        reader.cancel()
        try await reader.value
        try await fake.waitUntilDestroyed()

        XCTAssertEqual(fake.destroyCount, 1)
        XCTAssertEqual(fake.violations, [], "no call reached the handle after it was destroyed")
    }

    func testShouldDestroyTheHandleOnceWhenNeverRead() {
        let fake = FakeSubscriptionCalls(steps: [])
        var subscription: PlatformEventSubscription? = subscription(fake)
        XCTAssertNotNil(subscription)
        subscription = nil

        XCTAssertEqual(fake.destroyCount, 1)
        XCTAssertEqual(fake.nextCount, 0)
        XCTAssertEqual(fake.violations, [])
    }

    func testShouldThrowAResumeHeightError() {
        let fake = FakeSubscriptionCalls(steps: [])
        fake.resumeHeightError = (code: 99, message: "panic in dash_sdk_subscription_resume_height")
        let subscription = subscription(fake)

        XCTAssertThrowsError(try subscription.resumeHeight) { error in
            XCTAssertEqual((error as? SDKError)?.resultCode, 99)
        }
        XCTAssertEqual(fake.freedErrors, 1)
    }
}

// MARK: - Opening

/// `SDK.subscribeToEvents` passes its arguments to `dash_sdk_subscription_open` and takes the
/// handle it returns. Runs over the FFI mock SDK, so nothing reaches a network.
final class PlatformEventSubscriptionOpenTests: XCTestCase {

    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    func testShouldOpenWithTheFiltersStartHeightAndSettingsGiven() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let fake = FakeSubscriptionCalls(steps: [])

        let subscription = try await sdk.subscribeToEvents(
            filters: [.documents(DocumentEventFilter(dataContractId: "C"))],
            fromBlockHeight: beyondDouble,
            config: PlatformEventSubscriptionConfig(sources: 2),
            calls: fake)

        let open = try XCTUnwrap(fake.opened)
        XCTAssertEqual(open.filtersJSON, #"[{"documents":{"dataContractId":"C"}}]"#)
        XCTAssertTrue(open.hasFromBlockHeight)
        XCTAssertEqual(open.fromBlockHeight, beyondDouble)
        XCTAssertEqual(open.config?.has_sources, true)
        XCTAssertEqual(open.config?.sources, 2)
        XCTAssertEqual(open.config?.has_idle_timeout_ms, false)
        withExtendedLifetime(subscription) {}
    }

    func testShouldOpenLiveWithTheSDKDefaultsWhenNoHeightOrSettingsAreGiven() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let fake = FakeSubscriptionCalls(steps: [])

        _ = try await sdk.subscribeToEvents(
            filters: [.addresses(AddressEventFilter(addresses: ["a"]))],
            fromBlockHeight: nil,
            config: nil,
            calls: fake)

        let open = try XCTUnwrap(fake.opened)
        XCTAssertFalse(open.hasFromBlockHeight)
        XCTAssertNil(open.config, "a nil config passes a null pointer")
    }

    func testShouldThrowTheOpenErrorWithItsCode() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let fake = FakeSubscriptionCalls(steps: [])
        fake.openError = (code: 5, message: "subscribeToEvents requires protocol version 16")

        do {
            _ = try await sdk.subscribeToEvents(
                filters: [.documents(DocumentEventFilter(dataContractId: "C"))],
                fromBlockHeight: nil, config: nil, calls: fake)
            XCTFail("expected the SDK's error")
        } catch let error as SDKError {
            XCTAssertEqual(error.resultCode, 5)
        }
        XCTAssertEqual(fake.freedErrors, 1)
        XCTAssertEqual(fake.destroyCount, 0, "no handle was made")
    }

    func testShouldRefuseClauseTextHoldingANulBeforeOpening() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let fake = FakeSubscriptionCalls(steps: [])
        let match = DocumentEventActionMatch(action: .create, newDocumentWhereJSON: "[\u{0}]")

        do {
            _ = try await sdk.subscribeToEvents(
                filters: [.documents(DocumentEventFilter(dataContractId: "C", actions: [match]))],
                fromBlockHeight: nil, config: nil, calls: fake)
            XCTFail("expected invalidParameter")
        } catch SDKError.invalidParameter {
        }
        XCTAssertNil(fake.opened)
    }
}

// MARK: - Fakes

/// A C event for the fake to hand out, in the layout `dash_sdk_subscription_next` writes.
enum FakeEvent {
    case stateTransition(
        blockHeight: UInt64, blockTimeMs: UInt64, protocolVersion: UInt32, hash: [UInt8],
        transition: [UInt8], matchedFilters: [UInt32], matchedBatchPositions: [UInt32])
    case checkpoint(UInt64)
    case interrupted
    case resumed
    case cancelled

    /// A heap event; free it with ``free(_:)``. Empty lists are null with count 0.
    func allocate() -> UnsafeMutablePointer<DashSDKSubscriptionEvent> {
        var event = DashSDKSubscriptionEvent()
        switch self {
        case .stateTransition(let height, let time, let version, let hash, let transition, let filters, let positions):
            event.kind = SubscriptionEventKindStateTransition
            event.block_height = height
            event.block_time_ms = time
            event.protocol_version = version
            withUnsafeMutableBytes(of: &event.state_transition_hash) { buffer in
                buffer.copyBytes(from: hash)
            }
            (event.state_transition, event.state_transition_len) = Self.buffer(transition)
            (event.matched_filters, event.matched_filters_count) = Self.buffer(filters)
            (event.matched_batch_positions, event.matched_batch_positions_count) = Self.buffer(positions)
        case .checkpoint(let height):
            event.kind = SubscriptionEventKindCheckpoint
            event.block_height = height
        case .interrupted:
            event.kind = SubscriptionEventKindInterrupted
        case .resumed:
            event.kind = SubscriptionEventKindResumed
        case .cancelled:
            event.kind = SubscriptionEventKindCancelled
        }
        let pointer = UnsafeMutablePointer<DashSDKSubscriptionEvent>.allocate(capacity: 1)
        pointer.initialize(to: event)
        return pointer
    }

    static func free(_ event: UnsafeMutablePointer<DashSDKSubscriptionEvent>) {
        event.pointee.state_transition?.deallocate()
        event.pointee.matched_filters?.deallocate()
        event.pointee.matched_batch_positions?.deallocate()
        event.deinitialize(count: 1)
        event.deallocate()
    }

    private static func buffer<T>(_ values: [T]) -> (UnsafeMutablePointer<T>?, UInt) {
        guard !values.isEmpty else { return (nil, 0) }
        let pointer = UnsafeMutablePointer<T>.allocate(capacity: values.count)
        pointer.initialize(from: values, count: values.count)
        return (pointer, UInt(values.count))
    }
}

/// A fake of the five subscription calls (and the two frees) that behaves as the C contract
/// says: a cancelled subscription returns the cancelled outcome on every later read, a blocked
/// read returns once cancelled, and it records any call that reaches the handle after
/// `destroy`, and any two reads at once.
final class FakeSubscriptionCalls: PlatformEventSubscriptionCalls, @unchecked Sendable {
    // `@unchecked`: every mutable field is read and written under `condition`.

    enum Step {
        case event(FakeEvent)
        case error(code: UInt32, message: String)
        /// Block, as a stream with nothing to send does, until the subscription is cancelled.
        case blockUntilCancelled
    }

    struct Open {
        let filtersJSON: String
        let hasFromBlockHeight: Bool
        let fromBlockHeight: UInt64
        let config: DashSDKSubscriptionConfig?
    }

    let handle = OpaquePointer(bitPattern: 0xD0D0)!

    private let condition = NSCondition()
    private var steps: [Step]
    private var cancelled = false
    private var destroyed = false
    private var reading = 0
    private var resumeHeightValue: UInt64 = 1
    private var _nextCount = 0
    private var _cancelCount = 0
    private var _destroyCount = 0
    private var _freedErrors = 0
    private var _liveAllocations = 0
    private var _violations: [String] = []
    private var _nextQueueLabels: [String] = []
    private var _opened: Open?
    private var _openError: (code: UInt32, message: String)?
    private var _resumeHeightError: (code: UInt32, message: String)?
    private var blockedReads = 0

    init(steps: [Step]) {
        self.steps = steps
    }

    private func locked<T>(_ body: () -> T) -> T {
        condition.lock()
        defer { condition.unlock() }
        return body()
    }

    var nextCount: Int { locked { _nextCount } }
    var cancelCount: Int { locked { _cancelCount } }
    var destroyCount: Int { locked { _destroyCount } }
    var freedErrors: Int { locked { _freedErrors } }
    var liveAllocations: Int { locked { _liveAllocations } }
    var violations: [String] { locked { _violations } }
    var nextQueueLabels: [String] { locked { _nextQueueLabels } }
    var opened: Open? { locked { _opened } }
    var openError: (code: UInt32, message: String)? {
        get { locked { _openError } }
        set { locked { _openError = newValue } }
    }
    var resumeHeightError: (code: UInt32, message: String)? {
        get { locked { _resumeHeightError } }
        set { locked { _resumeHeightError = newValue } }
    }

    /// Wait (off the cooperative pool) until a read blocks.
    func waitUntilAReadIsBlocked() async throws {
        try await waitFor("a blocked read") { self.blockedReads > 0 }
    }

    /// Wait until the handle is destroyed.
    func waitUntilDestroyed() async throws {
        try await waitFor("destroy") { self._destroyCount > 0 }
    }

    private func waitFor(_ what: String, _ predicate: @escaping @Sendable () -> Bool) async throws {
        let met: Bool = await withCheckedContinuation { continuation in
            DispatchQueue.global().async {
                self.condition.lock()
                defer { self.condition.unlock() }
                let deadline = Date().addingTimeInterval(5)
                while !predicate() {
                    if !self.condition.wait(until: deadline) { break }
                }
                continuation.resume(returning: predicate())
            }
        }
        if !met {
            throw TimedOut(what: what)
        }
    }

    struct TimedOut: Error, CustomStringConvertible {
        let what: String
        var description: String { "timed out waiting for \(what)" }
    }

    private func checkAlive(_ call: String) {
        if destroyed {
            _violations.append("\(call) after destroy")
        }
    }

    private func error(code: UInt32, message: String) -> UnsafeMutablePointer<DashSDKError> {
        var error = DashSDKError()
        error.code = DashSDKErrorCode(rawValue: code)
        error.message = strdup(message)
        let pointer = UnsafeMutablePointer<DashSDKError>.allocate(capacity: 1)
        pointer.initialize(to: error)
        _liveAllocations += 1
        return pointer
    }

    private func result(event: FakeEvent) -> DashSDKResult {
        var result = DashSDKResult()
        result.data_type = DashSDKFFI.SubscriptionEvent
        result.data = UnsafeMutableRawPointer(event.allocate())
        _liveAllocations += 1
        return result
    }

    func open(
        sdk: OpaquePointer,
        filtersJSON: UnsafePointer<CChar>,
        hasFromBlockHeight: Bool,
        fromBlockHeight: UInt64,
        config: UnsafePointer<DashSDKSubscriptionConfig>?
    ) -> DashSDKResult {
        locked {
            _opened = Open(
                filtersJSON: String(cString: filtersJSON),
                hasFromBlockHeight: hasFromBlockHeight,
                fromBlockHeight: fromBlockHeight,
                config: config?.pointee)
            var result = DashSDKResult()
            if let openError = _openError {
                result.error = error(code: openError.code, message: openError.message)
            } else {
                result.data_type = ResultSubscriptionHandle
                result.data = UnsafeMutableRawPointer(handle)
            }
            return result
        }
    }

    func next(_ subscription: OpaquePointer) -> DashSDKResult {
        condition.lock()
        defer { condition.unlock() }
        checkAlive("next")
        _nextCount += 1
        _nextQueueLabels.append(String(cString: __dispatch_queue_get_label(nil)))
        reading += 1
        defer { reading -= 1 }
        if reading > 1 {
            _violations.append("two reads at once")
        }
        if cancelled {
            return result(event: .cancelled)
        }
        guard !steps.isEmpty else {
            return waitForCancel()
        }
        switch steps.removeFirst() {
        case .event(let event):
            if case .checkpoint(let height) = event {
                resumeHeightValue = height + 1
            }
            return result(event: event)
        case .error(let code, let message):
            var result = DashSDKResult()
            result.error = error(code: code, message: message)
            return result
        case .blockUntilCancelled:
            return waitForCancel()
        }
    }

    /// Called with the lock held.
    private func waitForCancel() -> DashSDKResult {
        blockedReads += 1
        condition.broadcast()
        while !cancelled {
            condition.wait()
        }
        return result(event: .cancelled)
    }

    func cancel(_ subscription: OpaquePointer) {
        locked {
            checkAlive("cancel")
            _cancelCount += 1
            cancelled = true
            condition.broadcast()
        }
    }

    func resumeHeight(
        _ subscription: OpaquePointer, _ height: UnsafeMutablePointer<UInt64>
    ) -> UnsafeMutablePointer<DashSDKError>? {
        locked {
            checkAlive("resumeHeight")
            if let failure = _resumeHeightError {
                return error(code: failure.code, message: failure.message)
            }
            height.pointee = resumeHeightValue
            return nil
        }
    }

    func destroy(_ subscription: OpaquePointer) {
        locked {
            checkAlive("destroy")
            if reading > 0 {
                _violations.append("destroy during a read")
            }
            _destroyCount += 1
            destroyed = true
            cancelled = true
            condition.broadcast()
        }
    }

    func freeEvent(_ event: UnsafeMutablePointer<DashSDKSubscriptionEvent>) {
        FakeEvent.free(event)
        locked { _liveAllocations -= 1 }
    }

    func freeError(_ error: UnsafeMutablePointer<DashSDKError>) {
        free(error.pointee.message)
        error.deinitialize(count: 1)
        error.deallocate()
        locked {
            _freedErrors += 1
            _liveAllocations -= 1
        }
    }
}
