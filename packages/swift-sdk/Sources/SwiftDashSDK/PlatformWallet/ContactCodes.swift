import DashSDKFFI
import Foundation

// Contact codes: what an identity shows as a QR code to be added as a contact
// (`dash:?du=<username>&dapk=<key>`). A code belongs to the identity that showed
// it. Rust makes and reads them, records one it shows, and says which pending
// requests came from one (`DashPayView::show_contact_code`,
// `requests_from_contact_code`); this file only bridges. Which kind of request a
// scan sends is the route's to say (`ManagedPlatformWallet.contactRequestRoute`),
// not the code's: `ManagedPlatformWallet.sendContactRequestFromQR` for
// `.classical`, `PlatformWalletManager.sendKeyExchangeContactRequest` with the
// scanned text for `.keyExchange`.

/// Which kind of contact request a contact code holds a key for
/// (`CONTACT_CODE_KIND_*`). Where a scan sends the other kind, the request
/// carries no proof that it came from the code
/// (`ContactRequest.hasContactCodeProof()`).
public enum ContactCodeKind: Sendable, Equatable {
    /// One of DashPay's older request types.
    case olderRequest
    /// A request through a key exchange.
    case keyExchangeRequest

    init(ffi kind: UInt8) throws {
        switch kind {
        case UInt8(CONTACT_CODE_KIND_OLDER_REQUEST): self = .olderRequest
        case UInt8(CONTACT_CODE_KIND_KEY_EXCHANGE_REQUEST): self = .keyExchangeRequest
        default:
            throw PlatformWalletError.deserialization("Unknown contact code kind \(kind)")
        }
    }
}

/// A contact code to show, as Rust made it
/// (`ManagedPlatformWallet.showContactCode(ownerIdentityId:username:)`).
public struct ShownContactCode: Sendable, Equatable {
    /// What the QR code holds: `dash:?du=<username>&dapk=<key>`.
    public let code: String
    /// When it expires.
    public let validUntil: Date
    /// The kind of request it holds a key for.
    public let kind: ContactCodeKind
    /// Whether this device has a record of the code, by which
    /// `ManagedPlatformWallet.contactRequestsFromCode(identityId:)` tells the
    /// requests that came from it. False for `.olderRequest`, which has none, and
    /// where the record could not be kept. The code works all the same: requests
    /// from it are ordinary ones then.
    public let recorded: Bool

    public init(code: String, validUntil: Date, kind: ContactCodeKind, recorded: Bool) {
        self.code = code
        self.validUntil = validUntil
        self.kind = kind
        self.recorded = recorded
    }

    /// The caller frees `ffi.code`.
    init(ffi: ShownContactCodeFFI) throws {
        guard let code = ffi.code else {
            throw PlatformWalletError.nullPointer("the contact code to show is null")
        }
        self.init(
            code: String(cString: code),
            validUntil: Date(timeIntervalSince1970: TimeInterval(ffi.valid_until)),
            kind: try ContactCodeKind(ffi: ffi.kind),
            recorded: ffi.recorded)
    }
}

extension ManagedPlatformWallet {
    /// The contact code `ownerIdentityId`, one of this wallet's identities, shows
    /// to be added as a contact, valid for one hour. Bridges
    /// `platform_wallet_show_contact_code`.
    ///
    /// Rust decides which kind it is, from the keys the network says the identity
    /// holds, or from its own copy where the network does not answer within some
    /// seconds. A code for requests through a key exchange is recorded on this
    /// device before it is given. `username` is the owner's DPNS name where it is
    /// known here. An empty one is looked up, as for an imported or restored
    /// identity whose name is not stored on this device.
    ///
    /// Each call makes a code of its own. The call may wait for the network and for
    /// the shielded store, so it runs off the caller's actor, and holds its
    /// manager's native-operation admission until Rust returned.
    ///
    /// - Throws: Rust's error where the identity has no username or the key cannot
    ///   be derived, `.notFound` for a wallet handle Rust does not know,
    ///   `.invalidHandle` while the manager shuts down, and `.invalidParameter` for
    ///   an id that is not 32 bytes or a username with a NUL.
    public func showContactCode(
        ownerIdentityId: Identifier,
        username: String
    ) async throws -> ShownContactCode {
        // The C text would end at it
        try KeyDerivation.requireNoNUL(username, "username")
        let handle = self.handle
        let coreSigner = MnemonicResolver()
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("showContactCode")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) { [self] () -> ShownContactCode in
            var shown = ShownContactCodeFFI()
            defer { if let code = shown.code { platform_wallet_string_free(code) } }
            // Keep the resolver, whose callback fires during the call, and the
            // wallet, whose `deinit` destroys `handle`.
            try withExtendedLifetime((self, coreSigner)) {
                try ownerIdentityId.withFFIBytes { ownerPtr in
                    try platform_wallet_show_contact_code(
                        handle, ownerPtr, username, coreSigner.handle, &shown
                    ).check()
                }
            }
            return try ShownContactCode(ffi: shown)
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// The senders of the pending contact requests to `identityId` that came from a
    /// contact code it showed on this device, for a host to show those first.
    /// Bridges `platform_wallet_get_contact_requests_from_code`.
    ///
    /// Each is a pending request like any other: it waits for the user, who accepts
    /// it as any other, and nothing is paid without a tap. A sender that is not
    /// among them is an ordinary request, and no error. The order is by id and says
    /// nothing of time.
    ///
    /// Rust makes the answer from what the wallet tracks now, so keep no copy of it:
    /// ask after each `syncKeyExchangeContactRequests(secretStore:)` and whenever the
    /// requests are shown. It asks neither the network nor the signer, but may wait
    /// for the shielded store, which a scan can hold for a while, so it runs off the
    /// caller's actor. The call holds its manager's native-operation admission until
    /// Rust returned.
    ///
    /// - Throws: `.identityNotFound` for an identity the wallet does not hold,
    ///   `.notFound` for a wallet handle Rust does not know, `.invalidHandle` while
    ///   the manager shuts down, `.invalidParameter` for an id that is not 32
    ///   bytes, and Rust's error for a store that cannot be read.
    public func contactRequestsFromCode(identityId: Identifier) async throws -> [Identifier] {
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("contactRequestsFromCode")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) { [self] () -> [Identifier] in
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try identityId.withFFIBytes { identityPtr in
                    try readIdentifierArray {
                        platform_wallet_get_contact_requests_from_code(handle, identityPtr, &$0)
                    }
                }
            }
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// Which kind of request `code`, the text of a scanned contact code, holds a
    /// key for. Bridges `platform_wallet_contact_code_kind`, which reads the code as
    /// `contactCodeUsername(_:)` does and refuses the same ones. It does not say how
    /// a request to its owner goes out: that is
    /// `contactRequestRoute(identityId:contactId:)`'s.
    public static func contactCodeKind(_ code: String) throws -> ContactCodeKind {
        // The C text would end at it
        try KeyDerivation.requireNoNUL(code, "code")
        var kind: UInt8 = 0
        try platform_wallet_contact_code_kind(code, &kind).check()
        return try ContactCodeKind(ffi: kind)
    }
}
