import Foundation
import DashSDKFFI
import os.log

// MARK: - Data Extensions
extension Data {
  /// Convert Data to Base58 string
  public func toBase58() -> String {
    let alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    var bytes = Array(self)
    var encoded = ""
    var zeroCount = 0

    // Count leading zeros
    for byte in bytes {
      if byte == 0 {
        zeroCount += 1
      } else {
        break
      }
    }

    // Remove leading zeros for processing
    bytes = Array(bytes.dropFirst(zeroCount))

    // Convert bytes to base58
    while !bytes.isEmpty {
      var remainder: UInt = 0
      var newBytes: [UInt8] = []

      for byte in bytes {
        let temp = UInt(byte) + remainder * 256
        remainder = temp % 58
        let quotient = temp / 58
        if !newBytes.isEmpty || quotient > 0 {
          newBytes.append(UInt8(quotient))
        }
      }

      bytes = newBytes
      encoded = String(alphabet[alphabet.index(alphabet.startIndex, offsetBy: Int(remainder))]) + encoded
    }

    // Add '1' for each leading zero byte
    encoded = String(repeating: "1", count: zeroCount) + encoded

    return encoded
  }
}

/// Swift wrapper for the Dash Platform SDK
public final class SDK: @unchecked Sendable {
  public private(set) var handle: OpaquePointer?

  /// The network this SDK instance is connected to
  public private(set) var network: Network = .testnet

  /// Identities operations
  public lazy var identities = Identities(sdk: self)

  /// Address operations (balance, nonce queries)
  public lazy var addresses = Addresses(sdk: self)

  /// Initialize the SDK library (call once at app startup)
  public static func initialize() {
    dash_sdk_init()
  }

  /// Log levels for SDK debugging
  public enum LogLevel: UInt8 {
    case error = 0
    case warn = 1
    case info = 2
    case debug = 3
    case trace = 4
  }

  /// Fixed context provider installed when the Rust SDK is constructed.
  /// Contracts and tokens resolve locally with each of them.
  public enum ContextProviderKind: Sendable {
    /// Quorum keys from the trusted quorum service only.
    case trusted
    /// Quorum keys from a wallet manager's SPV client only: proofs fail until
    /// one serves this SDK and has synced.
    case spv
    /// Quorum keys routed by a `QuorumMode` that can change at run time,
    /// starting in `.auto`. The default.
    case adaptive
  }

  /// Enable logging for gRPC and SDK operations
  /// This will log all network requests, including endpoints being contacted
  public static func enableLogging(level: LogLevel = .debug) {
    dash_sdk_enable_logging(level.rawValue)
    print("🔵 SDK: Logging enabled at level: \(level)")
  }

  /// Route the global tracing subscriber to per-bucket files under
  /// `sessionRoot`. Returns `false` if a subscriber was already
  /// installed or the path couldn't be written.
  @discardableResult
  public static func enableFileLogging(
    level: LogLevel = .debug,
    sessionRoot: String
  ) -> Bool {
    let installed = sessionRoot.withCString { ptr in
      platform_wallet_enable_file_logging(level.rawValue, ptr)
    }

    return installed
  }

  /// Local Platform DAPI addresses; override via UserDefaults key "platformDAPIAddresses"
  private static var platformDAPIAddresses: String {
    if let override = UserDefaults.standard.string(forKey: "platformDAPIAddresses"), !override.isEmpty {
      return override
    }
    return "http://127.0.0.1:2443"
  }

  /// Base URL for the trusted-context-provider's quorum lookups when the
  /// initializer is given no `quorumURL`. Read from UserDefaults key
  /// `platformQuorumURL`. A devnet needs one of the two (no built-in
  /// default exists on the Rust side); mainnet/testnet use it only under
  /// `useDockerSetup`. Returns nil when unset/empty.
  private static var platformQuorumURL: String? {
    guard
      let value = UserDefaults.standard.string(forKey: "platformQuorumURL"),
      !value.isEmpty
    else { return nil }
    return value
  }

