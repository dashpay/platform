import DashSDKFFI
import Foundation

/// Whom a shielded tip to a username pays: the identity the name resolves
/// to and the raw 43-byte Orchard address its DashPay profile publishes.
/// `reviewShieldedTip` returns it and `sendShieldedTip` takes it back
/// unchanged, so a name or profile that changed in between cannot redirect
/// the payment.
public struct ShieldedTipRecipient: Sendable, Equatable {
    /// The 32-byte identity id the username resolves to.
    public let identityId: Data
    /// The raw 43-byte Orchard address the identity's profile publishes.
    public let address: Data

    public init(identityId: Data, address: Data) {
        self.identityId = identityId
        self.address = address
    }
}

/// How a tip recipient compares with the one the paying identity (or
/// account) last confirmed for the same name.
public enum ShieldedTipRecipientChange: Sendable, Equatable {
    /// No recipient was confirmed for the name from this payer before, and no
    /// earlier tip to it may have been paid. A recipient is confirmed once a
    /// tip to it executed; a tip proven unable to execute leaves the
    /// recipient on file as it was.
    case new
    /// The same identity and address as last confirmed.
    case unchanged
    /// The name now resolves to another identity, or its profile publishes
    /// another address. `previous` is the recipient last confirmed, or the
    /// one an earlier tip may have paid when the wallet cannot tell whether
    /// it did; do not call it confirmed.
    case changed(previous: ShieldedTipRecipient)
    /// An earlier tip to the name from this payer may have been paid to
    /// `recipient`, the recipient the name pays now, and the wallet can no
    /// longer tell whether it was (its saved transfer is gone without its
    /// outcome being known). Show that the earlier tip may have gone, and send
    /// again only on the user's confirmation. When the name now pays another
    /// recipient the change is `.changed(previous:)` from it instead.
    case maybePaid(recipient: ShieldedTipRecipient)
}

/// What the user confirms before tipping a name.
public struct ShieldedTipReview: Sendable, Equatable {
    /// Whom the name pays now. Pass it back to `sendShieldedTip` unchanged.
    public let recipient: ShieldedTipRecipient
    /// How it compares with the recipient last confirmed for the name.
    public let change: ShieldedTipRecipientChange
    /// An earlier shielded payment from this wallet to the recipient (its
    /// current address, or an address confirmed or staged for the name by
    /// this payer), or an earlier tip from this payer to the name, may still
    /// execute, so a send is refused (`shieldedTipPending`) until a shielded
    /// sync resolves it.
    public let unresolved: Bool

    public init(recipient: ShieldedTipRecipient, change: ShieldedTipRecipientChange, unresolved: Bool) {
        self.recipient = recipient
        self.change = change
        self.unresolved = unresolved
    }

    init(ffi: ShieldedTipReviewFFI) throws {
        let previous = ShieldedTipRecipient(
            identityId: withUnsafeBytes(of: ffi.previous_identity_id) { Data($0) },
            address: withUnsafeBytes(of: ffi.previous_address) { Data($0) })
        let change: ShieldedTipRecipientChange
        switch ffi.change {
        case SHIELDED_TIP_RECIPIENT_CHANGE_FFI_NEW: change = .new
        case SHIELDED_TIP_RECIPIENT_CHANGE_FFI_UNCHANGED: change = .unchanged
        case SHIELDED_TIP_RECIPIENT_CHANGE_FFI_CHANGED: change = .changed(previous: previous)
        case SHIELDED_TIP_RECIPIENT_CHANGE_FFI_MAYBE_PAID: change = .maybePaid(recipient: previous)
        default:
            throw PlatformWalletError.deserialization("Unknown shielded tip recipient change")
        }
        self.init(
            recipient: ShieldedTipRecipient(
                identityId: withUnsafeBytes(of: ffi.recipient_identity_id) { Data($0) },
                address: withUnsafeBytes(of: ffi.recipient_address) { Data($0) }),
            change: change,
            unresolved: ffi.unresolved)
    }
}

