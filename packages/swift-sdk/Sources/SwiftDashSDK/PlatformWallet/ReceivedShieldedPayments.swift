import DashSDKFFI
import Foundation

/// Whom an identity gave the address a payment was paid to. It names who was
/// given the address, not who paid: anyone who has learned an address can pay it.
public enum PaidShieldedAddress: Sendable, Equatable {
    /// An address no contact request carried, as the one the identity's
    /// profile publishes: a tip.
    case other
    /// The address the identity gave this contact (a 32-byte identity id).
    case ofContact(Data)
    /// An address the identity gave a contact, which the wallet cannot name:
    /// the requests the identity sent were not all read since the app started
    /// (`ManagedPlatformWallet.syncKeyExchangeContactRequests`), or a newer
    /// request took the place of the one that carried it.
    case ofUnknownContact
}

/// One payment an identity received in its own shielded account.
public struct ReceivedShieldedPayment: Sendable, Equatable {
    /// The 32-byte commitment of the note that holds the payment: one of the
    /// `noteCmxs` of its `PersistentShieldedActivity` row.
    public let noteCommitment: Data
    /// Whom the address it was paid to was given to.
    public let paidTo: PaidShieldedAddress
    /// What was paid, in credits.
    public let credits: UInt64
    /// The height the scan had reached when it found the payment. The payment
    /// is in that block or an earlier one: not the height it was made at.
    public let seenAtHeight: UInt64
    /// When the wallet first saw the payment; nil when it does not know, as
    /// for what a restored wallet's first scan finds.
    public let firstSeen: Date?
    /// Whether the scan saw it spent.
    public let isSpent: Bool
    /// Whether it cannot be spent on its own: a shielded transfer of it alone
    /// would cost at least what it holds.
    public let needsOthersToSpend: Bool

    public init(
        noteCommitment: Data,
        paidTo: PaidShieldedAddress,
        credits: UInt64,
        seenAtHeight: UInt64,
        firstSeen: Date?,
        isSpent: Bool,
        needsOthersToSpend: Bool
    ) {
        self.noteCommitment = noteCommitment
        self.paidTo = paidTo
        self.credits = credits
        self.seenAtHeight = seenAtHeight
        self.firstSeen = firstSeen
        self.isSpent = isSpent
        self.needsOthersToSpend = needsOthersToSpend
    }

    init(ffi: ReceivedShieldedPaymentFFI) throws {
        let paidTo: PaidShieldedAddress
        switch ffi.paid_to {
        case PAID_SHIELDED_ADDRESS_FFI_OTHER: paidTo = .other
        case PAID_SHIELDED_ADDRESS_FFI_OF_CONTACT:
            paidTo = .ofContact(withUnsafeBytes(of: ffi.contact_id) { Data($0) })
        case PAID_SHIELDED_ADDRESS_FFI_OF_UNKNOWN_CONTACT: paidTo = .ofUnknownContact
        default:
            throw PlatformWalletError.deserialization("Unknown paid shielded address")
        }
        self.init(
            noteCommitment: withUnsafeBytes(of: ffi.note_commitment) { Data($0) },
            paidTo: paidTo,
            credits: ffi.credits,
            seenAtHeight: ffi.seen_at_height,
            firstSeen: ffi.first_seen_ms == 0
                ? nil : Date(timeIntervalSince1970: Double(ffi.first_seen_ms) / 1_000),
            isSpent: ffi.is_spent,
            needsOthersToSpend: ffi.needs_others_to_spend)
    }
}