  /// Synchronously fetch `{quorumBase}/masternodes` and return the
  /// raw `data` array. Both the DAPI list and the SPV peer list are
  /// derived from this — DAPI takes `<ip>:<platformHTTPPort>`, SPV
  /// takes the verbatim `address` field (`<ip>:<CoreP2PPort>`).
  ///
  /// Returns nil on any failure (timeout, JSON shape mismatch, etc.).
  /// Filters to `status == "ENABLED" && version_check == "success"`
  /// to match the Rust trusted-context provider's active-node policy
  /// (see `rs-sdk-trusted-context-provider/src/provider.rs`). Without
  /// the `version_check` filter, nodes the quorum service has
  /// already flagged as incompatible would be seeded into both the
  /// DAPI fan-out and the SPV peer list, undermining the
  /// self-healing rebuild this enables.
  ///
  /// `public` because both the SDK init (DAPI fan-out) and the
  /// SwiftExampleApp's SPV start path call it independently against
  /// the same endpoint — each caller pays its own round-trip, with
  /// no shared cache. An SDK rebuild on devnet therefore performs
  /// two `/masternodes` fetches; if that becomes a problem, the
  /// expectation is that callers add a short-lived cache locally
  /// (or refactor to share one through the SDK).
  public static func discoverActiveMasternodes(
    quorumBase: String
  ) -> [(spvPeer: String, dapiUrl: String)]? {
    guard
      var components = URLComponents(string: quorumBase),
      let scheme = components.scheme,
      !scheme.isEmpty
    else { return nil }
    if components.path.hasSuffix("/") {
      components.path = String(components.path.dropLast())
    }
    components.path += "/masternodes"
    guard let url = components.url else { return nil }

    var request = URLRequest(url: url)
    request.timeoutInterval = 5.0
    request.httpMethod = "GET"

    // Reference-typed box for the response so the completion
    // handler can safely store into it from URLSession's worker
    // thread without violating Swift 6 strict-concurrency capture
    // rules (which forbid mutating a captured `var Data?` from a
    // concurrently-executing closure). The semaphore guarantees
    // we only read `box.data` after the closure has run to
    // completion, so the cross-thread access is data-race-free.
    final class ResponseBox: @unchecked Sendable {
      var data: Data?
    }
    let box = ResponseBox()
    let semaphore = DispatchSemaphore(value: 0)
    let task = URLSession.shared.dataTask(with: request) { data, _, _ in
      box.data = data
      semaphore.signal()
    }
    task.resume()
    // After a timeout the handler may still be writing the box: only a
    // signalled wait makes reading it safe.
    guard semaphore.wait(timeout: .now() + .seconds(6)) == .success else {
      task.cancel()
      return nil
    }
    guard let data = box.data else { return nil }

    struct Envelope: Decodable {
      let success: Bool
      let data: [Masternode]
    }
    struct Masternode: Decodable {
      let address: String          // "ip:CoreP2PPort"
      let status: String
      // Optional to match the Rust trusted-context provider, which
      // tolerates entries missing `platformHTTPPort` and substitutes
      // a per-network default. Requiring this would make a single
      // misbehaving JSON entry fail the whole decode (Decodable is
      // all-or-nothing per object), nuking devnet auto-discovery.
      //
      // Note JSON wire keys are camelCase (`platformHTTPPort`,
      // `versionCheck`) — Rust renames its snake_case fields with
      // `#[serde(rename = ...)]` to produce that on the wire. Swift's
      // default `Decodable` synthesis matches property name → JSON
      // key literally, so no `CodingKeys` is needed here as long as
      // these property names match the wire keys verbatim.
      let platformHTTPPort: UInt16?
      // Same `versionCheck` field the Rust provider filters on.
      // Optional because older quorum-list-server builds may omit it;
      // callers below treat missing as "not success" (i.e. excluded).
      let versionCheck: String?
    }

    guard
      let env = try? JSONDecoder().decode(Envelope.self, from: data),
      env.success
    else { return nil }

    // Conservative default — matches the Rust trusted-context
    // provider's fallback when the entry omits `platform_http_port`.
    let defaultDapiPort: UInt16 = 443
    let active: [(String, String)] = env.data.compactMap { mn in
      guard mn.status == "ENABLED", mn.versionCheck == "success" else { return nil }
      let host = mn.address.split(separator: ":").first.map(String.init) ?? mn.address
      let dapiPort = mn.platformHTTPPort ?? defaultDapiPort
      return (mn.address, "https://\(host):\(dapiPort)")
    }
    return active.isEmpty ? nil : active
  }

  /// The quorum service base URL of the devnet called `name`,
  /// `https://quorums.<name>.networks.dash.org`, as the Rust trusted context
  /// provider resolves it. Pass it as `quorumURL` to
  /// `init(network:platformVersion:contextProvider:quorumURL:)` to open that
  /// devnet. Makes no network request. Bridges
  /// `dash_sdk_devnet_quorum_base_url`.
  ///
  /// - Throws: `SDKError.invalidParameter` for a name Rust refuses, such as
  ///   an empty one, one with characters other than letters, digits and
  ///   hyphens, or a reserved network name such as `mainnet`.
  public static func devnetQuorumBaseURL(name: String) throws -> String {
    // Rust would read only the part before a NUL, as another devnet's name.
    guard !name.utf8.contains(0) else {
      throw SDKError.invalidParameter("Devnet name must not contain a NUL character")
    }
    let result = name.withCString { dash_sdk_devnet_quorum_base_url($0) }

    if result.error != nil {
      defer {
        dash_sdk_error_free(result.error)
      }
      throw SDKError.fromDashSDKError(result.error!.pointee)
    }

    guard result.data != nil else {
      throw SDKError.internalError("No devnet quorum URL returned")
    }

    let cStr = result.data.assumingMemoryBound(to: CChar.self)
    defer {
      dash_sdk_string_free(cStr)
    }
    return String(cString: cStr)
  }

  /// Synchronously fetch `{quorumBase}/masternodes` and build a
  /// comma-separated DAPI URL list (`https://<ip>:<platformHTTPPort>,…`).
  /// Returns nil on any error (network failure, JSON shape mismatch,
  /// timeout). Used by `init(network:)` to auto-populate the DAPI
  /// fan-out list on devnet when the user hasn't supplied one
  /// manually — saves the "you must paste 13 URLs" UX.
  ///
  /// Filters to `status == "ENABLED"` so down / banned nodes don't
  /// pollute the AddressList (the DAPI client would ban them on
  /// first request anyway, but skipping them up front speeds the
  /// first sync).
  private static func discoverDAPIAddresses(quorumBase: String) -> String? {
    guard let active = discoverActiveMasternodes(quorumBase: quorumBase) else {
      return nil
    }
    return active.map(\.dapiUrl).joined(separator: ",")
  }

