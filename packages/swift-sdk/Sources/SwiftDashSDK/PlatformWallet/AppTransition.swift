import DashSDKFFI
import Foundation

/// The identity key that signs an app's transition. `.master` deserves a warning.
public struct AppTransitionSigningKey: Sendable, Equatable {
    public let id: UInt32
    public let purpose: KeyPurpose
    public let securityLevel: SecurityLevel
    public let keyType: KeyType

    public init(id: UInt32, purpose: KeyPurpose, securityLevel: SecurityLevel, keyType: KeyType) {
        self.id = id
        self.purpose = purpose
        self.securityLevel = securityLevel
        self.keyType = keyType
    }
}

/// What an app's transition asks for, and the key that would sign it.
public struct AppTransitionReview: Sendable, Equatable {
    /// The identity whose key signs; the voter identity of a masternode vote.
    public let ownerId: Identifier
    /// SHA-256 of the unsigned transition as the app sent it (32 bytes).
    public let transitionHash: Data
    public let signingKey: AppTransitionSigningKey
    /// What to show. When `complete` is `false`, its `details` and those of
    /// its batch rows must be on screen before approval.
    public let summary: ManagedPlatformWallet.ParsedStateTransition

    public init(
        ownerId: Identifier,
        transitionHash: Data,
        signingKey: AppTransitionSigningKey,
        summary: ManagedPlatformWallet.ParsedStateTransition
    ) {
        self.ownerId = ownerId
        self.transitionHash = transitionHash
        self.signingKey = signingKey
        self.summary = summary
    }
}

/// A signed transition that has not been sent.
public struct SignedAppTransition: Sendable, Equatable {
    /// What `submitAppTransition` sends. Store them before the first call.
    public let signedBytes: Data
    /// SHA-256 of `signedBytes` (32 bytes).
    public let transactionId: Data

    public init(signedBytes: Data, transactionId: Data) {
        self.signedBytes = signedBytes
        self.transactionId = transactionId
    }
}

/// How one submission of a signed app transition ended. Once a copy may have
/// reached a node, every outcome but `pending` rests on a proof. `stale`,
/// `insufficientCredits` and `rejected` are also reported when every node the
/// first submission reached refused it outright.
public enum AppTransitionOutcome: Sendable, Equatable {
    /// Proved to have executed on Platform.
    case confirmed
    /// A copy may have reached a node and its result is not known. Submit the
    /// same bytes again, with `mayHaveBeenSent: true`, to find out. One that a
    /// node accepted and no block took leaves no proof. If it can no longer
    /// execute, it stays `pending` however often it is submitted: the app
    /// decides when to stop.
    case pending
    /// No node took it and no earlier copy was sent. Submitting the same
    /// bytes is safe.
    case notSent
    /// Its nonce or revision is out of date: the app has to rebuild it.
    case stale
    /// The identity cannot pay for it.
    case insufficientCredits
    /// Platform refused it.
    case rejected(message: String)

    /// The submission has already run, so an outcome this build does not know
    /// is `pending`, never an error: the transition may have landed.
    init(ffi: AppTransitionOutcomeFFI) {
        switch ffi.outcome {
        case UInt8(APP_TRANSITION_OUTCOME_CONFIRMED): self = .confirmed
        case UInt8(APP_TRANSITION_OUTCOME_NOT_SENT): self = .notSent
        case UInt8(APP_TRANSITION_OUTCOME_STALE): self = .stale
        case UInt8(APP_TRANSITION_OUTCOME_INSUFFICIENT_CREDITS): self = .insufficientCredits
        case UInt8(APP_TRANSITION_OUTCOME_REJECTED):
            self = .rejected(message: ffi.message.map { String(cString: $0) } ?? "")
        default: self = .pending
        }
    }
}

/// Why an app's transition was not reviewed or signed. Nothing was sent.
public enum AppTransitionError: LocalizedError, Sendable, Equatable {
    /// A type or version this SDK does not know, one no identity key signs,
    /// or one not active on the network. The wallet may need an update.
    case unsupported(message: String)
    /// Malformed, already signed, not in its one canonical encoding, or asking
    /// for a key, key limits or a recipient address type that Platform refuses.
    case invalid(message: String)
    /// `ownerId` has to sign, and this wallet does not hold it.
    case notHeld(ownerId: Identifier)
    /// The wallet holds no key of the identity that may sign it.
    case noEligibleKey
    /// `currentKeyId` would sign now, not the reviewed key. Review again.
    case keyChanged(currentKeyId: UInt32)
    /// Platform could not be read. Safe to try again.
    case readFailed(message: String)
    /// The signer did not sign.
    case signingFailed(message: String)

