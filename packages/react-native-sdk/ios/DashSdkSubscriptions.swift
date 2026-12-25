import Foundation

/// Why this glue cancelled a subscription, as its `ended` event reports it.
enum DashSdkSubscriptionCancel: String, Sendable {
    /// JavaScript's `remove()` (`cancelSubscription`), or the module's teardown.
    case removed
    /// The subscription's manager began to close.
    case managerClosed
}

/// The window of one event between a subscription's reader and JavaScript.
/// The reader emits an event, then waits here until JavaScript has
/// acknowledged it (`acknowledgeSubscriptionEvent`) or the subscription is
/// stopped, and only then reads the next one from the SDK. The Swift SDK
/// reads Rust only when asked, so nothing queues anywhere between Rust and
/// the listener. An acknowledgement that arrives before the reader waits is
/// kept; a second one is not counted twice.
final class DashSdkSubscriptionCredit: @unchecked Sendable {
    // `@unchecked`: every stored value is read and written under `lock`.
    private let lock = NSLock()
    private var acknowledged = false
    private var stopped = false
    private var waiter: CheckedContinuation<Void, Never>?

    /// Returns once the last event emitted was acknowledged, or at once when stopped.
    func wait() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let now: Bool = lock.withLock {
                if stopped {
                    return true
                }
                if acknowledged {
                    acknowledged = false
                    return true
                }
                waiter = continuation
                return false
            }
            if now {
                continuation.resume()
            }
        }
    }

    func acknowledge() {
        let waiting: CheckedContinuation<Void, Never>? = lock.withLock {
            guard let waiting = waiter else {
                acknowledged = true
                return nil
            }
            waiter = nil
            return waiting
        }
        waiting?.resume()
    }

    /// Ends every wait, this one and each later one.
    func stop() {
        let waiting: CheckedContinuation<Void, Never>? = lock.withLock {
            stopped = true
            let waiting = waiter
            waiter = nil
            return waiting
        }
        waiting?.resume()
    }
}

/// The event subscriptions one `DashSdkPlatform` instance opened, by the id
/// JavaScript gave each (`subscribeToEvents` in `src/platform.ts`).
///
/// Each subscription is read by its own task, which takes one event from
/// the Swift SDK's `PlatformEventSubscription` (each read blocks a dispatch
/// queue of the Swift SDK's, never this task's thread), emits it with the
/// resume height read right after it, and waits for JavaScript's
/// acknowledgement before the next read. When the sequence ends it emits
/// `ended`: `failed` with the SDK's error, or the reason this glue cancelled
/// it.
///
/// What cancels a subscription and releases it: `remove()` in JavaScript
/// (`cancel`, `removed`), its manager's close (the entry's `onClose`,
/// `managerClosed`), and this module's invalidation (`invalidate`: a
/// JavaScript reload or the bridge's teardown, where nothing is reported, as
/// the emit gate is closed by then). The Swift SDK frees the native handle
/// once the reading task has let go of it, which it does promptly after a
/// cancel.
@MainActor
final class DashSdkSubscriptions {
    /// One subscription, from its open to its end.
    private final class Record {
        let managerId: String
        let credit = DashSdkSubscriptionCredit()
        /// Set once the open returned.
        var subscription: PlatformEventSubscription?
        /// Set by the first cancel.
        var cancel: DashSdkSubscriptionCancel?

        init(managerId: String) {
            self.managerId = managerId
        }
    }

    /// Delivers one `NativeSubscriptionEvent` to this instance's JavaScript.
    private let emit: @Sendable (NSDictionary) -> Void

    private var records: [String: Record] = [:]

    /// The managers whose close hook is registered, so each gets one.
    private var watchedManagers: Set<String> = []

    /// Set by `invalidate`: nothing more is opened.
    private var invalidated = false

    nonisolated init(emit: @escaping @Sendable (NSDictionary) -> Void) {
        self.emit = emit
    }