  /// Create a new SDK instance with a fixed context-provider policy.
  ///
  /// `contextProvider` selects one provider identity for the SDK's lifetime.
  /// The default, `.adaptive`, starts in `QuorumMode.auto`: proofs are
  /// verified with the trusted quorum service's keys until a
  /// `PlatformWalletManager` configured with this SDK (`configure(sdk:)`)
  /// serves its SPV client and that client has synced, then with SPV's keys,
  /// and still with the trusted service's for any key SPV cannot serve. An
  /// SDK no wallet manager serves verifies like a `.trusted` one.
  ///
  /// Only one wallet manager serves an SDK: configuring a second while the
  /// first holds it throws, so `await shutdown()` a manager before
  /// configuring another with the same SDK. Pass `.trusted` for the trusted
  /// service alone, or `.spv` for proofs that must never be verified with
  /// its keys.
  ///
  /// `platformVersion`:
  /// - `0` (default) — let the Rust SDK seed at the per-network minimum
  ///   protocol version (14 on every network) with auto-detect on,
  ///   ratcheting up as the network reports newer versions, so no
  ///   Swift-side network→version map is needed.
  /// - non-zero — pin the SDK to this exact `PlatformVersion`.
  ///
  /// `quorumURL` is the base URL of the quorum service, used instead of the
  /// UserDefaults key `platformQuorumURL`; `nil` (default) reads that key.
  /// A devnet needs one of the two: `devnetQuorumBaseURL(name:)` gives the
  /// URL of a named devnet, and the DAPI addresses are discovered from
  /// `{quorumURL}/masternodes`. It also applies on regtest, and on mainnet
  /// and testnet only while the UserDefaults flag `useDockerSetup` is on;
  /// otherwise those two ignore it and use their own quorum service.
  ///
  /// On a devnet this initializer blocks its thread for the masternode
  /// lookup, up to about 6 seconds, so call it off the main thread.
  public init(
    network: Network,
    platformVersion: UInt32 = 0,
    contextProvider: ContextProviderKind = .adaptive,
    quorumURL: String? = nil
  ) throws {
    var config = DashSDKConfig()
    config.network = network.ffiValue
    config.dapi_addresses = nil
    config.quorum_url = nil
    config.skip_asset_lock_proof_verification = false
    config.request_retry_count = 1
    config.request_timeout_ms = 8000 // 8 seconds
    // `0` is passed straight through: the FFI `apply_version(builder, 0)`
    // returns the builder unchanged, so `SdkBuilder::build()` seeds at the
    // per-network `min_protocol_version` floor with auto-detect on
    // (version_pinned=false) and ratchets up as the network reports newer
    // versions. A non-zero value is an explicit pin via `with_version`.
    config.platform_version = platformVersion

    // Create the SDK with the selected provider. The DAPI override comes
    // from UserDefaults, the quorum-URL override from `quorumURL` or, when
    // that is nil, from UserDefaults. They apply on:
    //
    //   * Regtest unconditionally — the Rust side has no built-in DAPI
    //     defaults for it, so we must supply addresses every time
    //     (otherwise SDK creation panics with `DAPI addresses not
    //     available for network: Regtest`, which would stall orphan-
    //     mnemonic recovery if it ran from a non-regtest active state).
    //   * Devnet unconditionally — same reason; additionally needs an
    //     explicit `quorum_url` because the quorum endpoint depends on the
    //     devnet's name, which the SDK config does not carry
    //     (`devnetQuorumBaseURL(name:)` resolves it).
    //   * Mainnet/testnet only when the user opted in via
    //     `useDockerSetup` (existing dashmate-on-localhost flow). When
    //     that toggle is off, the Rust side picks the canonical seed
    //     addresses for the network.
    //
    // `quorum_url` is gated identically: applied for devnet/regtest and
    // under `useDockerSetup`, but NOT for plain mainnet/testnet. The
    // `platformQuorumURL` UserDefault is only ever populated by the
    // devnet-only Quorum URL field in Options, so forwarding it to a
    // mainnet/testnet build leaked a devnet (often http) endpoint into a
    // network whose Rust provider requires https — refusing to build the
    // SDK. With the gate off, mainnet/testnet use the canonical quorum
    // endpoints automatically.
    let result: DashSDKResult
    let useOverrideAddresses = network == .regtest
        || network == .devnet
        || UserDefaults.standard.bool(forKey: "useDockerSetup")
    let overrideQuorumURL: String? = useOverrideAddresses
        ? quorumURL ?? Self.platformQuorumURL
        : nil
    // Rust would read only the part before a NUL, as another URL.
    if let overrideQuorumURL, overrideQuorumURL.utf8.contains(0) {
      throw SDKError.invalidParameter("Quorum URL must not contain a NUL character")
    }

    // Resolve the DAPI address list. Two paths:
    //
    //   * Devnet → ALWAYS auto-discover from `{quorumURL}/masternodes`
    //     fresh on every SDK build. The user input surface for devnet
    //     is just the quorum URL — DAPI nodes are an implementation
    //     detail of which masternodes happen to be ENABLED right now.
    //     Doing this every init is what makes the path self-healing
    //     when a node goes down on the chain. Cheap: one HTTP round-
    //     trip (~200ms) at network-switch cadence, which the user
    //     pays for explicitly anyway.
    //
    //   * Regtest / `useDockerSetup` → respect the existing
    //     `platformDAPIAddresses` UserDefaults override (default
    //     `http://127.0.0.1:2443`). This is the dashmate-local flow
    //     that's been stable; it has no /masternodes service to
    //     consult.
    //
    //   * Mainnet/testnet without overrides → Rust side picks seeds.
    let overrideAddresses: String?
    if network == .devnet {
      if let quorum = overrideQuorumURL,
         let discovered = Self.discoverDAPIAddresses(quorumBase: quorum) {
        overrideAddresses = discovered
      } else {
        // Quorum URL unset, or /masternodes unreachable / wrong shape.
        // Fall through with nil; Rust will refuse to build the SDK
        // and the build error reaches the caller, which can prompt the
        // user to fix the Quorum URL.
        overrideAddresses = nil
      }
    } else if useOverrideAddresses {
      overrideAddresses = Self.platformDAPIAddresses
    } else {
      overrideAddresses = nil
    }

    result = SDK.withOptionalCStrings(
      overrideAddresses,
      overrideQuorumURL
    ) { addressesCStr, quorumCStr in
      var mutableConfig = config
      if let addressesCStr { mutableConfig.dapi_addresses = addressesCStr }
      if let quorumCStr { mutableConfig.quorum_url = quorumCStr }
      switch contextProvider {
      case .trusted:
        return dash_sdk_create_trusted(&mutableConfig)
      case .spv:
        return dash_sdk_create_spv(&mutableConfig)
      case .adaptive:
        return dash_sdk_create_adaptive(&mutableConfig)
      }
    }

    // Check for errors
    if result.error != nil {
      let error = result.error!.pointee
      let errorMessage = error.message != nil ? String(cString: error.message!) : "Unknown error"
      defer {
        dash_sdk_error_free(result.error)
      }

      throw SDKError.internalError("Failed to create SDK: \(errorMessage)")
    }

    guard result.data != nil else {
      throw SDKError.internalError("No SDK handle returned")
    }

    // Store the handle and network
    handle = OpaquePointer(result.data)
    self.network = network
  }

