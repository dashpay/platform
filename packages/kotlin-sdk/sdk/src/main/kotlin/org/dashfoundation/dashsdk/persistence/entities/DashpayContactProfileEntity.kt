package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.ForeignKey
import androidx.room.Index
import java.util.Date

/**
 * Port of `PersistentDashpayContactProfile.swift` — one cached DashPay
 * **contact** profile, a mirror of one entry in the Rust-side
 * `contact_profiles` map on a `ManagedIdentity`, one row per
 * `(network, owner, contact)` triple.
 *
 * Distinct from [DashpayProfileEntity], which is the owner's *own*
 * profile: this row is a *contact's* public profile, cached so the
 * requests / contacts UI can show a display name + avatar without
 * re-fetching on every launch. It holds **only the public profile
 * fields** parsed from the on-chain `profile` document; it must never
 * receive anything derived from the encrypted `contactInfo` path.
 *
 * Populated by the platform-wallet persister callback whenever an
 * `IdentityEntry.contact_profiles` entry rides on the FFI changeset. A
 * present profile (`is_present == true`) upserts this row; a
 * confirmed-absent entry (`is_present == false`) DELETEs it, so a
 * contact who removed their on-chain profile can't leave a stale
 * name/avatar behind. Read back at load to rebuild the Rust
 * `contact_profiles` map so the cache survives relaunch.
 *
 * [ownerIdentityId] materializes the NON-optional `owner` relationship
 * with CASCADE (Swift `PersistentIdentity.contactProfiles` declares
 * `.cascade`).
 */
@Entity(
    tableName = "dashpay_contact_profiles",
    primaryKeys = ["networkRaw", "ownerIdentityId", "contactIdentityId"],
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
data class DashpayContactProfileEntity(
    /** `Network.rawValue`; Swift `UInt32` → [Int]. */
    val networkRaw: Int,
    /** Owning (wallet-managed) identity's 32-byte id. */
    val ownerIdentityId: ByteArray,
    /** The contact's 32-byte identity id — the `contact_profiles` map key. */
    val contactIdentityId: ByteArray,
    /** `displayName` field on the contact's `profile` document. */
    val displayName: String? = null,
    /** `publicMessage` field on the contact's `profile` document. */
    val publicMessage: String? = null,
    /** Reserved forwards-compat slot (not in the v3 contract). */
    val bio: String? = null,
    /**
     * `avatarUrl` field — URL the consumer fetches + caches locally; the
     * binary asset itself is never persisted. Untrusted public data: the
     * Rust side caches and restores it only when it is a bounded
     * `https://` URL.
     */
    val avatarUrl: String? = null,
    /** 32-byte hash of the avatar binary. */
    val avatarHash: ByteArray? = null,
    /** 8-byte perceptual hash. */
    val avatarFingerprint: ByteArray? = null,
    /**
     * Wall-clock ms of the last check on the Rust side
     * (`ContactProfileEntry.checked_at_ms`). Restored into Rust, where the
     * sweep skips the contact until a refresh window has passed since it.
     * A change of it alone does not trigger a store, but a later snapshot
     * carries it. Round-tripped verbatim. Swift `UInt64` → [Long].
     */
    val checkedAtMs: Long,
    /**
     * Published `corePaymentAddress` in storage form: a 0x00 (P2PKH) or
     * 0x01 (P2SH) type byte, then the 20-byte HASH160. Null when the
     * profile publishes none. Swift keeps the three addresses in the
     * `PersistentDashpayPaymentAddresses` sidecar to leave its released
     * SwiftData schema alone; Room migrates in place, so they ride this row
     * and commit with the rest of the profile.
     */
    val corePaymentAddress: ByteArray? = null,
    /**
     * The published Platform address in storage form: a type byte and its
     * hash, 21 bytes for a P2PKH or P2SH address and 33 for a post-quantum
     * one (the one kept when the profile publishes both). Null when none.
     */
    val platformPaymentAddress: ByteArray? = null,
    /** Published `shieldedAddress`, the raw 43-byte Orchard address; null when none. */
    val shieldedAddress: ByteArray? = null,
    val createdAt: Date = Date(),
    val lastUpdated: Date = Date(),
)
