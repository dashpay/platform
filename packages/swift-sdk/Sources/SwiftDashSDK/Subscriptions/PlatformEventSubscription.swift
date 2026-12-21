import Foundation
import Synchronization
import DashSDKFFI

/// An open event subscription (protocol version 16), read as an `AsyncSequence` of
/// ``PlatformEvent``s:
///
/// ```swift
/// let subscription = try await sdk.subscribeToEvents(filters: [.documents(filter)])
/// for try await event in subscription {
///     if case .checkpoint = event { save(try subscription.resumeHeight) }
/// }
/// ```
///
/// Thin bindings over the Rust SDK's `StateTransitionSubscription`
/// (`dash_sdk_subscription_*`), which decides everything: the sources, reconnects, proofs, what
/// a checkpoint means and when the subscription is interrupted.
///
/// **Reading.** Each element is one blocking `dash_sdk_subscription_next`, run on this
/// subscription's own serial dispatch queue, never on Swift concurrency's cooperative pool. An
/// element is read only when the loop asks for it, so a slow consumer slows the read and
/// nothing is buffered here. One read runs at a time: two loops over one subscription take
/// turns.
///
/// **Ending.** The sequence ends without an error after ``cancel()``, after the task reading
/// it is cancelled, and once a loop over it ends early (`break`, `return`): each of these
/// cancels the subscription, and a read blocked in Rust returns promptly. Cancelling is final.
/// An error of the Rust SDK ends the sequence by throwing it as ``SDKError``, its
/// `DashSDKErrorCode` kept (``SDKError/resultCode``): below protocol version 16 the Rust SDK
/// refuses with `ProtocolVersionNotActive`, which arrives as ``SDKError/protocolError(_:)``
/// (code 5), or ``SDKError/networkError(_:)`` when the network's version could not be read.
/// The Rust SDK's errors are terminal: open a new subscription from ``resumeHeight``.
///
/// **Resuming.** ``resumeHeight`` is readable at any time, after a cancel or an error
/// included: save it and pass it as `fromBlockHeight` to continue after a restart.
///
/// The native handle is freed when the last reference to this object goes, which a read in
/// progress holds: nothing is freed under a call.
public final class PlatformEventSubscription: AsyncSequence, @unchecked Sendable {
    // `@unchecked` because the C handle is not `Sendable`; sharing it is safe because the FFI
    // says `dash_sdk_subscription_cancel` and `dash_sdk_subscription_resume_height` may run on
    // any thread at any time, every `dash_sdk_subscription_next` here runs on `queue` (one at a
    // time), and `dash_sdk_subscription_destroy` runs only in `deinit`, when no call can be in
    // flight because every call holds `self`. Every other stored value is `Sendable`.

    public typealias Element = PlatformEvent

    private let handle: OpaquePointer
    private let calls: any PlatformEventSubscriptionCalls
    /// Runs the blocking reads, one at a time, off the cooperative pool.
    private let queue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.event-subscription", qos: .userInitiated)
    /// Set once a read returned the cancelled outcome or an error: later reads return `nil`
    /// without calling Rust.
    private let ended = Mutex(false)

    /// Take ownership of `handle`, from `dash_sdk_subscription_open`. `deinit` destroys it.
    init(handle: OpaquePointer, calls: any PlatformEventSubscriptionCalls) {
        self.handle = handle
        self.calls = calls
    }

    deinit {
        calls.destroy(handle)
    }

    /// Cancel the subscription. Returns at once, from any thread: a read blocked on it returns,
    /// and the sequence ends without an error. Its streams are closed then, while
    /// ``resumeHeight`` stays readable for as long as this object lives. Calling it again does
    /// nothing.
    public func cancel() {
        calls.cancel(handle)
    }

    /// The height to open the next subscription from: the highest checkpoint + 1, at first the
    /// height the subscription started at. It never goes down. While a read is waiting it gives
    /// the value as of the last read that finished.
    public var resumeHeight: UInt64 {
        get throws {
            var height: UInt64 = 0
            if let error = calls.resumeHeight(handle, &height) {
                let sdkError = SDKError.fromDashSDKError(error.pointee)
                calls.freeError(error)
                throw sdkError
            }
            return height
        }
    }