  /// Which quorum-key source this SDK's proof verification asks first.
  public enum QuorumSource: Sendable {
    case trusted
    case spv
    /// The SDK's context provider does not say: one native code set in place
    /// of the provider this SDK was built with, or the mock's. Also reported
    /// by an SDK without a native handle.
    case custom
  }

  /// Policy used by the SDK's fixed adaptive context provider.
  public enum QuorumMode: UInt8, Sendable {
    /// SPV first while it is synced, with the trusted quorum service serving
    /// any key SPV cannot, such as a quorum SPV has not caught up with; the
    /// trusted service alone whenever SPV is not synced. Every key comes
    /// from one of the two, so Auto is only as strong as the trusted
    /// service: whoever controls it and a node can have a proof accepted
    /// that names a quorum SPV does not hold, and cutting the client off
    /// from its SPV peers moves every key onto it. Use `.spv` when proofs
    /// must never be verified with its keys.
    case auto = 0
    /// SPV only; proofs fail whenever SPV is not synced.
    case spv = 1
    /// The trusted quorum service only.
    case trusted = 2
  }

  /// The quorum source proof verification asks first, as the native SDK's
  /// current context provider reports it: fixed for a Trusted or SPV SDK,
  /// and following SPV readiness for an Adaptive SDK in Auto mode. In Auto,
  /// a key SPV cannot serve still comes from the trusted service while this
  /// reports `.spv`.
  public var quorumSource: QuorumSource {
    guard let handle else { return .custom }
    switch dash_sdk_get_context_provider_source(handle) {
    case 0: return .trusted
    case 1: return .spv
    default: return .custom
    }
  }

  /// Set the quorum mode of the native SDK's context provider without
  /// replacing it. Only an Adaptive SDK has one; any other refuses, as does
  /// an Adaptive SDK whose provider native code has replaced.
  public func setQuorumMode(_ mode: QuorumMode) throws {
    guard let handle else {
      throw SDKError.internalError("Cannot set quorum mode: SDK handle is nil")
    }
    let result = dash_sdk_set_context_provider_mode(handle, mode.rawValue)
    if result.error != nil {
      let error = result.error!.pointee
      let message = error.message != nil ? String(cString: error.message!) : "Unknown error"
      defer { dash_sdk_error_free(result.error) }
      throw SDKError.internalError("Failed to set quorum mode: \(message)")
    }
  }

  /// Offline SDK over the FFI mock (`dash_sdk_create_handle_with_mock`), for
  /// tests. Its DAPI client never opens a connection: it answers only from
  /// the recorded `msg_*.json` responses in `vectorsDirectory` (proofs are
  /// still verified, against its `quorum_pubkey-*.json` keys) and fails any
  /// other request. `nil` loads no vectors. The FFI builds the mock for
  /// mainnet, which `network` reports.
  internal init(mockVectorsDirectory vectorsDirectory: String?) throws {
    let mockHandle: OpaquePointer?
    if let vectorsDirectory {
      mockHandle = vectorsDirectory.withCString { dash_sdk_create_handle_with_mock($0) }
    } else {
      mockHandle = dash_sdk_create_handle_with_mock(nil)
    }
    guard let mockHandle else {
      throw SDKError.internalError(
        "Failed to create mock SDK from \(vectorsDirectory ?? "no vectors")")
    }
    handle = mockHandle
    network = Network(ffiNetwork: dash_sdk_get_network(mockHandle))
  }

