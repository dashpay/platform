package org.dashfoundation.dashsdk.identity

/**
 * Rich registration rows tied to the identity HD slot that produced them.
 *
 * The row wire format deliberately contains only consensus key metadata; the
 * derivation index is host-side provenance that travels beside the rows. An
 * asset-lock resume does not trust it: Rust checks the rows themselves
 * against the keys the wallet derives at the tracked lock's slot
 * (`IdentityRegistration.resumeWithExistingAssetLock`).
 */
class RegistrationKeySet(
    val identityIndex: Int,
    rows: List<IdentityPubkey>,
) {
    val rows: List<IdentityPubkey> = rows.toList()

    init {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(rows.isNotEmpty()) { "registration key rows must not be empty" }
    }
}

/**
 * What the registration rows add after a new identity's own keys: the
 * optional classical DashPay ENCRYPTION + DECRYPTION pair. The identity's own
 * keys (how many, each key's type, purpose and security level, and any
 * contract bounds) are Rust's, decided from the network's protocol version
 * ([IdentityRegistration.newIdentityKeys]); their rows are registered as they
 * come and nothing here stamps or counts them.
 *
 * A lower-level helper for a host that adds the pair to a key set of its own:
 * a new identity the wallet provisions ([IdentityRegistration.provisionNewIdentity])
 * gets the pair from Rust, already in its rows, and needs nothing here.
 *
 * The pair is for networks without the key exchange contract (below protocol
 * version 16). Where the network has it, Rust's own keys already include the
 * two keys for key exchanges, bound to that contract's `keyExchange` type,
 * and Rust refuses a registration that carries the pair
 * (`NewIdentityClassicalDashPayKeys`). Whether a network takes the pair is
 * Rust's answer, not something these rows decide.
 *
 * The DashPay pair, mirroring the iOS reference
 * (`IdentityRegistrationKeys.makeDashpayKeyPair` in SwiftExampleApp):
 *
 * | keyId        | keyType         | purpose    | securityLevel | bounds                   |
 * |--------------|-----------------|------------|---------------|--------------------------|
 * | own keys     | Rust's          | Rust's     | Rust's        | Rust's                   |
 * | count        | ECDSA_SECP256K1 | ENCRYPTION | MEDIUM        | DashPay / contactRequest |
 * | count + 1    | ECDSA_SECP256K1 | DECRYPTION | MEDIUM        | DashPay / contactRequest |
 *
 * Bound to DashPay's `contactRequest` document type, the pair lets the new
 * identity send and receive contact requests: without an enabled ECDSA
 * ENCRYPTION key the Add Contact flow rejects the identity
 * (`select_own_encryption_key`). The pair's keys are derived on the ECDSA
 * identity path at their key ids ([DASHPAY_KEY_TYPE] at
 * `(identityIndex, keyId)`).
 */
object RegistrationKeys {

    /** The number of keys in the DashPay pair: one ENCRYPTION key, one DECRYPTION key. */
    const val DASHPAY_KEY_COUNT: Int = 2

    /** The key type of both DashPay keys. */
    val DASHPAY_KEY_TYPE: KeyType = KeyType.ECDSA_SECP256K1

    /** Immutable backing bytes for [DASHPAY_CONTRACT_ID] — never handed out directly. */
    private val DASHPAY_CONTRACT_ID_BYTES: ByteArray = byteArrayOf(
        162.toByte(), 161.toByte(), 180.toByte(), 172.toByte(), 111, 239.toByte(), 34, 234.toByte(),
        42, 26, 104, 232.toByte(), 18, 54, 68, 179.toByte(),
        87, 135.toByte(), 95, 107, 65, 44, 24, 16,
        146.toByte(), 129.toByte(), 193.toByte(), 70, 231.toByte(), 178.toByte(), 113, 188.toByte(),
    )

    /**
     * DashPay data-contract id (32 bytes) — source of truth
     * `packages/dashpay-contract/src/lib.rs::ID_BYTES`. Mirrored here so the
     * contract-bounds payload for the ENCRYPTION / DECRYPTION keys can be built
     * without a contract fetch; pinned against the Rust constant by the
     * cross-language golden fixture in the tests. Network-agnostic.
     *
     * Returns a fresh copy on every access — the id is process-global, so
     * handing out the backing array would let a stray write corrupt every
     * DashPay-bound key thereafter.
     */
    val DASHPAY_CONTRACT_ID: ByteArray
        get() = DASHPAY_CONTRACT_ID_BYTES.copyOf()

    /**
     * The DashPay document type the ENCRYPTION / DECRYPTION keys are bound to —
     * the only one in the contract that declares
     * `requiresIdentityEncryptionBoundedKey`.
     */
    const val DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE: String = "contactRequest"

    /**
     * The key id the DashPay pair starts at after [ownRows], the rows of the
     * new identity's own keys: their count. Rust numbers those keys from 0 in
     * key id order, so the next free id is their count, whatever set the
     * network's protocol version gave (iOS
     * `IdentityRegistrationKeys.dashpayFirstKeyId(after:)`).
     */
    fun dashPayFirstKeyId(ownRows: List<IdentityPubkey>): Int = ownRows.size

    /**
     * The registration rows: [ownRows] (the new identity's own keys, from
     * [NewIdentityKeySet.registrationRows]) unchanged, then the DashPay pair
     * when [dashPayPublicKeys] holds its two public keys, ENCRYPTION first,
     * at the key ids from [dashPayFirstKeyId]. An empty [dashPayPublicKeys]
     * registers the own keys only. No private material is touched here.
     *
     * @throws IllegalArgumentException when [ownRows] is empty,
     *   [dashPayPublicKeys] holds neither none nor [DASHPAY_KEY_COUNT] keys,
     *   or an own key already uses one of the pair's key ids.
     */
    fun buildRegistrationRows(
        ownRows: List<IdentityPubkey>,
        dashPayPublicKeys: List<ByteArray> = emptyList(),
    ): List<IdentityPubkey> {
        require(ownRows.isNotEmpty()) { "a new identity registers at least one key of its own" }
        require(dashPayPublicKeys.isEmpty() || dashPayPublicKeys.size == DASHPAY_KEY_COUNT) {
            "expected 0 or $DASHPAY_KEY_COUNT DashPay public keys, got ${dashPayPublicKeys.size}"
        }
        if (dashPayPublicKeys.isEmpty()) return ownRows.toList()
        val firstKeyId = dashPayFirstKeyId(ownRows)
        val pairKeyIds = firstKeyId until firstKeyId + DASHPAY_KEY_COUNT
        require(ownRows.none { it.keyId in pairKeyIds }) {
            "the new identity's own keys already use key id $firstKeyId or ${firstKeyId + 1}"
        }
        return ownRows + listOf(
            dashPayRow(firstKeyId, KeyPurpose.ENCRYPTION, dashPayPublicKeys[0]),
            dashPayRow(firstKeyId + 1, KeyPurpose.DECRYPTION, dashPayPublicKeys[1]),
        )
    }

    /** One DashPay key's row, bound to the contact-request document type. */
    private fun dashPayRow(keyId: Int, purpose: KeyPurpose, publicKey: ByteArray): IdentityPubkey =
        IdentityPubkey(
            keyId = keyId,
            keyType = DASHPAY_KEY_TYPE,
            purpose = purpose,
            securityLevel = SecurityLevel.MEDIUM,
            pubkeyBytes = publicKey.copyOf(),
            contractBounds = ContractBounds.SingleContractDocumentType(
                // The accessor already returns a fresh copy the bounds object owns.
                contractId = DASHPAY_CONTRACT_ID,
                documentTypeName = DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE,
            ),
        )
}