/// The shielded payments an identity received.
public struct ReceivedShieldedPayments: Sendable, Equatable {
    /// Whether the account was scanned or restored. Until it was, an empty
    /// list does not mean that nothing was received.
    public let isEstablished: Bool
    /// Whether the seed proved in this session that the account is the
    /// identity's (`prepareShieldedIdentityAddress`). Until it did, only the
    /// payments to a known contact's address are listed.
    public let isAccountProved: Bool
    /// Whether the wallet can name the contact of every payment it found to an
    /// address given to one. While it cannot, a contact may have paid more than
    /// the payments listed as theirs: the others are listed as
    /// `ofUnknownContact`, and left out while the account is not proved. So do
    /// not say then that a contact paid nothing.
    public let isEveryContactKnown: Bool
    /// The fee, in credits, of a shielded transfer that spends one payment:
    /// what `needsOthersToSpend` compares with.
    public let loneTransferFee: UInt64
    /// What a shielded transfer of all the account can send now would deliver,
    /// in credits, its fee taken: 0 when the fee takes all of it, when pending
    /// spends hold the notes, and while the account is not proved. Plan the
    /// transfer (`shieldedPlanSpend`) for the exact amount and fee to confirm.
    ///
    /// Priced, as `loneTransferFee` is, at the protocol version the SDK builds
    /// at. While the network is verified to run another one (a pinned SDK, or a
    /// network newer than this SDK), a plan or a spend of it is refused with
    /// nothing sent.
    public let movableCredits: UInt64
    /// The credits of the listed payments to an address given to a contact
    /// that are not spent.
    public let unspentFromContacts: UInt64
    /// The payments, the one found last in the note tree first.
    public let payments: [ReceivedShieldedPayment]

    public init(
        isEstablished: Bool,
        isAccountProved: Bool,
        isEveryContactKnown: Bool,
        loneTransferFee: UInt64,
        movableCredits: UInt64,
        unspentFromContacts: UInt64,
        payments: [ReceivedShieldedPayment]
    ) {
        self.isEstablished = isEstablished
        self.isAccountProved = isAccountProved
        self.isEveryContactKnown = isEveryContactKnown
        self.loneTransferFee = loneTransferFee
        self.movableCredits = movableCredits
        self.unspentFromContacts = unspentFromContacts
        self.payments = payments
    }

    init(ffi: ReceivedShieldedPaymentsFFI) throws {
        self.init(
            isEstablished: ffi.is_established,
            isAccountProved: ffi.is_account_proved,
            isEveryContactKnown: ffi.is_every_contact_known,
            loneTransferFee: ffi.lone_transfer_fee,
            movableCredits: ffi.movable_credits,
            unspentFromContacts: ffi.unspent_from_contacts,
            payments: try UnsafeBufferPointer(start: ffi.payments, count: Int(ffi.count))
                .map(ReceivedShieldedPayment.init(ffi:)))
    }
}

extension PlatformWalletManager {
    /// The shielded payments the wallet identity `identityId` received in its
    /// own account, spent ones included, each with the contact whose address
    /// was paid. Reads local state only.
    ///
    /// The contact is whom the address was given to, not who paid. After an
    /// app start the wallet knows the address of the newest request to each
    /// contact, and those of earlier requests through a key exchange once
    /// `ManagedPlatformWallet.syncKeyExchangeContactRequests` has run.
    ///
    /// Throws as `shieldedIdentityBalance` does: `shieldedBalanceBusy` says to
    /// keep what was read last and read again later, `identityNotFound` that
    /// the wallet holds no such identity, and any other error is a failure to
    /// show.
    public func receivedShieldedPayments(
        walletId: Data, identityId: Data
    ) async throws -> ReceivedShieldedPayments {
        try ensureConfigured()
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be exactly 32 bytes")
        }
        return try await withAdmittedNativeOperation("receivedShieldedPayments") { handle in
            var out = ReceivedShieldedPaymentsFFI()
            defer { platform_wallet_received_shielded_payments_free(&out) }
            try walletId.withUnsafeBytes { wallet in
                try identityId.withUnsafeBytes { identity in
                    try platform_wallet_manager_received_shielded_payments(
                        handle,
                        wallet.baseAddress?.assumingMemoryBound(to: UInt8.self),
                        identity.baseAddress?.assumingMemoryBound(to: UInt8.self),
                        &out
                    ).check()
                }
            }
            return try ReceivedShieldedPayments(ffi: out)
        }
    }
}