  /// Run `body` with two optional C-string pointers. Each input string,
  /// when non-nil, is materialized into a NUL-terminated C buffer that is
  /// valid for the duration of the call; nil inputs pass through as nil
  /// pointers. Mirrors `String.withCString` for the two-optional-string
  /// case so the SDK init can hand both `dapi_addresses` and
  /// `quorum_url` into a single FFI call without nested withCString
  /// closures.
  private static func withOptionalCStrings<R>(
    _ a: String?,
    _ b: String?,
    _ body: (UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> R
  ) -> R {
    switch (a, b) {
    case (nil, nil):
      return body(nil, nil)
    case (.some(let sa), nil):
      return sa.withCString { body($0, nil) }
    case (nil, .some(let sb)):
      return sb.withCString { body(nil, $0) }
    case (.some(let sa), .some(let sb)):
      return sa.withCString { aPtr in
        sb.withCString { bPtr in
          body(aPtr, bPtr)
        }
      }
    }
  }

  /// Load known contracts into the SDK's context provider, which avoids
  /// network calls for these contracts when they're needed. A provider that
  /// keeps no contracts ignores them, and one that holds a newer version of a
  /// contract keeps that.
  ///
  /// `data` is a contract's platform serialization. Rust reads it at this
  /// SDK's protocol version or, when that version cannot, at the first later
  /// one that can. Contracts stored on an earlier run therefore load before
  /// the SDK has learned its network's version. Load them again after
  /// ``refreshProtocolVersion()``, so they are read as that version reads them.
  ///
  /// - Throws: `SDKError.internalError` when a contract cannot be read. The
  ///   message names each such contract with the reason, and every other
  ///   contract of the call is loaded all the same.
  public func loadKnownContracts(_ contracts: [(id: String, data: Data)]) throws {
    guard let handle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    guard !contracts.isEmpty else {
      return // Nothing to do
    }

    // Prepare contract IDs as comma-separated string
    let contractIds = contracts.map { $0.id }.joined(separator: ",")

    let contractLengths = contracts.map { $0.data.count }

    // Call the FFI function. Rust reads every contract through its pointer
    // during the call, so all of them must stay valid until it returns.
    let result = contractIds.withCString { idsCStr in
      Self.withUnsafeBytePointers(to: contracts.map { $0.data }) { contractDataPointers in
        contractDataPointers.withUnsafeBufferPointer { dataPointers in
          contractLengths.withUnsafeBufferPointer { lengths in
            dash_sdk_add_known_contracts(
              handle,
              idsCStr,
              dataPointers.baseAddress,
              lengths.baseAddress,
              UInt(contracts.count)
            )
          }
        }
      }
    }

    // Check for errors
    if result.error != nil {
      let error = result.error!.pointee
      let errorMessage = error.message != nil ? String(cString: error.message!) : "Unknown error"
      defer {
        dash_sdk_error_free(result.error)
      }

      throw SDKError.internalError("Failed to add known contracts: \(errorMessage)")
    }

    print("✅ Successfully loaded \(contracts.count) known contracts into SDK")
  }

  /// Run `body` with a pointer to the bytes of each buffer, in order, all
  /// valid until `body` returns. A pointer from `Data.withUnsafeBytes` is
  /// valid only inside that closure (for a `Data` small enough to be stored
  /// inline it points at a temporary copy), so the bytes are copied into one
  /// allocation this function owns and frees after `body`. Every pointer is
  /// non-nil, an empty buffer's included.
  static func withUnsafeBytePointers<R>(
    to buffers: [Data],
    _ body: ([UnsafePointer<UInt8>?]) -> R
  ) -> R {
    let total = buffers.reduce(0) { $0 + $1.count }
    let storage = UnsafeMutablePointer<UInt8>.allocate(capacity: max(total, 1))
    defer { storage.deallocate() }
    var offset = 0
    let pointers = buffers.map { buffer -> UnsafePointer<UInt8>? in
      let start = storage + offset
      buffer.copyBytes(to: start, count: buffer.count)
      offset += buffer.count
      return UnsafePointer(start)
    }
    return body(pointers)
  }

  deinit {
    if let handle = handle {
      // Timed + thread-stamped: `dash_sdk_destroy` tears down the tokio
      // runtime synchronously, and the last reference is often released on
      // the MainActor (host stop / error unwind). This line is the data for
      // deciding whether destruction ever needs an explicit off-main hop.
      let started = CFAbsoluteTimeGetCurrent()
      let offMain = !Thread.isMainThread
      dash_sdk_destroy(handle)
      let ms = Int((CFAbsoluteTimeGetCurrent() - started) * 1000)
      Logger(subsystem: "dashpay.SwiftDashSDK", category: "SDKLifecycle")
        .info("dash_sdk_destroy finished in \(ms, privacy: .public)ms offMain=\(offMain, privacy: .public)")
    }
  }

  /// Get SDK status including mode and quorum count
  public func getStatus() throws -> SDKStatus {
    guard let handle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    let result = dash_sdk_get_status(handle)

    // Check for error
    if result.error != nil {
      let error = result.error!.pointee
      let errorMessage = error.message != nil ? String(cString: error.message!) : "Unknown error"
      defer {
        dash_sdk_error_free(result.error)
      }
      throw SDKError.internalError("Failed to get SDK status: \(errorMessage)")
    }

    // Parse the JSON result
    guard result.data != nil else {
      throw SDKError.internalError("No status data returned")
    }

    let jsonCStr = result.data.assumingMemoryBound(to: CChar.self)
    let jsonStr = String(cString: jsonCStr)
    defer {
      dash_sdk_string_free(jsonCStr)
    }

    guard let data = jsonStr.data(using: String.Encoding.utf8) else {
      throw SDKError.serializationError("Invalid JSON data")
    }

    do {
      let decoder = JSONDecoder()
      return try decoder.decode(SDKStatus.self, from: data)
    } catch {
      throw SDKError.serializationError("Failed to decode status: \(error)")
    }
  }

  /// Refresh this SDK's protocol version from the connected network.
  ///
  /// Issues a proven `getEpochsInfo` query on the Rust side and ratchets the
  /// SDK's auto-detected protocol version up to the network's version through
  /// the proof + quorum-signature-verified path (no unverified fallback). The
  /// new version is shared across every clone of the underlying `Sdk`
  /// (including the clone held by a `PlatformWalletManager`), so fee-sensitive
  /// flows pick it up automatically.
  ///
  /// Call on app start and after every network switch. For an SDK pinned to a
  /// fixed protocol version (version updating disabled) this is a no-op: no
  /// network request is made and the pinned version is returned. Bridges
  /// `dash_sdk_refresh_protocol_version`.
  ///
  /// - Returns: the SDK's protocol version number after the (possible) ratchet.
  @discardableResult
  public func refreshProtocolVersion() throws -> UInt32 {
    guard let handle = handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    let result = dash_sdk_refresh_protocol_version(handle)

    if result.error != nil {
      let error = result.error!.pointee
      defer {
        dash_sdk_error_free(result.error)
      }
      throw SDKError.fromDashSDKError(error)
    }

    guard result.data != nil else {
      throw SDKError.internalError("No protocol version returned")
    }

    let cStr = result.data.assumingMemoryBound(to: CChar.self)
    let versionStr = String(cString: cStr)
    defer {
      dash_sdk_string_free(cStr)
    }

    guard let version = UInt32(versionStr) else {
      throw SDKError.serializationError("Invalid protocol version: \(versionStr)")
    }

    return version
  }

  // TODO: Re-enable when CDashSDKFFI module is working
  // /// Test the new FFI connection
  // public func testNewFFI() -> Bool {
  //     guard let newHandle = newFFIHandle else {
  //         print("No new FFI handle available")
  //         return false
  //     }
  //
  //     // Try to get the network from the new FFI
  //     let sdkHandle = UnsafePointer<dash_sdk_SDKHandle>(OpaquePointer(newHandle))
  //     let network = dash_sdk_get_network(sdkHandle)
  //
  //     print("New FFI network: \(network)")
  //     return true
  // }

}

/// SDK Status information
public struct SDKStatus: Codable {
  public let version: String
  public let network: String
  /// The context provider the SDK was built with: `"trusted"`, `"spv"`,
  /// `"adaptive"`, or `"custom"` for a provider the native SDK did not build
  /// (caller-supplied or mock). It stays so after native code replaces the
  /// provider.
  public let mode: String
  /// The source the SDK's current provider asks first for quorum keys now,
  /// `"trusted"` or `"spv"`; an adaptive provider reports the source it would
  /// ask first, and in Auto a key SPV cannot serve still comes from the
  /// trusted service. `nil` for a provider that does not say.
  public let quorumSource: String?
  /// Quorums in the cache of the trusted provider the SDK was built with,
  /// whichever source answers; `0` without one.
  public let quorumCount: Int
}

/// SDK Error handling
public enum SDKError: Error {
  case invalidParameter(String)
  case invalidState(String)
  case networkError(String)
  case serializationError(String)
  case protocolError(String)
  case cryptoError(String)
  case notFound(String)
  case timeout(String)
  case notImplemented(String)
  case internalError(String)
  /// The transition may have executed. Reconcile the original operation
  /// before submitting again; the associated diagnostic is not a safe retry verdict.
  ///
  /// `receipt` is the verified receipt rs-sdk-ffi wrote beside the outcome
  /// (`DashSDKError.refusal_receipt`), read as written, never decided here:
  /// a quorum-signed block at `blockHeight` holds the exact transition the
  /// SDK sent, refused with `code`, and `gasUsed` is the fee in credits that
  /// block's result records for it. It settles nothing: the outcome stays
  /// unconfirmed, receipt or not, and the original operation still has to be
  /// reconciled. `nil` when the SDK verified none.
  ///
  /// `stateAroundBlock` is the verified state of the transition's keys around
  /// that receipt's block, which rs-sdk-ffi wrote beside it
  /// (`DashSDKError.refusal_state_around_block`), read as written: what those
  /// keys held at the block before (`before`) and at that block (`after`). It
  /// shows what the block changed in them, the other transitions of that
  /// block included; it settles nothing either. `nil` when the node sent no
  /// pair, and always without a receipt.
  case stateTransitionResultUnconfirmed(
    String,
    receipt: VerifiedTransactionReceipt? = nil,
    stateAroundBlock: RefusalStateAroundBlock? = nil
  )
  /// The new identity was refused before anything was built, signed or sent:
  /// Platform at the network's protocol version would refuse its keys (and
  /// charge the asset lock or the input addresses for the refusal), or this
  /// SDK cannot check them at that version. Nothing was paid: the asset lock
  /// and the input addresses are untouched. Change the keys (or update the
  /// SDK) and register again.
  case identityCreateKeysRefused(String)
  /// Platform did not write the random values drawn for a document
  /// (`sys.random`), and never will: the document stays without them. Asking
  /// again does not help.
  case randomValuesNotWritten(String)
  /// Platform refused the state transition. Carries the rs-dpp consensus
  /// code and family, so a host can branch on the exact rule that refused it
  /// (`error.consensusError?.code == 10422` is a violated propertyConstraints
  /// rule), plus the rendered message the coarse case would have carried.
  case consensusRejection(PlatformConsensusError, String)
  case unknown(String)