/// The account a shielded tip is paid from.
public enum ShieldedTipSource: Sendable, Equatable {
    /// The 32-byte id of a wallet identity: its own shielded account pays,
    /// proved with the seed when the tip is sent.
    case identity(Data)
    /// A shielded account named by its number. Rust refuses the identity
    /// account of a slot that holds an identity; pay from `.identity` then.
    case account(UInt32)
}

/// The shielded balance of a wallet identity's own account, as far as the
/// wallet can vouch for it. Show these states; do not add up stored notes.
public enum ShieldedIdentityBalance: Sendable, Equatable {
    /// The seed has not proved in this session which account is the
    /// identity's. `prepareShieldedIdentityAddress` proves it.
    case unverified
    /// The account is proved, but its ledger is not established (not bound,
    /// or neither restored nor scanned): the balance is not known, which is
    /// not zero.
    case unavailable(account: UInt32)
    /// Spendable credits of the identity's account.
    case available(account: UInt32, credits: UInt64)

    init(ffi: ShieldedIdentityBalanceFFI) throws {
        switch ffi.state {
        case SHIELDED_IDENTITY_BALANCE_STATE_FFI_UNVERIFIED: self = .unverified
        case SHIELDED_IDENTITY_BALANCE_STATE_FFI_UNAVAILABLE: self = .unavailable(account: ffi.account)
        case SHIELDED_IDENTITY_BALANCE_STATE_FFI_AVAILABLE:
            self = .available(account: ffi.account, credits: ffi.credits)
        default:
            throw PlatformWalletError.deserialization("Unknown shielded identity balance state")
        }
    }
}

extension PlatformWalletManager {
    /// Parse a tip amount the user typed in DASH into exact credits. Rust
    /// owns the rules (one optional `.` or `,` separator, no signs, grouping
    /// or exponents, nonzero, no digits finer than one credit). Show the
    /// parsed amount in the confirmation, not the typed text: `1,000` is one
    /// DASH.
    ///
    /// - Throws: `PlatformWalletError.invalidParameter` with Rust's reason for
    ///   a refused amount.
    nonisolated public static func parseShieldedTipAmount(_ text: String) throws -> UInt64 {
        try requireCString(text, "amount text")
        var credits: UInt64 = 0
        try text.withCString { textPtr in
            try platform_wallet_parse_shielded_tip_amount(textPtr, &credits).check()
        }
        return credits
    }

    /// Resolve `username` for the user to confirm a shielded tip from
    /// `source`: whom it pays now, how that compares with the recipient
    /// `source` last confirmed for the name or may have paid (`maybePaid`),
    /// and whether an earlier shielded payment to it is still unresolved.
    /// Changes nothing; fetches the name and the profile from the network
    /// with proof. Pass the `source` the send will pay from: the review only
    /// reads what is on file for it.
    ///
    /// Throws `shieldedTipNameNotFound` for a name that does not exist;
    /// `shieldedTipNoShieldedAddress` for an identity with no profile, or
    /// whose profile publishes no valid shielded address; `walletOperation`
    /// with Rust's reason for a wallet whose shielded accounts are not bound;
    /// `shieldedTipRecipientMismatch` when `contactIdentityId` is set and the
    /// name now belongs to another identity;
    /// `shieldedRecoveryCorrupted` / `shieldedRecoveryKeysRequired` when the
    /// wallet cannot tell whom a saved shielded spend pays.
    ///
    /// `contactIdentityId`: when the tip starts from a saved contact, pass the
    /// contact's 32-byte identity id. Rust refuses with
    /// `shieldedTipRecipientMismatch` when the name now belongs to another
    /// identity. Pass `nil` when the user typed the name.
    public func reviewShieldedTip(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        contactIdentityId: Data? = nil
    ) async throws -> ShieldedTipReview {
        try ensureConfigured()
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        if let contactIdentityId, contactIdentityId.count != 32 {
            throw PlatformWalletError.invalidParameter("contactIdentityId must be exactly 32 bytes")
        }
        let (sourceIdentity, sourceAccount) = try Self.tipSourceArguments(source)
        try PlatformWalletManager.requireCString(username, "username")
        return try await withAdmittedNativeOperation("reviewShieldedTip") { handle in
            var out = ShieldedTipReviewFFI()
            try PlatformWalletManager.withBytes(walletId) { widPtr in
                try PlatformWalletManager.withBytes(sourceIdentity) { sourcePtr in
                    try PlatformWalletManager.withBytes(contactIdentityId) { contactPtr in
                        try username.withCString { usernamePtr in
                            try platform_wallet_manager_review_shielded_tip(
                                handle, widPtr, sourcePtr, sourceAccount, usernamePtr,
                                contactPtr, &out
                            ).check()
                        }
                    }
                }
            }
            return try ShieldedTipReview(ffi: out)
        }
    }