    /// Opens a subscription `id` on `entry`'s SDK and starts reading it.
    /// Returns its first resume height. Refused when `id` is open already, or
    /// once the module is invalidated; and when the manager closes or the
    /// module is invalidated while the open waits, in which case the
    /// subscription that opened is cancelled at once.
    func open(
        _ id: String,
        entry: DashSdkManagerEntry,
        filters: [PlatformEventFilter],
        fromBlockHeight: UInt64?,
        config: PlatformEventSubscriptionConfig?
    ) async throws -> UInt64 {
        if invalidated {
            throw DashSdkBridgeError("the module was invalidated; no subscription is opened")
        }
        if records[id] != nil {
            throw DashSdkBridgeError("subscriptionId names a subscription that is already open")
        }
        let record = Record(managerId: entry.id)
        records[id] = record
        watch(entry)

        let subscription: PlatformEventSubscription
        do {
            subscription = try await entry.sdk.subscribeToEvents(
                filters: filters, fromBlockHeight: fromBlockHeight, config: config)
        } catch {
            forget(id, record)
            throw error
        }
        if let cancel = record.cancel {
            subscription.cancel()
            forget(id, record)
            throw DashSdkBridgeError(cancel == .managerClosed
                ? "the subscription's manager closed while it opened"
                : "the subscription was cancelled while it opened")
        }
        let height: UInt64
        do {
            height = try subscription.resumeHeight
        } catch {
            subscription.cancel()
            forget(id, record)
            throw error
        }
        record.subscription = subscription
        let credit = record.credit
        let emit = self.emit
        Task.detached(priority: .userInitiated) { [weak self] in
            await Self.read(id: id, subscription: subscription, from: height, credit: credit, emit: emit) {
                await self?.finish(id)
            }
        }
        return height
    }

    /// JavaScript took the last event of `id`. An unknown id is ignored.
    func acknowledge(_ id: String) {
        records[id]?.credit.acknowledge()
    }

    /// Cancels `id` (an unknown id is ignored): a read in progress returns,
    /// and the reader ends the subscription with `reason`, unless an earlier
    /// cancel or an error came first.
    func cancel(_ id: String, _ reason: DashSdkSubscriptionCancel) {
        guard let record = records[id] else { return }
        if record.cancel == nil {
            record.cancel = reason
        }
        record.subscription?.cancel()
        record.credit.stop()
    }

    /// Cancels every subscription; later opens are refused.
    func invalidate() {
        invalidated = true
        for id in Array(records.keys) {
            cancel(id, .removed)
        }
        records.removeAll()
    }

    /// Cancels the subscriptions of `entry`'s manager when its close begins,
    /// with one hook per manager.
    private func watch(_ entry: DashSdkManagerEntry) {
        let managerId = entry.id
        guard watchedManagers.insert(managerId).inserted else { return }
        entry.onClose { [weak self] in
            guard let self else { return }
            self.watchedManagers.remove(managerId)
            for (id, record) in self.records where record.managerId == managerId {
                self.cancel(id, .managerClosed)
            }
        }
    }

    private func forget(_ id: String, _ record: Record) {
        if records[id] === record {
            records[id] = nil
        }
    }

    /// The reader is done with `id`: forget it, and give how it was cancelled.
    private func finish(_ id: String) -> DashSdkSubscriptionCancel? {
        records.removeValue(forKey: id)?.cancel
    }

    /// Reads `subscription` to its end, one event per acknowledgement, then
    /// emits `ended` with the reason `finish` gives (`removed` when none:
    /// the Swift SDK ends a sequence without an error only once it was
    /// cancelled, and only this glue cancels it).
    private nonisolated static func read(
        id: String,
        subscription: PlatformEventSubscription,
        from start: UInt64,
        credit: DashSdkSubscriptionCredit,
        emit: @Sendable (NSDictionary) -> Void,
        finish: () async -> DashSdkSubscriptionCancel?
    ) async {
        var height = start
        var failure: Error?
        do {
            for try await event in subscription {
                height = try subscription.resumeHeight
                emit(DashSdkSubscriptionMarshal.event(event, subscriptionId: id, resumeHeight: height) as NSDictionary)
                await credit.wait()
            }
        } catch {
            failure = error
        }
        // Readable after a cancel or an error: the height to save.
        if let final = try? subscription.resumeHeight {
            height = final
        }
        let cancel = await finish()
        let reason = failure != nil ? "failed" : (cancel ?? .removed).rawValue
        emit(DashSdkSubscriptionMarshal.ended(
            subscriptionId: id, reason: reason, resumeHeight: height, error: failure) as NSDictionary)
    }
}