  /// Platform's verdict when this error is a consensus rejection, so a caller
  /// can write `error.consensusError?.code == 10422` without pattern
  /// matching. `nil` for every other case.
  public var consensusError: PlatformConsensusError? {
    guard case .consensusRejection(let consensus, _) = self else { return nil }
    return consensus
  }

  /// The verified receipt of a refusal Platform charged for in a block, as
  /// rs-sdk-ffi wrote it beside this error: the receipt of a settled refusal
  /// on `.consensusRejection` (the same value as `consensusError?.receipt`),
  /// or the one that came with `.stateTransitionResultUnconfirmed`. It
  /// settles nothing on its own: on `.stateTransitionResultUnconfirmed` the
  /// outcome stays unconfirmed, receipt or not, and the original operation
  /// still has to be reconciled. `nil` for every other case and when the SDK
  /// verified none.
  public var refusalReceipt: VerifiedTransactionReceipt? {
    switch self {
    case .stateTransitionResultUnconfirmed(_, let receipt, _): return receipt
    case .consensusRejection(let consensus, _): return consensus.receipt
    case .invalidParameter, .invalidState, .networkError, .serializationError, .protocolError,
         .cryptoError, .notFound, .timeout, .notImplemented, .internalError,
         .identityCreateKeysRefused, .randomValuesNotWritten, .unknown:
      return nil
    }
  }

  /// The verified state of a refused transition's keys around the block of
  /// `refusalReceipt`, as rs-sdk-ffi wrote it beside this error: on
  /// `.consensusRejection` (the same value as
  /// `consensusError?.stateAroundBlock`) or with
  /// `.stateTransitionResultUnconfirmed`. `before` is what those keys held at
  /// the block before the receipt's block, `after` what they held at that
  /// block; the pair shows what the block changed in them, the other
  /// transitions of that block included, and the cost of the refusal alone is
  /// `refusalReceipt?.gasUsed`. It settles nothing, as the receipt does not.
  /// `nil` for every other case and when the node sent no pair.
  public var refusalStateAroundBlock: RefusalStateAroundBlock? {
    switch self {
    case .stateTransitionResultUnconfirmed(_, _, let stateAroundBlock): return stateAroundBlock
    case .consensusRejection(let consensus, _): return consensus.stateAroundBlock
    case .invalidParameter, .invalidState, .networkError, .serializationError, .protocolError,
         .cryptoError, .notFound, .timeout, .notImplemented, .internalError,
         .identityCreateKeysRefused, .randomValuesNotWritten, .unknown:
      return nil
    }
  }