    /// `source` as the C exports read it: `.identity` crosses as a non-null
    /// id, `.account` as a null id with the account number.
    private static func tipSourceArguments(
        _ source: ShieldedTipSource
    ) throws -> (Data?, UInt32) {
        switch source {
        case .identity(let identityId):
            guard identityId.count == 32 else {
                throw PlatformWalletError.invalidParameter("source identity id must be exactly 32 bytes")
            }
            return (identityId, 0)
        case .account(let account):
            return (nil, account)
        }
    }

    /// Send a shielded tip of `amount` credits to `username` from `source`,
    /// paying `expectedRecipient`, which must be the `recipient` of the
    /// review the user confirmed, passed back unchanged. Rust resolves the
    /// name again and refuses a recipient that changed. `memo` is an
    /// optional UTF-8 text on the recipient's note, encoded and checked
    /// (at most 32 bytes) by Rust.
    ///
    /// `contactIdentityId`: when the tip starts from a saved contact, pass the
    /// contact's 32-byte identity id. Rust refuses with
    /// `shieldedTipRecipientMismatch` when the name now belongs to another
    /// identity (also when the review was not given it). Pass `nil` when the
    /// user typed the name.
    ///
    /// `resolver` supplies the Orchard spend authority for this one call,
    /// as for `shieldedTransfer`. The proof runs on a detached task.
    ///
    /// Throws:
    /// - `shieldedSpendUnconfirmed`: the tip may have left the wallet and
    ///   may still execute. Never send it again; a shielded sync resolves
    ///   it. (`transactionBroadcastUnconfirmed` means the same.)
    /// - `shieldedTipPending`: this call sent nothing. Another tip is being
    ///   sent, or an earlier payment to the recipient is unresolved. That
    ///   payment may be this same tip and may pay the recipient: a shielded
    ///   sync resolves it as executed or as unable to execute, and the
    ///   refusal ends either way. Send again only once it is known to have
    ///   failed, never because the refusal ended; when the exact attempt
    ///   cannot be identified, treat its outcome as unknown and do not send
    ///   again.
    /// - `shieldedTipRecipientMismatch`: `contactIdentityId` is set and the
    ///   name now belongs to another identity. Nothing sent; the user picks
    ///   the recipient again.
    /// - `shieldedTipNameNotFound` / `shieldedTipNoShieldedAddress`: the
    ///   name does not exist, or no valid shielded address is published for
    ///   it, as for the review. Nothing sent.
    /// - `shieldedTipRecipientChanged`: the name now resolves to another
    ///   recipient than `expectedRecipient`: another identity, another
    ///   shielded address, or both. Nothing sent; review and confirm again.
    /// - `identityNotFound`: the wallet holds no identity `source` names.
    ///   Nothing sent.
    /// - Anything else: this call sent nothing.
    public func sendShieldedTip(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        contactIdentityId: Data? = nil,
        amount: UInt64,
        memo: String? = nil,
        resolver: MnemonicResolver
    ) async throws {
        try await sendShieldedTipBody(
            walletId: walletId, source: source, username: username,
            expectedRecipient: expectedRecipient, contactIdentityId: contactIdentityId,
            amount: amount, memo: memo, resolver: resolver, plan: nil, waitEvidence: .discard)
    }

