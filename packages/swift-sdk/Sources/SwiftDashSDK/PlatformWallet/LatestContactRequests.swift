import DashSDKFFI
import Foundation

/// Which kind of contact request the latest one from one identity to another is
/// (`LATEST_CONTACT_REQUEST_*`).
public enum LatestContactRequest: Sendable, Equatable {
    /// The wallet tracks none.
    case none
    /// One of DashPay's older types, a `contactRequest` or a
    /// `privateContactRequest`.
    case olderType
    /// One through a key exchange.
    case throughKeyExchange

    init(ffi kind: UInt8) throws {
        switch kind {
        case UInt8(LATEST_CONTACT_REQUEST_NONE): self = .none
        case UInt8(LATEST_CONTACT_REQUEST_OLDER_TYPE): self = .olderType
        case UInt8(LATEST_CONTACT_REQUEST_KEY_EXCHANGE): self = .throughKeyExchange
        default:
            throw PlatformWalletError.deserialization("Unknown kind of latest contact request \(kind)")
        }
    }
}

/// Whether an identity can send a contact another request through a key exchange
/// after its latest one (`KeyExchangeRequestIntent.rotation`), by the rules
/// Rust judges the send by (`KEY_EXCHANGE_ROTATION_*`). The keys of the two and
/// the funds are not looked at.
public enum KeyExchangeRotationReadiness: Sendable, Equatable {
    /// It can. Offer a rotation for this one alone.
    case possible
    /// It sent the contact no request through a key exchange to follow.
    case nothingToFollow
    /// A request to the contact, of any type, is being sent or may still land.
    case earlierUnsettled
    /// Every request that can be sent to the contact is used up.
    case referencesUsedUp
    /// Rust has not read everything that says so. Read the requests
    /// (`ManagedPlatformWallet.syncKeyExchangeContactRequests(secretStore:)`)
    /// and ask again. It does not mean that an earlier one is unsettled.
    case notReadYet

    init(ffi rotation: UInt8) throws {
        switch rotation {
        case UInt8(KEY_EXCHANGE_ROTATION_POSSIBLE): self = .possible
        case UInt8(KEY_EXCHANGE_ROTATION_NOTHING_TO_FOLLOW): self = .nothingToFollow
        case UInt8(KEY_EXCHANGE_ROTATION_EARLIER_UNSETTLED): self = .earlierUnsettled
        case UInt8(KEY_EXCHANGE_ROTATION_REFERENCES_USED_UP): self = .referencesUsedUp
        case UInt8(KEY_EXCHANGE_ROTATION_NOT_READ_YET): self = .notReadYet
        default:
            throw PlatformWalletError.deserialization("Unknown rotation readiness \(rotation)")
        }
    }
}

/// How the latest contact requests between an identity of the wallet and a
/// contact went, as far as Rust has read them.
public struct LatestContactRequests: Sendable, Equatable {
    /// The identity's to the contact.
    public let sent: LatestContactRequest
    /// The contact's to the identity.
    public let received: LatestContactRequest
    /// Whether the identity can send another one through a key exchange.
    public let rotation: KeyExchangeRotationReadiness

    public init(
        sent: LatestContactRequest, received: LatestContactRequest, rotation: KeyExchangeRotationReadiness
    ) {
        self.sent = sent
        self.received = received
        self.rotation = rotation
    }

    init(ffi: LatestContactRequestsFFI) throws {
        self.init(
            sent: try LatestContactRequest(ffi: ffi.sent),
            received: try LatestContactRequest(ffi: ffi.received),
            rotation: try KeyExchangeRotationReadiness(ffi: ffi.rotation))
    }
}

extension PlatformWalletManager {
    /// How the latest contact requests between `identityId`, one of the wallet's
    /// identities, and `contactId` went, and whether the identity can send
    /// another one through a key exchange.
    ///
    /// It asks neither the network nor a signer: it is what the wallet tracks,
    /// as far as it has read. A send reads on before it decides, and may still
    /// refuse. Ask again after each read and each send. It waits while the
    /// shielded store is written, so it runs off the caller's thread.
    ///
    /// - Throws: `.identityNotFound` for an identity the wallet does not hold,
    ///   `.invalidHandle` while the manager shuts down, `.invalidParameter` for
    ///   an id that is not 32 bytes, and `.deserialization` for an answer this
    ///   SDK does not know.
    public func latestContactRequests(
        walletId: Data,
        identityId: Identifier,
        contactId: Identifier
    ) async throws -> LatestContactRequests {
        let latest = try await latestContactRequests(
            walletId: walletId, identityId: identityId, contactIds: [contactId])
        return latest[0]
    }

    /// The same for each of `contactIds`, in their order, in one call: what a
    /// list of contacts asks. It fails as a whole. Bridges
    /// `platform_wallet_manager_get_latest_contact_requests_with`.
    public func latestContactRequests(
        walletId: Data,
        identityId: Identifier,
        contactIds: [Identifier]
    ) async throws -> [LatestContactRequests] {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard contactIds.allSatisfy({ $0.count == 32 }) else {
            throw PlatformWalletError.invalidParameter("each contact id must be exactly 32 bytes")
        }
        let handle = self.handle
        // Counted as the other native manager operations are, so a teardown
        // waits for this call to return before it frees the manager.
        try admitNativeOp("latestContactRequests")
        defer { finishNativeOp() }
        return try await Task.detached(priority: .userInitiated) { () -> [LatestContactRequests] in
            var latest = [LatestContactRequestsFFI](repeating: LatestContactRequestsFFI(), count: contactIds.count)
            try walletId.withFFIBytes { walletPtr in
                try identityId.withFFIBytes { identityPtr in
                    try Data(contactIds.joined()).withUnsafeBytes { contacts in
                        try platform_wallet_manager_get_latest_contact_requests_with(
                            handle, walletPtr, identityPtr,
                            contacts.bindMemory(to: FFIByteTuple32.self).baseAddress, UInt(contactIds.count),
                            &latest
                        ).check()
                    }
                }
            }
            return try latest.map { try LatestContactRequests(ffi: $0) }
        }.value
    }
}