  /// The `DashSDKErrorCode` of this case, as Rust numbers it, so a host that
  /// passes errors on (a bridge to another language, a log) can carry a
  /// number instead of the case: 1 to 9 and 99 for the coarse cases, 11 for
  /// `.stateTransitionResultUnconfirmed`, 12 for `.identityCreateKeysRefused`,
  /// 13 for `.randomValuesNotWritten`.
  ///
  /// It is the code of the case, not a record of what Rust sent. The two
  /// differ for:
  /// - `.consensusRejection` and `.unknown`, which read `nil` although Rust
  ///   sent a code: the verdict replaced it, or this enum has no case for it
  ///   (for example `DriveInternalError`, 10);
  /// - a case a call site chose after a Rust failure (the fallback of
  ///   `stateTransitionFailure(_:ffiError:otherwise:)`, or the
  ///   `.internalError` `init(network:platformVersion:contextProvider:quorumURL:)`
  ///   throws when the SDK cannot be created), which reads that case's
  ///   code whatever Rust returned;
  /// - a case Swift raised itself before Rust was asked
  ///   (`.invalidState("SDK not initialized")`), which reads the code of its
  ///   case: the enum does not record whether Rust or Swift built it.
  public var resultCode: UInt32? {
    switch self {
    case .invalidParameter: return 1
    case .invalidState: return 2
    case .networkError: return 3
    case .serializationError: return 4
    case .protocolError: return 5
    case .cryptoError: return 6
    case .notFound: return 7
    case .timeout: return 8
    case .notImplemented: return 9
    case .internalError: return 99
    case .stateTransitionResultUnconfirmed: return StateTransitionResultUnconfirmed.rawValue
    case .identityCreateKeysRefused: return IdentityCreateKeysRefused.rawValue
    case .randomValuesNotWritten: return RandomValuesNotWritten.rawValue
    case .consensusRejection, .unknown: return nil
    }
  }

  public static func fromDashSDKError(_ error: DashSDKError) -> SDKError {
    let message = error.message != nil ? String(cString: error.message!) : "Unknown error"

    if error.code == StateTransitionResultUnconfirmed {
      // A receipt beside it stays beside it: the outcome is still unconfirmed.
      return .stateTransitionResultUnconfirmed(
        message, receipt: VerifiedTransactionReceipt(refusalReceipt: error.refusal_receipt),
        stateAroundBlock: RefusalStateAroundBlock(
          refusalStateAroundBlock: error.refusal_state_around_block))
    }
    if error.code == IdentityCreateKeysRefused {
      return .identityCreateKeysRefused(message)
    }
    if error.code == RandomValuesNotWritten {
      return .randomValuesNotWritten(message)
    }

    // Platform's verdict wins over the coarse code, which rs-sdk-ffi picks
    // from the rendered text: the same refusal can arrive as ProtocolError or
    // InternalError depending on its wording.
    if let consensus = PlatformConsensusError(ffi: error) {
      return .consensusRejection(consensus, message)
    }

    switch error.code {
    case DashSDKErrorCode(rawValue: 1): // Invalid parameter
      return .invalidParameter(message)
    case DashSDKErrorCode(rawValue: 2): // Invalid state
      return .invalidState(message)
    case DashSDKErrorCode(rawValue: 3): // Network error
      return .networkError(message)
    case DashSDKErrorCode(rawValue: 4): // Serialization error
      return .serializationError(message)
    case DashSDKErrorCode(rawValue: 5): // Protocol error
      return .protocolError(message)
    case DashSDKErrorCode(rawValue: 6): // Crypto error
      return .cryptoError(message)
    case DashSDKErrorCode(rawValue: 7): // Not found
      return .notFound(message)
    case DashSDKErrorCode(rawValue: 8): // Timeout
      return .timeout(message)
    case DashSDKErrorCode(rawValue: 9): // Not implemented
      return .notImplemented(message)
    case DashSDKErrorCode(rawValue: 99): // Internal error
      return .internalError(message)
    default:
      return .unknown(message)
    }
  }

  /// The error to throw under `message` when an FFI call that signs,
  /// broadcasts or waits for a state transition fails: an unconfirmed result
  /// retains its submission status, with the receipt that came beside it
  /// (which settles nothing); a new identity's keys refused before
  /// sending stay `.identityCreateKeysRefused`; `.consensusRejection` when `ffiError`
  /// carries Platform's definitive verdict, otherwise
  /// `fallback(message)`, the case the call site threw before the verdict
  /// crossed the FFI. Read `ffiError` before freeing it.
  static func stateTransitionFailure(
    _ message: String,
    ffiError: DashSDKError?,
    otherwise fallback: (String) -> SDKError = SDKError.internalError
  ) -> SDKError {
    if let ffiError, ffiError.code == StateTransitionResultUnconfirmed {
      return .stateTransitionResultUnconfirmed(
        message, receipt: VerifiedTransactionReceipt(refusalReceipt: ffiError.refusal_receipt),
        stateAroundBlock: RefusalStateAroundBlock(
          refusalStateAroundBlock: ffiError.refusal_state_around_block))
    }
    if let ffiError, ffiError.code == IdentityCreateKeysRefused {
      return .identityCreateKeysRefused(message)
    }
    if let ffiError, let consensus = PlatformConsensusError(ffi: ffiError) {
      return .consensusRejection(consensus, message)
    }
    return fallback(message)
  }
}

extension SDKError: LocalizedError {
  public var errorDescription: String? {
    switch self {
    case .invalidParameter(let message):
      return "Invalid Parameter: \(message)"
    case .invalidState(let message):
      return "Invalid State: \(message)"
    case .networkError(let message):
      return "Network Error: \(message)"
    case .serializationError(let message):
      return "Serialization Error: \(message)"
    case .protocolError(let message):
      return "Protocol Error: \(message)"
    case .cryptoError(let message):
      return "Cryptographic Error: \(message)"
    case .notFound(let message):
      return "Not Found: \(message)"
    case .timeout(let message):
      return "Operation Timed Out: \(message)"
    case .notImplemented(let message):
      return "Feature Not Implemented: \(message)"
    case .internalError(let message):
      return "Internal Error: \(message)"
    case .stateTransitionResultUnconfirmed(let message, _, _):
      return "Submission result is unconfirmed. Check history and reconcile the original operation before submitting again. \(message)"
    case .identityCreateKeysRefused(let message):
      return "Identity keys refused before sending (nothing was paid): \(message)"
    case .randomValuesNotWritten(let message):
      return "Random Values Not Written: \(message)"
    case .consensusRejection(_, let message):
      return "Rejected by Platform: \(message)"
    case .unknown(let message):
      return "Unknown Error: \(message)"
    }
  }
}


/// Identities operations
public class Identities {
  private weak var sdk: SDK?