    /// ``sendShieldedTip(walletId:source:username:expectedRecipient:contactIdentityId:amount:memo:resolver:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the tip succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the tip must never be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedTransfer``, always holds what
    /// the wait established: a tip is a shielded transfer and succeeds only
    /// once its wait returned, so this write gives no absent reason.
    public func sendShieldedTipWithWaitResult(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        contactIdentityId: Data? = nil,
        amount: UInt64,
        memo: String? = nil,
        resolver: MnemonicResolver
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await sendShieldedTipBody(
            walletId: walletId, source: source, username: username,
            expectedRecipient: expectedRecipient, contactIdentityId: contactIdentityId,
            amount: amount, memo: memo, resolver: resolver, plan: nil,
            waitEvidence: .keepWalletWrite)
    }

    /// `sendShieldedTip` against `plan`, a `.transfer` plan of the paying
    /// account from `shieldedPlanSpend` whose amount and fee the user
    /// confirmed; pass the plan's `amount` as `amount`. Rust spends exactly
    /// the plan's notes for its fee, or throws `shieldedPlanChanged` with
    /// nothing reserved or sent when the plan no longer holds (the notes, the
    /// fee or the network's protocol version moved, or the plan is for
    /// another account, amount or kind): plan again and have the user confirm
    /// the new fee. That refusal, like every error saying nothing was sent,
    /// leaves the recipient on file for the name as it was. Every other error is the one `sendShieldedTip` throws for the
    /// same call. A digest that is not 32 bytes throws `invalidParameter`
    /// before any FFI call.
    public func sendShieldedTip(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        contactIdentityId: Data? = nil,
        amount: UInt64,
        memo: String? = nil,
        resolver: MnemonicResolver,
        plan: ShieldedSpendPlan
    ) async throws {
        try await sendShieldedTipBody(
            walletId: walletId, source: source, username: username,
            expectedRecipient: expectedRecipient, contactIdentityId: contactIdentityId,
            amount: amount, memo: memo, resolver: resolver, plan: plan, waitEvidence: .discard)
    }

    /// ``sendShieldedTip(walletId:source:username:expectedRecipient:contactIdentityId:amount:memo:resolver:plan:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the tip succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, `.shieldedSpendUnconfirmed` included, after which
    /// the tip must never be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shieldedTransfer``, always holds what
    /// the wait established: a tip is a shielded transfer and succeeds only
    /// once its wait returned, so this write gives no absent reason.
    public func sendShieldedTipWithWaitResult(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        contactIdentityId: Data? = nil,
        amount: UInt64,
        memo: String? = nil,
        resolver: MnemonicResolver,
        plan: ShieldedSpendPlan
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await sendShieldedTipBody(
            walletId: walletId, source: source, username: username,
            expectedRecipient: expectedRecipient, contactIdentityId: contactIdentityId,
            amount: amount, memo: memo, resolver: resolver, plan: plan,
            waitEvidence: .keepWalletWrite)
    }

