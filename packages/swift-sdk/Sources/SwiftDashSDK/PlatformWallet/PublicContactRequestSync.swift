import DashSDKFFI
import Foundation

/// What one read of the public contact requests found, and which identities of
/// the wallet it did not cover. An identity it tried that is in none of the three
/// lists was read in both directions, and what was found is stored.
public struct PublicContactRequestsResult: Sendable {
    /// The incoming requests that were not known before. They are real whatever
    /// else failed.
    public let requests: [ContactRequest]
    /// Identities whose received requests could not be read from Platform.
    /// Nothing is known of their requests, sent or received.
    public let failedIdentities: [Identifier]
    /// Identities whose received requests were read, and whose sent ones could
    /// not be.
    public let degradedIdentities: [Identifier]
    /// Identities whose requests were read and did not all reach local state.
    /// Reading again reads them again.
    public let unpersistedIdentities: [Identifier]
    /// How many identities the read tried.
    public let identitiesAttempted: UInt32
    /// Whether every identity it tried was read and everything found is stored.
    public let isComplete: Bool
    /// Whether there were identities to read, and Platform answered for none.
    public let reachedNone: Bool

    /// Copies the lists of `ffi` out. The caller frees them.
    init(ffi: ContactSyncReportFFI, requests: [ContactRequest]) {
        func ids(_ array: IdentifierArray) -> [Identifier] {
            guard array.items != nil else { return [] }
            return (0..<Int(array.count)).map { identifierFromFFIArray(array, at: $0) }
        }
        self.requests = requests
        self.failedIdentities = ids(ffi.failed_identities)
        self.degradedIdentities = ids(ffi.degraded_identities)
        self.unpersistedIdentities = ids(ffi.unpersisted_identities)
        self.identitiesAttempted = ffi.identities_attempted
        self.isComplete = ffi.is_complete
        self.reachedNone = ffi.reached_none
    }
}

extension ManagedPlatformWallet {
    /// Read the public contact requests of every identity of this wallet, as
    /// `syncContactRequests()` does, and say which identities the read did not
    /// cover. Bridges `platform_wallet_sync_contact_requests_reporting`.
    ///
    /// It succeeds whenever the read ran, also when Platform answered for no
    /// identity: check `reachedNone`. The result names the identities that were
    /// missed, not those it tried, so list the wallet's identities before the
    /// call (`inMemoryIdentityIds()`): one loaded since was not tried.
    ///
    /// The call holds its manager's native-operation admission until Rust
    /// returned, as `syncKeyExchangeContactRequests(secretStore:)` does: it stores
    /// what it reads, and a manager that shuts down waits for it.
    ///
    /// - Throws: when no read ran, `.invalidHandle` while the manager shuts down
    ///   and `.notFound` for a wallet handle Rust does not know among them.
    public func syncContactRequestsReporting() async throws -> PublicContactRequestsResult {
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("syncContactRequestsReporting")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) { [self] () -> PublicContactRequestsResult in
            var array = ContactRequestHandleArray()
            var report = ContactSyncReportFFI()
            // Keep the wallet alive: its `deinit` destroys `handle`.
            let result = withExtendedLifetime(self) {
                platform_wallet_sync_contact_requests_reporting(handle, &array, &report)
            }
            defer {
                platform_wallet_contact_request_handle_array_free(&array)
                platform_wallet_contact_sync_report_free(&report)
            }
            try result.check()
            return PublicContactRequestsResult(ffi: report, requests: ContactRequest.owned(from: array))
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// The username that `code`, the text of a scanned contact code
    /// (`dash:?du=<username>&dapk=<key>`), names, to show and look up before
    /// anything is sent. Bridges `platform_wallet_contact_code_username`: Rust
    /// reads the code as the sends from it do
    /// (`sendContactRequestFromQR(senderIdentityId:uri:signer:)` and
    /// `PlatformWalletManager.sendKeyExchangeContactRequest` with the scanned text)
    /// and refuses the same ones. Nothing is signed, sent or looked up.
    ///
    /// - Throws: Rust's error for a text that is no contact code or whose key
    ///   does not read. Its message holds nothing of the key.
    public static func contactCodeUsername(_ code: String) throws -> String {
        // The C text would end at it
        try KeyDerivation.requireNoNUL(code, "code")
        var out: UnsafeMutablePointer<CChar>?
        try platform_wallet_contact_code_username(code, &out).check()
        guard let out else {
            throw PlatformWalletError.nullPointer("the contact code returned a null username")
        }
        defer { platform_wallet_string_free(out) }
        return String(cString: out)
    }
}