  init(sdk: SDK) {
    self.sdk = sdk
  }

  /// Get a single identity balance, in credits.
  ///
  /// Throws `SDKError.notFound` when Platform proves that no identity has
  /// this id. Any other error says nothing about whether it exists.
  public func getBalance(id: Data) throws -> UInt64 {
    guard let sdk = sdk, let handle = sdk.handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    guard id.count == 32 else {
      throw SDKError.invalidParameter("Identity ID must be exactly 32 bytes")
    }

    // Convert Data to Base58 string (the FFI expects string IDs)
    let idString = id.toBase58()

    let result = idString.withCString { cString in
      // Handle is OpaquePointer which Swift should convert automatically
      return dash_sdk_identity_fetch_balance(handle, cString)
    }

    // Check for errors
    if result.error != nil {
      let error = result.error!.pointee
      defer {
        dash_sdk_error_free(result.error)
      }
      throw SDKError.fromDashSDKError(error)
    }

    // A null string with no error is how the FFI answers a proved absence.
    guard result.data != nil else {
      throw SDKError.notFound("No identity with this id exists on Platform")
    }

    // `dash_sdk_identity_fetch_balance` returns the balance as a
    // `success_string` — a NUL-terminated decimal C string (see
    // rs-sdk-ffi `identity/queries/balance.rs`), NOT a binary `u64`.
    // Read it as a C string and parse; a previous binary reinterpret
    // read the ASCII digits as little-endian bytes (garbage balances).
    let cStr = result.data.assumingMemoryBound(to: CChar.self)
    let balanceStr = String(cString: cStr)

    // String-return results are freed with `dash_sdk_string_free`, like
    // the other string-returning wrappers in this file.
    dash_sdk_string_free(cStr)

    guard let balance = UInt64(balanceStr) else {
      throw SDKError.internalError("Unparseable balance string: \(balanceStr)")
    }

    return balance
  }

  /// Fetch balances for multiple identities using Data (32-byte arrays)
  /// - Parameter ids: Array of identity IDs as Data objects (must be exactly 32 bytes each)
  /// - Returns: Dictionary mapping identity IDs (as Data) to their balances (nil if identity not found)
  public func fetchBalances(ids: [Data]) throws -> [Data: UInt64?] {
    guard let sdk = sdk, let handle = sdk.handle else {
      throw SDKError.invalidState("SDK not initialized")
    }

    guard !ids.isEmpty else {
      return [:]
    }

    // Validate all IDs are 32 bytes
    for id in ids {
      guard id.count == 32 else {
        throw SDKError.invalidParameter("Identity ID must be exactly 32 bytes, got \(id.count)")
      }
    }

    // Convert Data to byte arrays
    let idByteArrays: [[UInt8]] = ids.map { Array($0) }

    // Create array of 32-byte arrays for FFI
    let idArrays: [(UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8)] =
    idByteArrays.map { bytes in
      (bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
       bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
       bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23],
       bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31])
    }

    let result = idArrays.withUnsafeBufferPointer { buffer -> DashSDKResult in
      let idsPtr = buffer.baseAddress
      // The handle is already the correct type for the C function
      return dash_sdk_identities_fetch_balances(handle, idsPtr, UInt(ids.count))
    }

    // Check for errors
    if result.error != nil {
      let error = result.error!.pointee
      defer {
        dash_sdk_error_free(result.error)
      }
      throw SDKError.fromDashSDKError(error)
    }

    guard result.data != nil else {
      throw SDKError.internalError("No data returned from fetch balances")
    }

    // Parse the identity balance map
    let mapPtr = result.data.assumingMemoryBound(to: DashSDKIdentityBalanceMap.self)
    let map = mapPtr.pointee

    var balances: [Data: UInt64?] = [:]

    if map.count > 0 && map.entries != nil {
      for i in 0..<map.count {
        let entry = map.entries[Int(i)]
        let idData = withUnsafeBytes(of: entry.identity_id) { Data($0) }

        // Check if balance is u64::MAX (which means not found)
        if entry.balance == UInt64.max {
          balances[idData] = nil
        } else {
          balances[idData] = entry.balance
        }
      }
    }

    // Free the result
    dash_sdk_identity_balance_map_free(mapPtr)

    // Make sure all requested IDs are in the result
    for id in ids {
      if balances[id] == nil {
        balances[id] = nil
      }
    }

    return balances
  }

  // Helper function to convert hex string to bytes
  private func hexToBytes(_ hex: String) -> [UInt8]? {
    let hex = hex.trimmingCharacters(in: .whitespacesAndNewlines)
    guard hex.count == 64 else { return nil } // 32 bytes = 64 hex chars

    var bytes = [UInt8]()
    var index = hex.startIndex

    while index < hex.endIndex {
      let nextIndex = hex.index(index, offsetBy: 2)
      let byteString = hex[index..<nextIndex]

      if let byte = UInt8(byteString, radix: 16) {
        bytes.append(byte)
      } else {
        return nil
      }

      index = nextIndex
    }

    return bytes.count == 32 ? bytes : nil
  }

  // Helper function to convert bytes to hex string
  private func bytesToHex(_ bytes: [UInt8]) -> String {
    return bytes.map { String(format: "%02x", $0) }.joined()
  }
}