    /// The send behind both `sendShieldedTip` overloads and their
    /// `...WithWaitResult` forms: the export with the plan's digest when there
    /// is a plan, the tip's own export otherwise, each its `_with_wait_result`
    /// form.
    private func sendShieldedTipBody<Evidence>(
        walletId: Data,
        source: ShieldedTipSource,
        username: String,
        expectedRecipient: ShieldedTipRecipient,
        contactIdentityId: Data?,
        amount: UInt64,
        memo: String?,
        resolver: MnemonicResolver,
        plan: ShieldedSpendPlan?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try ensureConfigured()
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard expectedRecipient.identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("expectedRecipient.identityId must be exactly 32 bytes")
        }
        guard expectedRecipient.address.count == 43 else {
            throw PlatformWalletError.invalidParameter("expectedRecipient.address must be exactly 43 bytes")
        }
        if let contactIdentityId, contactIdentityId.count != 32 {
            throw PlatformWalletError.invalidParameter("contactIdentityId must be exactly 32 bytes")
        }
        let (sourceIdentity, sourceAccount) = try Self.tipSourceArguments(source)
        try PlatformWalletManager.requireCString(username, "username")
        if let memo {
            try PlatformWalletManager.requireCString(memo, "memo")
        }
        guard let resolverHandle = resolver.handle else {
            throw PlatformWalletError.invalidParameter("MnemonicResolver has no handle")
        }
        // Counted as the other native manager operations are, so a teardown
        // waits for this call to return before it frees the manager.
        try admitNativeOp("sendShieldedTip")
        defer { finishNativeOp() }
        let handle = self.handle
        let calls = nativeShieldedTipCalls
        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            // Guaranteed keepalive of the resolver across the FFI call, whose
            // vtable callback fires during it: same rationale as
            // `shieldedTransfer`.
            try withExtendedLifetime(resolver) {
                try PlatformWalletManager.withBytes(walletId) { widPtr in
                    try PlatformWalletManager.withBytes(sourceIdentity) { sourcePtr in
                        try PlatformWalletManager.withBytes(expectedRecipient.identityId) { expectedIdPtr in
                            try PlatformWalletManager.withBytes(expectedRecipient.address) { expectedAddressPtr in
                                try PlatformWalletManager.withBytes(contactIdentityId) { contactPtr in
                                    try username.withCString { usernamePtr in
                                        let send: (UnsafePointer<CChar>?) throws -> Evidence = { memoPtr in
                                            try withPlanDigest(plan) { digestPtr in
                                                try waitEvidence.walletCall({ waitResultOut in
                                                    if let digestPtr {
                                                        return calls.sendTipWithPlan(
                                                            handle, widPtr, resolverHandle, sourcePtr,
                                                            sourceAccount, usernamePtr, expectedIdPtr,
                                                            expectedAddressPtr, contactPtr, amount, memoPtr,
                                                            digestPtr, waitResultOut)
                                                    }
                                                    return calls.sendTip(
                                                        handle, widPtr, resolverHandle, sourcePtr,
                                                        sourceAccount, usernamePtr, expectedIdPtr,
                                                        expectedAddressPtr, contactPtr, amount, memoPtr,
                                                        waitResultOut)
                                                }, value: {}).evidence
                                            }
                                        }
                                        if let memo {
                                            return try memo.withCString { try send($0) }
                                        }
                                        return try send(nil)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }.value
    }

    /// The shielded balance of the wallet identity `identityId`'s own
    /// account, from local state only. Show the state: `.unverified` until
    /// `prepareShieldedIdentityAddress` proves the identity's account in this
    /// session, `.unavailable` while its ledger is not established.
    ///
    /// Rust gives the read a wait budget of 100 ms. It throws
    /// `shieldedBalanceBusy` when the read did not finish within it, because
    /// the wallet's state or its shielded store was held: the only error of
    /// this call that means keep the last state and read again later. Any
    /// other error is a failure to show. Throws
    /// `identityNotFound` when the wallet holds no identity `identityId`.
    public func shieldedIdentityBalance(walletId: Data, identityId: Data) async throws -> ShieldedIdentityBalance {
        try ensureConfigured()
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be exactly 32 bytes")
        }
        return try await withAdmittedNativeOperation("shieldedIdentityBalance") { handle in
            var out = ShieldedIdentityBalanceFFI()
            try PlatformWalletManager.withBytes(walletId) { widPtr in
                try PlatformWalletManager.withBytes(identityId) { idPtr in
                    try platform_wallet_manager_shielded_identity_balance(
                        handle, widPtr, idPtr, &out
                    ).check()
                }
            }
            return try ShieldedIdentityBalance(ffi: out)
        }
    }

    /// Refuse `text` when it holds a NUL: a C string ends at its first NUL,
    /// so Rust would read only what precedes it and judge a different text
    /// than the caller passed. What the text may otherwise hold is Rust's
    /// to decide.
    nonisolated static func requireCString(_ text: String, _ name: String) throws {
        if text.utf8.contains(0) {
            throw PlatformWalletError.invalidParameter(
                "\(name) contains a NUL character and cannot be passed to the wallet")
        }
    }

    /// Run `body` with a pointer to `data`'s bytes, or with `nil` when
    /// `data` is `nil`. A non-nil `data` must not be empty.
    nonisolated private static func withBytes<R>(
        _ data: Data?,
        _ body: (UnsafePointer<UInt8>?) throws -> R
    ) throws -> R {
        guard let data else { return try body(nil) }
        return try data.withUnsafeBytes { raw in
            guard let pointer = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                throw PlatformWalletError.invalidParameter("byte buffer baseAddress is nil")
            }
            return try body(pointer)
        }
    }
}
