import Foundation

/// The stops of the searches for post-quantum addresses that one
/// `DashSdkAddresses` instance runs, by the id JavaScript made for each
/// (`src/internal/post-quantum-discovery.ts`).
///
/// `begin` runs as the module takes the call, before the search starts, and
/// React Native hands the module its calls in order: a stop JavaScript sends
/// after the call always finds the search. The stop is freed with its last
/// reference, once the search returned and `end` ran.
final class DashSdkPostQuantumDiscoveries: @unchecked Sendable {
    // `@unchecked`: every stored value is read and written under `lock`.
    private let lock = NSLock()
    private var stops: [String: P2pqkhDiscoveryStop] = [:]
    private var invalidated = false

    /// The stop of the search `id`, to hand to the SDK. Already stopped once
    /// the module was invalidated.
    func begin(_ id: String) -> P2pqkhDiscoveryStop {
        let stop = P2pqkhDiscoveryStop()
        lock.withLock {
            if invalidated {
                stop.stop()
            } else {
                stops[id] = stop
            }
        }
        return stop
    }

    /// The search `id` returned.
    func end(_ id: String) {
        lock.withLock { stops[id] = nil }
    }

    /// Stops the search `id`. An id that names none is ignored.
    func stop(_ id: String) {
        lock.withLock { stops[id] }?.stop()
    }

    /// Stops every search, and each one that begins from now on: nobody is
    /// left to stop them, and a search holds the wallet's seed.
    func invalidate() {
        let running = lock.withLock {
            invalidated = true
            return Array(stops.values)
        }
        running.forEach { $0.stop() }
    }
}