    public struct AsyncIterator: AsyncIteratorProtocol, Sendable {
        fileprivate let scope: IterationScope

        public mutating func next() async throws -> PlatformEvent? {
            try await scope.subscription.nextEvent()
        }
    }

    /// An iterator over the events. Once every copy of it is released (a loop that ended,
    /// early or not), the subscription is cancelled.
    public func makeAsyncIterator() -> AsyncIterator {
        AsyncIterator(scope: IterationScope(subscription: self))
    }

    /// The next event, or `nil` once the subscription was cancelled or failed. Cancelling the
    /// calling task cancels the subscription.
    func nextEvent() async throws -> PlatformEvent? {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                queue.async {
                    continuation.resume(with: Result { try self.readNext() })
                }
            }
        } onCancel: {
            cancel()
        }
    }

    /// One blocking read, on `queue`.
    private func readNext() throws -> PlatformEvent? {
        if ended.withLock({ $0 }) {
            return nil
        }
        do {
            switch try consumeNext(calls.next(handle)) {
            case .event(let event):
                return event
            case .cancelled:
                ended.withLock { $0 = true }
                return nil
            }
        } catch {
            ended.withLock { $0 = true }
            throw error
        }
    }

    /// The outcome `result` carries; frees what it holds on every path.
    private func consumeNext(_ result: DashSDKResult) throws -> PlatformEventOutcome {
        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            calls.freeError(error)
            throw sdkError
        }
        guard let data = result.data else {
            throw SDKError.internalError("dash_sdk_subscription_next returned no event")
        }
        let event = data.assumingMemoryBound(to: DashSDKSubscriptionEvent.self)
        defer { calls.freeEvent(event) }
        return try PlatformEventOutcome(ffi: event.pointee)
    }

    /// A subscription from `dash_sdk_subscription_open`'s result; frees an error on the way.
    static func opened(
        _ result: DashSDKResult, calls: any PlatformEventSubscriptionCalls
    ) throws -> PlatformEventSubscription {
        if let error = result.error {
            let sdkError = SDKError.fromDashSDKError(error.pointee)
            calls.freeError(error)
            throw sdkError
        }
        guard let data = result.data else {
            throw SDKError.internalError("dash_sdk_subscription_open returned no handle")
        }
        return PlatformEventSubscription(handle: OpaquePointer(data), calls: calls)
    }
}

/// What an iterator holds: when its last copy goes, the loop over the subscription is over.
private final class IterationScope: Sendable {
    let subscription: PlatformEventSubscription

    init(subscription: PlatformEventSubscription) {
        self.subscription = subscription
    }

    deinit {
        subscription.cancel()
    }
}

/// The C calls a subscription makes. The SDK uses ``LivePlatformEventSubscriptionCalls``;
/// tests put a fake behind it, since no network serves a stream to them.
protocol PlatformEventSubscriptionCalls: Sendable {
    func open(
        sdk: OpaquePointer,
        filtersJSON: UnsafePointer<CChar>,
        hasFromBlockHeight: Bool,
        fromBlockHeight: UInt64,
        config: UnsafePointer<DashSDKSubscriptionConfig>?
    ) -> DashSDKResult
    func next(_ subscription: OpaquePointer) -> DashSDKResult
    func cancel(_ subscription: OpaquePointer)
    func resumeHeight(
        _ subscription: OpaquePointer, _ height: UnsafeMutablePointer<UInt64>
    ) -> UnsafeMutablePointer<DashSDKError>?
    func destroy(_ subscription: OpaquePointer)
    func freeEvent(_ event: UnsafeMutablePointer<DashSDKSubscriptionEvent>)
    func freeError(_ error: UnsafeMutablePointer<DashSDKError>)
}

