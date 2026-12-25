import Foundation
import SwiftUI
import SwiftDashSDK

/// State of the Live Events screen: one event subscription (`SDK.subscribeToEvents`, protocol
/// version 16) at a time, its events as rows, its resume height, and the resume height saved
/// per filter so a later run can continue from it. The Rust SDK decides what is delivered and
/// when; this keeps what the screen shows.
@MainActor
final class LiveEventsViewModel: ObservableObject {
    /// One delivered event, as the list shows it.
    struct Row: Identifiable, Equatable {
        let id: Int
        let kind: String
        let height: UInt64?
        /// The transition hash, hex.
        let hash: String?
        let matchedFilters: [UInt32]
        /// The decoded transition's kind name, when it decodes.
        let detail: String?
    }

    /// What one run watches: its filters, and the name its resume height is saved under.
    struct Target: Equatable {
        let filters: [PlatformEventFilter]
        /// Network and filter, for example `Testnet/documents/<contract>/note`.
        let key: String

        /// How many addresses the filters name.
        var addressCount: Int {
            filters.reduce(0) { count, filter in
                if case .addresses(let addresses) = filter { return count + addresses.addresses.count }
                return count
            }
        }
    }

    @Published private(set) var rows: [Row] = []
    @Published private(set) var isRunning = false
    @Published private(set) var status: String?
    @Published private(set) var resumeHeight: UInt64?
    @Published private(set) var errorMessage: String?
    /// What the running (or last) subscription was started with.
    @Published private(set) var watching: Target?

    /// The screen keeps the newest rows only; the subscription itself buffers nothing.
    private static let maxRows = 200
    private static let savedHeightsKey = "liveEvents.savedResumeHeights"

    private var subscription: PlatformEventSubscription?
    private var readTask: Task<Void, Never>?
    /// Bumped by every start, so a run that is ending writes nothing over a newer one.
    private var generation = 0
    private var nextRowId = 0

    /// The resume height saved for `target`, if any.
    func savedHeight(for target: Target) -> UInt64? {
        let saved = UserDefaults.standard.dictionary(forKey: Self.savedHeightsKey) as? [String: String]
        return saved?[target.key].flatMap(UInt64.init)
    }

    private func save(_ height: UInt64, for target: Target) {
        var saved = UserDefaults.standard.dictionary(forKey: Self.savedHeightsKey) as? [String: String] ?? [:]
        saved[target.key] = String(height)
        UserDefaults.standard.set(saved, forKey: Self.savedHeightsKey)
    }

    /// Open a subscription to `target` on `sdk`, live or from `fromBlockHeight`, and read it
    /// until ``stop()``, an error, or a newer start.
    func start(sdk: SDK, target: Target, fromBlockHeight: UInt64?) {
        stop()
        generation += 1
        let run = generation
        rows = []
        errorMessage = nil
        resumeHeight = nil
        isRunning = true
        watching = target
        status = fromBlockHeight.map { "Opening from height \($0)" } ?? "Opening live"
        readTask = Task {
            var opened: PlatformEventSubscription?
            do {
                let subscription = try await sdk.subscribeToEvents(
                    filters: target.filters, fromBlockHeight: fromBlockHeight)
                opened = subscription
                guard run == generation, !Task.isCancelled else {
                    // Stopped (or replaced) while the open was still waiting.
                    subscription.cancel()
                    finish(run: run, target: target, subscription: subscription, error: nil)
                    return
                }
                self.subscription = subscription
                status = "Streaming"
                resumeHeight = try? subscription.resumeHeight
                for try await event in subscription {
                    guard run == generation else { break }
                    show(event)
                    let height = try? subscription.resumeHeight
                    resumeHeight = height
                    if case .checkpoint = event, let height {
                        save(height, for: target)
                    }
                }
                finish(run: run, target: target, subscription: subscription, error: nil)
            } catch {
                finish(run: run, target: target, subscription: opened, error: error)
            }
        }
    }

    /// Cancel the running subscription: its blocked read returns and the run ends.
    func stop() {
        subscription?.cancel()
        readTask?.cancel()
    }

    private func finish(
        run: Int, target: Target, subscription: PlatformEventSubscription?, error: Error?
    ) {
        // The resume height is readable after a cancel or an error: that is when it is saved.
        if let subscription, let height = try? subscription.resumeHeight {
            save(height, for: target)
            if run == generation {
                resumeHeight = height
            }
        }
        guard run == generation else { return }
        self.subscription = nil
        readTask = nil
        isRunning = false
        if let error {
            status = "Ended with an error"
            errorMessage = Self.describe(error)
        } else {
            status = "Stopped"
        }
    }

    private func show(_ event: PlatformEvent) {
        let row: Row
        switch event {
        case .stateTransition(let transition):
            row = Row(
                id: nextRowId,
                kind: "State transition",
                height: transition.blockHeight,
                hash: transition.stateTransitionHash.map { String(format: "%02x", $0) }.joined(),
                matchedFilters: transition.matchedFilters,
                detail: try? transition.parsedStateTransition().kindName)
        case .checkpoint(let blockHeight):
            row = Row(id: nextRowId, kind: "Checkpoint", height: blockHeight, hash: nil, matchedFilters: [], detail: nil)
        case .interrupted:
            status = "Interrupted: no source can stream; read another way until resumed"
            row = Row(id: nextRowId, kind: "Interrupted", height: nil, hash: nil, matchedFilters: [], detail: nil)
        case .resumed:
            status = "Streaming"
            row = Row(id: nextRowId, kind: "Resumed", height: nil, hash: nil, matchedFilters: [], detail: nil)
        }
        nextRowId += 1
        rows.insert(row, at: 0)
        if rows.count > Self.maxRows {
            rows.removeLast(rows.count - Self.maxRows)
        }
    }

    /// The error as the SDK gave it, with its `DashSDKErrorCode` so a protocol version refusal
    /// (code 5 below protocol version 16) can be told apart.
    static func describe(_ error: Error) -> String {
        guard let sdkError = error as? SDKError else { return error.localizedDescription }
        let code = sdkError.resultCode.map { " (code \($0))" } ?? ""
        return sdkError.localizedDescription + code
    }
}
