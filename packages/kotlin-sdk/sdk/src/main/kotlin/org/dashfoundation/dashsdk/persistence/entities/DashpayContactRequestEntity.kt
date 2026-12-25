package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.ColumnInfo
import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import java.util.Date

/**
 * Port of `PersistentDashpayContactRequest.swift` — one directional
 * DashPay `contactRequest` document, one row per
 * `(network, owner, contact, isOutgoing)` quad.
 *
 * Swift `#Unique([\.networkRaw, \.ownerIdentityId, \.contactIdentityId,
 * \.isOutgoing])` → composite primary key.
 *
 * [ownerIdentityId] doubles as the FK materialization of the NON-optional
 * `owner` relationship (Swift keeps it equal to `owner.identityId` by
 * construction) with CASCADE (Swift `PersistentIdentity.contactRequests`
 * declares `.cascade`).
 */
@Entity(
    tableName = "dashpay_contact_requests",
    primaryKeys = ["networkRaw", "ownerIdentityId", "contactIdentityId", "isOutgoing"],
    indices = [Index(value = ["ownerIdentityId"])],
    foreignKeys = [
        ForeignKey(
            entity = IdentityEntity::class,
            parentColumns = ["identityId"],
            childColumns = ["ownerIdentityId"],
            onDelete = ForeignKey.CASCADE,
        ),
    ],
)
data class DashpayContactRequestEntity(
    /** `Network.rawValue`; Swift `UInt32` → [Int]. */
    val networkRaw: Int,
    /** Owning (wallet-managed) identity's 32-byte id. */
    val ownerIdentityId: ByteArray,
    /** Other party's 32-byte identity id (recipient if outgoing, sender if incoming). */
    val contactIdentityId: ByteArray,
    /** true ⇒ owner sent this request; false ⇒ owner received it. */
    val isOutgoing: Boolean,
    /** `ContactRequest::sender_key_index`; Swift `UInt32` → [Int]. */
    val senderKeyIndex: Int,
    /** `ContactRequest::recipient_key_index`; Swift `UInt32` → [Int]. */
    val recipientKeyIndex: Int,
    /** `ContactRequest::account_reference`; Swift `UInt32` → [Int]. */
    val accountReference: Int,
    /**
     * ECDH-sealed key bytes, an opaque passthrough. Empty for a request
     * through a key exchange, which carries none ([cameThroughKeyExchange]).
     */
    val encryptedPublicKey: ByteArray,
    val encryptedAccountLabel: ByteArray? = null,
    val autoAcceptProof: ByteArray? = null,
    /** Core block height the request landed at; Swift `UInt32` → [Int]. */
    val coreHeightCreatedAt: Int,
    /** Document `created_at` in Unix millis; Swift `UInt64` → [Long]. */
    val createdAtMillis: Long,
    /**
     * Whether the established relationship's payment channel is
     * permanently broken (disables "Send Dash" in the UI). Only stamped
     * on established rows; always false while pending. Swift
     * `paymentChannelBroken`.
     */
    @ColumnInfo(defaultValue = "0")
    val paymentChannelBroken: Boolean = false,
    /** Owner-private alias for the contact (contactInfo). Swift `contactAlias`. */
    val contactAlias: String? = null,
    /** Owner-private note (contactInfo). Swift `contactNote`. */
    val contactNote: String? = null,
    /** `contactInfo.displayHidden`. Swift `contactHidden`. */
    @ColumnInfo(defaultValue = "0")
    val contactHidden: Boolean = false,
    /**
     * The contact's decrypted DIP-15 account label — direction-specific
     * (incoming established row only). Swift `contactAccountLabel`.
     */
    val contactAccountLabel: String? = null,
    /**
     * DIP-15 accepted-account acceptances, big-endian `u32`s packed 4
     * bytes each (see `encodeAcceptedAccounts`). Null when empty. Swift
     * `contactAcceptedAccounts` (`[UInt32]`).
     */
    val contactAcceptedAccounts: ByteArray? = null,
    /**
     * `EstablishedContact::external_account_reference` — the incoming
     * `accountReference` the registered outbound (sending) account was
     * built from; null when no account is known to be built for the
     * current reference. Relationship-level (both established rows), null
     * on pending rows. Restoring it is what stops native from tearing the
     * outbound account down and rebuilding it on every cold start
     * (dashpay/platform#4302).
     */
    val externalAccountReference: Int? = null,
    val createdAt: Date = Date(),
    val lastUpdated: Date = Date(),
) {
    /**
     * Whether this request went through a key exchange
     * (`privateContactRequestV2`, protocol version 16) rather than as one of
     * DashPay's older types. It gives no Core address to pay its sender at.
     *
     * Not final: this repeats Rust's test
     * (`ContactRequest::came_through_key_exchange`: no Core height and no
     * sealed key), the only place in Kotlin that does. JNI does not export
     * `contact_request_came_through_key_exchange` yet. Once it does, that
     * export replaces this test.
     * ← Swift `ContactRequest.cameThroughKeyExchange()`.
     */
    val cameThroughKeyExchange: Boolean
        get() = coreHeightCreatedAt == 0 && encryptedPublicKey.isEmpty()
}