    /// `nil` when `ffi` is not a refusal.
    init?(ffi: AppTransitionRefusalFFI) throws {
        let message = ffi.message.map { String(cString: $0) } ?? ""
        switch ffi.status {
        case UInt8(APP_TRANSITION_STATUS_OK): return nil
        case UInt8(APP_TRANSITION_STATUS_UNSUPPORTED): self = .unsupported(message: message)
        case UInt8(APP_TRANSITION_STATUS_INVALID): self = .invalid(message: message)
        case UInt8(APP_TRANSITION_STATUS_NOT_HELD):
            self = .notHeld(ownerId: withUnsafeBytes(of: ffi.owner_id) { Data($0) })
        case UInt8(APP_TRANSITION_STATUS_NO_ELIGIBLE_KEY): self = .noEligibleKey
        case UInt8(APP_TRANSITION_STATUS_KEY_CHANGED):
            self = .keyChanged(currentKeyId: ffi.current_key_id)
        case UInt8(APP_TRANSITION_STATUS_READ_FAILED): self = .readFailed(message: message)
        case UInt8(APP_TRANSITION_STATUS_SIGNING_FAILED): self = .signingFailed(message: message)
        default:
            throw PlatformWalletError.deserialization("Unknown app transition status \(ffi.status)")
        }
    }

    public var errorDescription: String? {
        switch self {
        case .unsupported(let message), .invalid(let message), .readFailed(let message),
             .signingFailed(let message):
            return message
        case .notHeld: return "The identity that has to sign is not held by this wallet"
        case .noEligibleKey: return "This wallet holds no key that may sign the transition"
        case .keyChanged(let id): return "Key \(id) would sign now, not the reviewed key"
        }
    }
}

extension AppTransitionReview {
    init(ffi: AppTransitionReviewFFI) throws {
        guard let purpose = KeyPurpose(rawValue: ffi.key_purpose),
              let securityLevel = SecurityLevel(rawValue: ffi.key_security_level),
              let keyType = KeyType(rawValue: ffi.key_type)
        else {
            throw PlatformWalletError.deserialization("Unknown kind of app transition signing key")
        }
        self.init(
            ownerId: withUnsafeBytes(of: ffi.owner_id) { Data($0) },
            transitionHash: withUnsafeBytes(of: ffi.transition_hash) { Data($0) },
            signingKey: AppTransitionSigningKey(
                id: ffi.key_id,
                purpose: purpose,
                securityLevel: securityLevel,
                keyType: keyType
            ),
            summary: try ManagedPlatformWallet.makeParsedStateTransition(from: ffi.summary)
        )
    }
}