/// The rs-sdk-ffi functions.
struct LivePlatformEventSubscriptionCalls: PlatformEventSubscriptionCalls {
    func open(
        sdk: OpaquePointer,
        filtersJSON: UnsafePointer<CChar>,
        hasFromBlockHeight: Bool,
        fromBlockHeight: UInt64,
        config: UnsafePointer<DashSDKSubscriptionConfig>?
    ) -> DashSDKResult {
        dash_sdk_subscription_open(sdk, filtersJSON, hasFromBlockHeight, fromBlockHeight, config)
    }

    func next(_ subscription: OpaquePointer) -> DashSDKResult {
        dash_sdk_subscription_next(subscription)
    }

    func cancel(_ subscription: OpaquePointer) {
        dash_sdk_subscription_cancel(subscription)
    }

    func resumeHeight(
        _ subscription: OpaquePointer, _ height: UnsafeMutablePointer<UInt64>
    ) -> UnsafeMutablePointer<DashSDKError>? {
        dash_sdk_subscription_resume_height(subscription, height)
    }

    func destroy(_ subscription: OpaquePointer) {
        dash_sdk_subscription_destroy(subscription)
    }

    func freeEvent(_ event: UnsafeMutablePointer<DashSDKSubscriptionEvent>) {
        dash_sdk_subscription_event_free(event)
    }

    func freeError(_ error: UnsafeMutablePointer<DashSDKError>) {
        dash_sdk_error_free(error)
    }
}

extension SDK {
    /// Subscribe to committed state transitions that match any of `filters`
    /// (`Sdk::subscribe_to_events`, protocol version 16). Waits while the Rust SDK checks the
    /// network and opens the first stream, on the SDK's query queue: a request it refuses
    /// fails here, as ``SDKError`` with its code kept.
    ///
    /// - Parameters:
    ///   - filters: The filters, 1 to 16 as the Rust SDK takes them; it refuses any other count
    ///     and any combination it does not take.
    ///   - fromBlockHeight: Scan from this height (inclusive), typically a saved
    ///     ``PlatformEventSubscription/resumeHeight``. `nil` starts live, from the block after
    ///     the newest one a proved read shows.
    ///   - config: Settings to change; `nil` (or a field left `nil`) keeps the Rust SDK's
    ///     defaults.
    /// - Returns: The subscription, read with `for try await`. The subscription keeps its own
    ///   share of the native SDK, so it works on after this `SDK` is released.
    public func subscribeToEvents(
        filters: [PlatformEventFilter],
        fromBlockHeight: UInt64? = nil,
        config: PlatformEventSubscriptionConfig? = nil
    ) async throws -> PlatformEventSubscription {
        try await subscribeToEvents(
            filters: filters,
            fromBlockHeight: fromBlockHeight,
            config: config,
            calls: LivePlatformEventSubscriptionCalls()
        )
    }

    /// ``subscribeToEvents(filters:fromBlockHeight:config:)`` over `calls`.
    func subscribeToEvents(
        filters: [PlatformEventFilter],
        fromBlockHeight: UInt64?,
        config: PlatformEventSubscriptionConfig?,
        calls: any PlatformEventSubscriptionCalls
    ) async throws -> PlatformEventSubscription {
        let filtersJSON = PlatformEventFilter.json(filters)
        return try await performBlockingQuery { handle in
            try withDecisionProposalCString(
                filtersJSON, field: "filters", invalid: SDKError.invalidParameter
            ) { filtersPtr in
                // `withDecisionProposalCString` passes nil only for a nil string.
                guard let filtersPtr else {
                    throw SDKError.invalidParameter("filters are missing")
                }
                let open = { (config: UnsafePointer<DashSDKSubscriptionConfig>?) in
                    calls.open(
                        sdk: handle,
                        filtersJSON: filtersPtr,
                        hasFromBlockHeight: fromBlockHeight != nil,
                        fromBlockHeight: fromBlockHeight ?? 0,
                        config: config
                    )
                }
                let result: DashSDKResult
                if let config {
                    result = withUnsafePointer(to: config.ffi) { open($0) }
                } else {
                    result = open(nil)
                }
                return try PlatformEventSubscription.opened(result, calls: calls)
            }
        }
    }
}
