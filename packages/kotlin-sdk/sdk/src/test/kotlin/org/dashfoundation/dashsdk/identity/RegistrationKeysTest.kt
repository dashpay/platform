package org.dashfoundation.dashsdk.identity

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RegistrationKeysTest {

    /** Deterministic fixture pubkey for slot [keyId]: 33 bytes of `keyId + 2`. */
    private fun fixturePubkey(keyId: Int): ByteArray = ByteArray(33) { (keyId + 2).toByte() }

    /**
     * The classical answer Rust gives before protocol version 16, as rows:
     * 0 AUTH MASTER, 1 AUTH CRITICAL, 2 AUTH HIGH, 3 TRANSFER CRITICAL, all
     * secp256k1. A fixture of Rust's answer, not a table the SDK keeps.
     */
    private fun classicalAnswer(): List<IdentityPubkey> = listOf(
        KeyPurpose.AUTHENTICATION to SecurityLevel.MASTER,
        KeyPurpose.AUTHENTICATION to SecurityLevel.CRITICAL,
        KeyPurpose.AUTHENTICATION to SecurityLevel.HIGH,
        KeyPurpose.TRANSFER to SecurityLevel.CRITICAL,
    ).mapIndexed { keyId, (purpose, securityLevel) ->
        IdentityPubkey(
            keyId = keyId,
            keyType = KeyType.ECDSA_SECP256K1,
            purpose = purpose,
            securityLevel = securityLevel,
            pubkeyBytes = fixturePubkey(keyId),
        )
    }

    /**
     * Rust's answer from protocol version 16: [count] ML_DSA_65 keys with
     * 1,952-byte public keys. The roles are arbitrary on purpose: whatever
     * Rust gives is registered as it is.
     */
    private fun postQuantumAnswer(count: Int): List<IdentityPubkey> = (0 until count).map { keyId ->
        IdentityPubkey(
            keyId = keyId,
            keyType = KeyType.ML_DSA_65,
            purpose = if (keyId == 3) KeyPurpose.TRANSFER else KeyPurpose.AUTHENTICATION,
            securityLevel = SecurityLevel.entries[keyId % SecurityLevel.entries.size],
            pubkeyBytes = ByteArray(1952) { keyId.toByte() },
        )
    }

    @Test
    fun `should register the own rows unchanged without a DashPay pair`() {
        val own = postQuantumAnswer(4)
        assertEquals(own, RegistrationKeys.buildRegistrationRows(own))
        val classical = classicalAnswer()
        assertEquals(classical, RegistrationKeys.buildRegistrationRows(classical, emptyList()))
    }

    @Test
    fun `should register version 16's six keys with their bounds unchanged and add nothing`() {
        val keyExchange = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x4B }, "keyExchange")
        val own = listOf(
            Triple(KeyType.ML_DSA_65_ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.MASTER) to null,
            Triple(KeyType.ML_DSA_44, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH) to null,
            Triple(KeyType.ML_DSA_65, KeyPurpose.AUTHENTICATION, SecurityLevel.CRITICAL) to null,
            Triple(KeyType.ML_DSA_65, KeyPurpose.TRANSFER, SecurityLevel.CRITICAL) to null,
            Triple(KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, SecurityLevel.MEDIUM) to keyExchange,
            Triple(KeyType.ML_DSA_65_ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH) to keyExchange,
        ).mapIndexed { keyId, (role, bounds) ->
            IdentityPubkey(
                keyId = keyId,
                keyType = role.first,
                purpose = role.second,
                securityLevel = role.third,
                pubkeyBytes = ByteArray(64) { keyId.toByte() },
                contractBounds = bounds,
            )
        }
        val rows = RegistrationKeys.buildRegistrationRows(own)
        assertEquals(own, rows)
    }

    @Test
    fun `should place the DashPay pair at the key ids after the own keys`() {
        for (ownCount in listOf(1, 4, 5)) {
            val own = postQuantumAnswer(ownCount)
            val rows = RegistrationKeys.buildRegistrationRows(
                own,
                listOf(fixturePubkey(40), fixturePubkey(41)),
            )
            assertEquals(ownCount, RegistrationKeys.dashPayFirstKeyId(own))
            assertEquals(ownCount + RegistrationKeys.DASHPAY_KEY_COUNT, rows.size)
            // The own rows come first, exactly as Rust gave them.
            assertEquals(own, rows.take(ownCount))

            val enc = rows[ownCount]
            val dec = rows[ownCount + 1]
            assertEquals(ownCount, enc.keyId)
            assertEquals(ownCount + 1, dec.keyId)
            assertEquals(KeyPurpose.ENCRYPTION, enc.purpose)
            assertEquals(KeyPurpose.DECRYPTION, dec.purpose)
            assertArrayEquals(fixturePubkey(40), enc.pubkeyBytes)
            assertArrayEquals(fixturePubkey(41), dec.pubkeyBytes)
            for (row in listOf(enc, dec)) {
                assertEquals(KeyType.ECDSA_SECP256K1, row.keyType)
                assertEquals(RegistrationKeys.DASHPAY_KEY_TYPE, row.keyType)
                assertEquals(SecurityLevel.MEDIUM, row.securityLevel)
                assertEquals(false, row.readOnly)
                val bounds = row.contractBounds
                assertTrue(bounds is ContractBounds.SingleContractDocumentType)
                bounds as ContractBounds.SingleContractDocumentType
                assertArrayEquals(RegistrationKeys.DASHPAY_CONTRACT_ID, bounds.contractId)
                assertEquals(
                    RegistrationKeys.DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE,
                    bounds.documentTypeName,
                )
            }
            // The own keys stay unbounded.
            (0 until ownCount).forEach { assertNull(rows[it].contractBounds) }
        }
    }

    @Test
    fun `should refuse a DashPay pair of the wrong size`() {
        val failure = runCatching {
            RegistrationKeys.buildRegistrationRows(classicalAnswer(), listOf(fixturePubkey(4)))
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
    }

    @Test
    fun `should refuse an empty own key set`() {
        val failure = runCatching {
            RegistrationKeys.buildRegistrationRows(emptyList(), listOf(fixturePubkey(0), fixturePubkey(1)))
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
    }

    @Test
    fun `should refuse own keys that already use a DashPay key id`() {
        // Two own keys numbered 0 and 2: the pair would start at 2.
        val own = listOf(classicalAnswer()[0], classicalAnswer()[2])
        val failure = runCatching {
            RegistrationKeys.buildRegistrationRows(own, listOf(fixturePubkey(4), fixturePubkey(5)))
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
    }

    /**
     * Cross-language wire pin: the Kotlin encoder must produce exactly the
     * checked-in golden bytes. A byte-identical Rust test
     * (`pubkey_rows::tests::golden_fixture_decodes_to_the_dashpay_policy`)
     * decodes the SAME file and asserts the DashPay-bound rows carry
     * `dashpay_contract::ID_BYTES`, so this catches byte-order / field-order
     * skew that two independently-passing tests would miss — and pins the
     * mirrored DashPay contract id to the real Rust constant transitively.
     */
    @Test
    fun `encoder output matches the cross-language golden fixture`() {
        val golden = javaClass.getResourceAsStream("/golden/registration_pubkeys_v2.bin")
            .use { requireNotNull(it) { "golden fixture resource missing" }.readBytes() }

        // The classical answer plus the DashPay pair at key ids 4 and 5: the
        // six rows the fixture was recorded from.
        val rows = RegistrationKeys.buildRegistrationRows(
            classicalAnswer(),
            listOf(fixturePubkey(4), fixturePubkey(5)),
        )
        val encoded = IdentityPubkeyCodec.encode(rows)

        assertArrayEquals(
            "Kotlin encoder drifted from the checked-in golden fixture — the Rust " +
                "parser will misread the registration blob (wire-format skew)",
            golden,
            encoded,
        )
    }

    /**
     * Kind 3 (ContractGroup) rides the wire as the kind byte plus the 32-byte
     * contract group id, with no document type before the limits flags: the layout
     * `pubkey_rows::parse_pubkey_rows` reads
     * (`pubkey_rows::tests::round_trips_contract_group_bounds_kind`).
     */
    @Test
    fun `should encode contract group bounds as kind 3 with the id and no document type`() {
        val contractGroupId = ByteArray(32) { (it + 0x40).toByte() }
        val pubkey = fixturePubkey(7)
        val encoded = IdentityPubkeyCodec.encode(
            listOf(
                IdentityPubkey(
                    keyId = 7,
                    keyType = KeyType.ECDSA_SECP256K1,
                    purpose = KeyPurpose.AUTHENTICATION,
                    securityLevel = SecurityLevel.HIGH,
                    pubkeyBytes = pubkey,
                    contractBounds = ContractBounds.ContractGroup(contractGroupId),
                ),
            ),
        )

        val expected = byteArrayOf(
            0, 0, 0, 1, // rowCount
            0, 0, 0, 7, // keyId
            0, // keyType ECDSA_SECP256K1
            0, // purpose AUTHENTICATION
            2, // securityLevel HIGH
            0, // readOnly
            3, // contractBoundsKind ContractGroup
            0, 33, // pubkeyLen
        ) + pubkey + contractGroupId + byteArrayOf(
            0, // limitsFlags: no budget, no expiry
        )
        assertArrayEquals(expected, encoded)
        // Only the limits flags follow the id: no docTypeLen, no docType.
        assertEquals(4 + 4 + 5 + 2 + 33 + 32 + 1, encoded.size)
    }

    @Test
    fun `should keep the contract bounds kind bytes of the other variants`() {
        val id = ByteArray(32) { 9 }
        assertEquals(0, IdentityPubkeyCodec.contractBoundsKind(null))
        assertEquals(1, IdentityPubkeyCodec.contractBoundsKind(ContractBounds.SingleContract(id)))
        assertEquals(
            2,
            IdentityPubkeyCodec.contractBoundsKind(
                ContractBounds.SingleContractDocumentType(id, "contactRequest"),
            ),
        )
        assertEquals(3, IdentityPubkeyCodec.contractBoundsKind(ContractBounds.ContractGroup(id)))
    }

    @Test
    fun `should require a 32 byte contract group id and compare by content`() {
        val failure = runCatching { ContractBounds.ContractGroup(ByteArray(31)) }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)

        val a: ContractBounds = ContractBounds.ContractGroup(ByteArray(32) { 5 })
        val b: ContractBounds = ContractBounds.ContractGroup(ByteArray(32) { 5 })
        assertEquals(a, b)
        assertEquals(a.hashCode(), b.hashCode())
        // Same id, different variant: a group bound is not a contract bound.
        val single: ContractBounds = ContractBounds.SingleContract(ByteArray(32) { 5 })
        assertNotEquals(single, a)
    }
}