/// Signing and broadcasting a state transition an app built and cannot sign
/// itself (App Connect `dashpay://sign`): review it, sign what the user
/// approved, store the signed bytes, then submit them. Every decision is
/// Rust's (`IdentityWallet`); the caller owns the URI, its expiry, the
/// approval and storage.
extension ManagedPlatformWallet {
    /// Check an unsigned transition (the bytes of `st`) and describe it for
    /// approval, with the key that would sign it. Signs and sends nothing.
    /// Reads Platform. Throws `AppTransitionError` when it is refused.
    public func reviewAppTransition(
        _ transition: Data,
        signer: KeychainSigner
    ) async throws -> AppTransitionReview {
        let bytes = [UInt8](transition)
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pinned: the review asks the signer which keys it holds through a callback.
            try withExtendedLifetime((self, signer)) {
                var out = AppTransitionReviewFFI()
                let result = Self.withPointer(to: bytes) { pointer, count in
                    platform_wallet_review_app_transition(handle, pointer, count, signer.handle, &out)
                }
                try result.check()
                defer { platform_wallet_app_transition_review_free(&out) }
                if let refusal = try AppTransitionError(ffi: out.refusal) { throw refusal }
                return try AppTransitionReview(ffi: out)
            }
        }.value
    }

    /// Sign `transition` after the same checks, with the reviewed key
    /// `expectedKeyId` (`AppTransitionReview.signingKey`) or not at all.
    /// `expectedHash` is `AppTransitionReview.transitionHash`: other bytes
    /// than the reviewed ones are `.invalid`, before the signer is asked.
    /// Sends nothing. Throws `AppTransitionError` when it is refused,
    /// `.keyChanged` when another key would sign now.
    public func signAppTransition(
        _ transition: Data,
        expectedKeyId: UInt32,
        expectedHash: Data,
        signer: KeychainSigner
    ) async throws -> SignedAppTransition {
        let bytes = [UInt8](transition)
        let hash = [UInt8](expectedHash)
        return try await Task.detached(priority: .userInitiated) { [self] in
            try withExtendedLifetime((self, signer)) {
                var out = SignedAppTransitionFFI()
                let result = Self.withPointer(to: bytes) { pointer, count in
                    Self.withPointer(to: hash) { hashPointer, hashCount in
                        platform_wallet_sign_app_transition(
                            handle, pointer, count, expectedKeyId, hashPointer, hashCount,
                            signer.handle, &out
                        )
                    }
                }
                try result.check()
                defer { platform_wallet_signed_app_transition_free(&out) }
                if let refusal = try AppTransitionError(ffi: out.refusal) { throw refusal }
                guard let signed = out.signed_bytes else {
                    throw PlatformWalletError.deserialization("Signed app transition is empty")
                }
                return SignedAppTransition(
                    signedBytes: Data(bytes: signed, count: Int(out.signed_bytes_len)),
                    transactionId: withUnsafeBytes(of: out.transaction_id) { Data($0) }
                )
            }
        }.value
    }

    /// Send exactly `signedBytes` and wait for their result, for up to about
    /// a minute after the broadcast. Pass `mayHaveBeenSent: true` unless this
    /// is known to be the first submission of these bytes.
    ///
    /// Throwing means nothing was sent, for example because the wallet was
    /// removed, with one exception: a ``PlatformWalletError`` whose
    /// `payment?.delivery` is `.maybeSent` (it is
    /// `.transactionBroadcastUnconfirmed`) reports a panic in the wallet, and
    /// the transition may have been sent. Read the class before treating a
    /// thrown error as "not sent". That one is settled by a proved lookup,
    /// never by rebuilding: treat it as ``AppTransitionOutcome/pending``,
    /// submit the same signed bytes again with `mayHaveBeenSent: true`, and
    /// neither pass `false` for these bytes again (a nonce refusal would then
    /// read as ``AppTransitionOutcome/stale``) nor sign a new transition for
    /// the same change before that. It is thrown only where a Rust panic
    /// unwinds (a host build, for one); an iOS build still ends the process
    /// on a panic.
    ///
    /// After an identity update is confirmed, call
    /// `refreshIdentity(identityId:)` so the wallet's own copy follows.
    public func submitAppTransition(
        _ signedBytes: Data,
        mayHaveBeenSent: Bool
    ) async throws -> AppTransitionOutcome {
        try await submitAppTransition(
            signedBytes, mayHaveBeenSent: mayHaveBeenSent, waitEvidence: .discard
        ).value
    }

    /// ``submitAppTransition(_:mayHaveBeenSent:)`` with the evidence of its
    /// wait (``WalletWriteEvidence``) beside the outcome. Throws and returns
    /// exactly as the plain call does: a thrown error whose
    /// `payment?.delivery` is `.maybeSent` means the transition may have been
    /// sent, and is settled as that call says.
    ///
    /// The evidence has one step, ``WalletWriteStep/appTransition``, only
    /// when the outcome is confirmed: what the wait established, or
    /// ``WalletWriteAbsentWait/provedByLaterRead`` when the wait returned no
    /// verified result and a proved block then held exactly the submitted
    /// bytes with result code 0. No read of state stands in for that block,
    /// so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``. For any other
    /// outcome its steps are empty: the transition is not known to have
    /// executed. Empty steps do not mean nothing was sent
    /// (``AppTransitionOutcome/pending`` may have reached a node): decide a
    /// retry from the outcome, as for the plain call.
    public func submitAppTransitionWithWaitResult(
        _ signedBytes: Data,
        mayHaveBeenSent: Bool
    ) async throws -> WalletWriteResult<AppTransitionOutcome> {
        let (value, evidence) = try await submitAppTransition(
            signedBytes, mayHaveBeenSent: mayHaveBeenSent, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func submitAppTransition<Evidence>(
        _ signedBytes: Data,
        mayHaveBeenSent: Bool,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: AppTransitionOutcome, evidence: Evidence) {
        let bytes = [UInt8](signedBytes)
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: AppTransitionOutcome, evidence: Evidence) in
            var out = AppTransitionOutcomeFFI()
            // The wallet is pinned: its `deinit` destroys the handle the call uses.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime(self) {
                    Self.withPointer(to: bytes) { pointer, count in
                        platform_wallet_submit_app_transition_with_wait_result(
                            handle, pointer, count, mayHaveBeenSent, &out, waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_wallet_app_transition_outcome_free(&out) }
                return AppTransitionOutcome(ffi: out)
            })
        }.value
    }

    /// `bytes` as the pointer and length the C calls take: an empty array has
    /// no base address, and Rust, not a null check, refuses an empty transition.
    private static func withPointer<Result>(
        to bytes: [UInt8],
        _ body: (UnsafePointer<UInt8>, UInt) -> Result
    ) -> Result {
        var empty: UInt8 = 0
        guard !bytes.isEmpty else { return body(&empty, 0) }
        return bytes.withUnsafeBufferPointer { body($0.baseAddress!, UInt($0.count)) }
    }
}
