package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import java.util.Date
import org.dashfoundation.dashsdk.identity.ClassicalDashPayKeySet
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityKeyLimitsUpdatePreview
import org.dashfoundation.dashsdk.identity.IdentityKeyPreview
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.IdentityWithdrawal
import org.dashfoundation.dashsdk.identity.KeyExchangeKeySet
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.NewIdentityKey
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.identity.WithdrawalStatus
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The identities area's conversions, both ways, and their refusals by field name. */
class IdentitiesMarshalTest {

    private val contract = "cc".repeat(32)
    private val publicKey = "02" + "ab".repeat(32)

    private fun keyMap(vararg extra: Any?): JavaOnlyMap = JavaOnlyMap.of(
        "keyId", 2.0,
        "keyType", 0.0,
        "purpose", 1.0,
        "securityLevel", 3.0,
        "publicKey", publicKey,
        "readOnly", false,
        *extra,
    )

    private fun refused(expected: String, read: () -> Unit) {
        try {
            read()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    @Test
    fun shouldReadAnIdentityKeyWithItsBoundsAndLimits() {
        val bounds = JavaOnlyMap.of("kind", "singleContractDocumentType", "id", contract, "documentTypeName", "contactRequest")
        val key = IdentitiesMarshal.identityKey(
            IdentityArgs(keyMap("contractBounds", bounds, "totalBudget", "1000", "expiresAt", "1700000000000"), "args.keys[0]"),
        )
        assertEquals(2, key.keyId)
        assertEquals(KeyType.ECDSA_SECP256K1, key.keyType)
        assertEquals(KeyPurpose.ENCRYPTION, key.purpose)
        assertEquals(SecurityLevel.MEDIUM, key.securityLevel)
        assertEquals(publicKey, Marshal.hex(key.pubkeyBytes))
        assertFalse(key.readOnly)
        assertEquals(
            ContractBounds.SingleContractDocumentType(Marshal.bytes(contract, "id"), "contactRequest"),
            key.contractBounds,
        )
        assertEquals(1000L, key.totalBudget)
        assertEquals(1_700_000_000_000L, key.expiresAt)
        // The Kotlin SDK takes a signed Long: a larger budget is refused by name.
        refused("k.totalBudget does not fit the Kotlin SDK's 64-bit signed Long") {
            IdentitiesMarshal.identityKey(IdentityArgs(keyMap("totalBudget", "18446744073709551615"), "k"))
        }
    }

    @Test
    fun shouldReadEveryKindOfBoundsAndNone() {
        val single = IdentitiesMarshal.identityKey(IdentityArgs(keyMap("contractBounds", JavaOnlyMap.of("kind", "singleContract", "id", contract)), "k"))
        assertTrue(single.contractBounds is ContractBounds.SingleContract)
        val group = IdentitiesMarshal.identityKey(IdentityArgs(keyMap("contractBounds", JavaOnlyMap.of("kind", "contractGroup", "id", contract)), "k"))
        assertTrue(group.contractBounds is ContractBounds.ContractGroup)
        val none = IdentitiesMarshal.identityKey(IdentityArgs(keyMap("contractBounds", null), "k"))
        assertNull(none.contractBounds)
    }

    @Test
    fun shouldReadAnAbsentListOfKeyIdsAsNoneAndRefuseABadOne() {
        fun ids(vararg fields: Any?) = IdentityArgs(JavaOnlyMap.of(*fields), "args").optCounts("externalKeyIds")
        assertEquals(emptyList<Int>(), ids())
        assertEquals(emptyList<Int>(), ids("externalKeyIds", null))
        assertEquals(listOf(4, 5), ids("externalKeyIds", JavaOnlyArray.of(4.0, 5.0)))
        refused("args.externalKeyIds must be an array") { ids("externalKeyIds", "4") }
        refused("args.externalKeyIds[0] must be a number") { ids("externalKeyIds", JavaOnlyArray.of("4")) }
    }

    @Test
    fun shouldRefuseBadKeyFieldsByName() {
        refused("k.keyType is not a key type the Kotlin SDK knows") {
            IdentitiesMarshal.identityKey(IdentityArgs(keyMap().apply { putDouble("keyType", 99.0) }, "k"))
        }
        refused("k.readOnly must be a boolean") {
            IdentitiesMarshal.identityKey(IdentityArgs(keyMap().apply { putString("readOnly", "no") }, "k"))
        }
        refused("k.contractBounds.kind must be singleContract, singleContractDocumentType or contractGroup") {
            IdentitiesMarshal.identityKey(IdentityArgs(keyMap("contractBounds", JavaOnlyMap.of("kind", "x", "id", contract)), "k"))
        }
        refused("k.publicKey is not hex") {
            IdentitiesMarshal.identityKey(IdentityArgs(keyMap().apply { putString("publicKey", "zz") }, "k"))
        }
        refused("args.keys[1] must be an object") {
            IdentitiesMarshal.identityKeys(JavaOnlyArray.of(keyMap(), "not an object"), "args.keys")
        }
    }

    @Test
    fun shouldReadAddressAmountsAsFundingInputs() {
        val rows = IdentitiesMarshal.fundingInputs(
            JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", "11".repeat(20), "credits", "5000")),
            "inputs",
        )
        assertEquals(1, rows.size)
        assertEquals(0, rows[0].addressType)
        assertArrayEquals(Marshal.bytes("11".repeat(20), "hash"), rows[0].hash)
        assertEquals(5000L, rows[0].credits)
        refused("inputs[0].hash must be 20 bytes, got 2") {
            IdentitiesMarshal.fundingInputs(
                JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", "1111", "credits", "1")),
                "inputs",
            )
        }
        refused("inputs is missing") { IdentitiesMarshal.fundingInputs(null, "inputs") }
    }

    @Test
    fun shouldGiveBackAPreviewItReturned() {
        val preview = IdentityKeyLimitsUpdatePreview(
            identityId = ByteArray(32) { 0xbb.toByte() },
            keyId = 2,
            signingKeyId = 0,
            currentTotalBudget = null,
            currentExpiresAt = 1_700_000_000_000uL,
            newTotalBudget = ULong.MAX_VALUE,
            newExpiresAt = null,
        )
        val shape = IdentitiesMarshal.keyLimitsPreview(preview)
        assertEquals("18446744073709551615", shape["newTotalBudget"])
        assertNull(shape["currentTotalBudget"])
        val given = JavaOnlyMap()
        for ((key, value) in shape) {
            when (value) {
                null -> given.putNull(key)
                is String -> given.putString(key, value)
                is Number -> given.putDouble(key, value.toDouble())
                else -> fail("unexpected $key")
            }
        }
        val read = IdentitiesMarshal.keyLimitsPreview(IdentityArgs(given, "preview"))
        assertEquals(preview, read)
    }

    @Test
    fun shouldWriteAKeyRowWithDppNumbers() {
        val key = IdentityPubkey(
            keyId = 3,
            keyType = KeyType.ECDSA_HASH160,
            purpose = KeyPurpose.AUTHENTICATION,
            securityLevel = SecurityLevel.HIGH,
            pubkeyBytes = ByteArray(20) { 0x11 },
            contractBounds = ContractBounds.ContractGroup(ByteArray(32) { 0xcc.toByte() }),
            totalBudget = 1000L,
        )
        assertEquals(
            mapOf(
                "keyId" to 3,
                "keyType" to 2,
                "purpose" to 0,
                "securityLevel" to 2,
                "publicKey" to "11".repeat(20),
                "readOnly" to false,
                "contractBounds" to mapOf("kind" to "contractGroup", "id" to contract),
                "totalBudget" to "1000",
                "expiresAt" to null,
            ),
            IdentitiesMarshal.identityKey(key),
        )
    }

    @Test
    fun shouldWriteClassicalDashPayRowsAnIdentityUpdateReadsBackUnchanged() {
        val bounds = ContractBounds.SingleContractDocumentType(Marshal.bytes(contract, "id"), "contactRequest")
        val keys = listOf(KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION).mapIndexed { index, purpose ->
            NewIdentityKey(
                keyId = 6 + index,
                keyType = KeyType.ECDSA_SECP256K1,
                purpose = purpose,
                securityLevel = SecurityLevel.MEDIUM,
                publicKey = Marshal.bytes(publicKey, "publicKey"),
                derivationPath = "m/9'/1'/5'/0'/0'/0'/${6 + index}'",
                privateKey = ByteArray(32) { 0x5a },
                contractBounds = bounds,
            )
        }
        // As the module does: the rows are taken before the set zeroes its private keys.
        val rows = ClassicalDashPayKeySet(keys).use { it.identityUpdateRows().map(IdentitiesMarshal::identityKey) }

        assertTrue(keys.all { key -> key.privateKey.all { it == 0.toByte() } })
        assertEquals(listOf(6, 7), rows.map { it["keyId"] })
        assertEquals(listOf(1, 2), rows.map { it["purpose"] })
        for (row in rows) {
            // The public fields only: no private key and no derivation path crosses the bridge.
            assertEquals(
                setOf(
                    "keyId", "keyType", "purpose", "securityLevel", "publicKey", "readOnly",
                    "contractBounds", "totalBudget", "expiresAt",
                ),
                row.keys,
            )
            assertEquals(
                mapOf("kind" to "singleContractDocumentType", "id" to contract, "documentTypeName" to "contactRequest"),
                row["contractBounds"],
            )
        }

        val given = JavaOnlyArray()
        for (row in rows) {
            val boundsRow = row["contractBounds"] as Map<*, *>
            given.pushMap(
                JavaOnlyMap.of(
                    "keyId", (row["keyId"] as Int).toDouble(),
                    "keyType", (row["keyType"] as Int).toDouble(),
                    "purpose", (row["purpose"] as Int).toDouble(),
                    "securityLevel", (row["securityLevel"] as Int).toDouble(),
                    "publicKey", row["publicKey"],
                    "readOnly", row["readOnly"],
                    "contractBounds", JavaOnlyMap.of(
                        "kind", boundsRow["kind"],
                        "id", boundsRow["id"],
                        "documentTypeName", boundsRow["documentTypeName"],
                    ),
                    "totalBudget", row["totalBudget"],
                    "expiresAt", row["expiresAt"],
                ),
            )
        }
        val read = IdentityArgs(JavaOnlyMap.of("addPublicKeys", given), "args").identityKeys("addPublicKeys")
        assertEquals(rows, read.map(IdentitiesMarshal::identityKey))
    }

    @Test
    fun shouldWriteKeyExchangeRowsWithTheirRolesAndNoPrivateKey() {
        val exchangeContract = "dd".repeat(32)
        val bounds = ContractBounds.SingleContractDocumentType(Marshal.bytes(exchangeContract, "id"), "keyExchange")
        // Each role with its own sizes: the hybrid key an exchange is written to, and the signing key.
        val keys = listOf(
            keyExchangeKey(6, KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, bounds, ByteArray(1233) { 4 }, 112),
            keyExchangeKey(7, KeyType.ECDSA_P384, KeyPurpose.AUTHENTICATION, bounds, ByteArray(49) { 3 }, 48),
        )
        val rows = KeyExchangeKeySet(keys).use { it.identityUpdateRows().map(IdentitiesMarshal::identityKey) }

        assertTrue(keys.all { key -> key.privateKey.all { it == 0.toByte() } })
        assertEquals(listOf(6, 7), rows.map { it["keyId"] })
        assertEquals(listOf(13, 10), rows.map { it["keyType"] })
        assertEquals(listOf(2, 0), rows.map { it["purpose"] })
        assertEquals(listOf("04".repeat(1233), "03".repeat(49)), rows.map { it["publicKey"] })
        for (row in rows) {
            assertEquals(
                setOf(
                    "keyId", "keyType", "purpose", "securityLevel", "publicKey", "readOnly",
                    "contractBounds", "totalBudget", "expiresAt",
                ),
                row.keys,
            )
            assertEquals(
                mapOf(
                    "kind" to "singleContractDocumentType",
                    "id" to exchangeContract,
                    "documentTypeName" to "keyExchange",
                ),
                row["contractBounds"],
            )
            // `updateIdentity` reads the key type back.
            assertEquals(row["keyType"], IdentitiesMarshal.keyType(row["keyType"] as Int, "keyType").ffiValue)
        }
    }

    private fun keyExchangeKey(
        keyId: Int,
        type: KeyType,
        purpose: KeyPurpose,
        bounds: ContractBounds,
        publicKey: ByteArray,
        privateKeySize: Int,
    ) = NewIdentityKey(
        keyId = keyId,
        keyType = type,
        purpose = purpose,
        securityLevel = SecurityLevel.MEDIUM,
        publicKey = publicKey,
        derivationPath = "m/9'/1'/5'/0'/0'/0'/$keyId'",
        privateKey = ByteArray(privateKeySize) { 0x5a },
        contractBounds = bounds,
    )

    @Test
    fun shouldWriteNoClassicalDashPayRowsForAnIdentityThatNeedsNone() {
        val rows = ClassicalDashPayKeySet(emptyList()).use { it.identityUpdateRows().map(IdentitiesMarshal::identityKey) }
        assertEquals(emptyList<Any>(), rows)
    }

    @Test
    fun shouldWriteStoredRowsWithUnsignedQuantities() {
        val identity = IdentityEntity(
            identityId = ByteArray(32) { 0xbb.toByte() },
            balance = -1L,
            revision = 4L,
            dpnsName = "alice",
            createdAt = Date(1_700_000_000_000L),
            lastUpdated = Date(1_700_000_000_001L),
            networkRaw = 1,
            walletId = ByteArray(32) { 0xaa.toByte() },
            identityIndex = 2,
        )
        val row = IdentitiesMarshal.storedIdentity(identity.copy(mainDpnsName = "sold"), ownedMainName = null)
        assertNull(row["mainDpnsName"])
        assertEquals("18446744073709551615", row["balance"])
        assertEquals("4", row["revision"])
        assertEquals("aa".repeat(32), row["walletId"])
        assertEquals("1700000000000", row["createdAt"])
        assertNull(row["lastSyncedAt"])
        assertEquals(13, row.size)

        val key = PublicKeyEntity(
            keyId = -1,
            purpose = "0",
            securityLevel = "0",
            keyType = "0",
            publicKeyData = ByteArray(33) { 0x02 },
            privateKeyKeychainIdentifier = "privkey.02",
            identityId = "base58",
        )
        val keyRow = IdentitiesMarshal.storedIdentityKey(key)
        assertEquals(4_294_967_295.0, keyRow["keyId"])
        assertEquals(true, keyRow["hasPrivateKey"])
        assertNull(keyRow["contractBoundsData"])
        assertEquals(13, keyRow.size)
    }

    @Test
    fun shouldWriteAnUnfinishedLockWithWhatItsActionNames() {
        val txid = ByteArray(32) { it.toByte() }
        val displayed = txid.reversed().joinToString("") { "%02x".format(it) }
        val identityId = ByteArray(32) { 0xbb.toByte() }
        val outPoint = IdentitiesMarshal.builtOutPoint(Args(JavaOnlyMap.of("txid", displayed, "vout", 7.0), "outPoint"))
        assertArrayEquals("the SDK takes the txid in wire order", txid, outPoint.txid)
        assertEquals(7, outPoint.vout)

        fun action(kind: String, index: Int? = null, identity: String? = null) =
            mapOf("kind" to kind, "identityIndex" to index, "identityId" to identity)
        val actions = mapOf(
            UnfinishedAssetLock.Action.RegisterIdentity(3) to action("registerIdentity", 3),
            UnfinishedAssetLock.Action.RegistrationSlotTaken(4) to action("registrationSlotTaken", 4),
            UnfinishedAssetLock.Action.TopUpIdentity(identityId) to action("topUpIdentity", identity = "bb".repeat(32)),
            UnfinishedAssetLock.Action.LoadIdentity(5) to action("loadIdentity", 5),
            UnfinishedAssetLock.Action.AssignRecipient to action("assignRecipient"),
        )
        for ((action, written) in actions) {
            val lock = UnfinishedAssetLock(
                outPoint = outPoint,
                fundingType = TrackedAssetLock.FundingType.IDENTITY_TOP_UP,
                status = TrackedAssetLock.Status.RECOVERED_FROM_CHAIN,
                amountDuffs = 250_000L,
                action = action,
                acknowledged = true,
            )
            assertEquals(
                mapOf(
                    "outPointTxid" to displayed,
                    "outPointVout" to 7.0,
                    "fundingType" to 1,
                    "status" to 5,
                    "amountDuffs" to "250000",
                    "action" to written,
                    "acknowledged" to true,
                ),
                IdentitiesMarshal.unfinishedAssetLock(lock),
            )
        }
    }

    @Test
    fun shouldWriteALockAWithdrawalAndAPreviewKey() {
        val lock = TrackedAssetLock(
            outpointTxid = ByteArray(32) { it.toByte() },
            outpointVout = 1,
            fundingType = TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
            status = TrackedAssetLock.Status.CHAIN_LOCKED,
            registrationIndex = 0,
            instantLockPresent = false,
            chainLockHeight = 900,
            identityRecipient = null,
            identityRecipientUnassigned = true,
        )
        val lockRow = IdentitiesMarshal.trackedAssetLock(lock)
        // The SDK's wire-order txid, in display order: what the resume calls take.
        assertEquals((31 downTo 0).joinToString("") { "%02x".format(it) }, lockRow["outPointTxid"])
        assertEquals(2, lockRow["fundingType"])
        assertEquals(3, lockRow["status"])
        assertEquals(true, lockRow["identityRecipientUnassigned"])

        val withdrawal = IdentityWithdrawal(
            id = ByteArray(32),
            ownerId = ByteArray(32) { 0xbb.toByte() },
            amountCredits = 100_000L,
            coreFeePerByte = 1L,
            status = WithdrawalStatus.entries.first { it.code == 3 },
            statusLabel = "Complete",
            isFinal = true,
            destination = null,
            outputScript = byteArrayOf(0x6a),
            transactionIndex = null,
            transactionSignHeight = 1000L,
            createdAtMs = 1L,
            updatedAtMs = 2L,
        )
        val withdrawalRow = IdentitiesMarshal.withdrawal(withdrawal)
        assertEquals(3, withdrawalRow["status"])
        assertEquals("100000", withdrawalRow["amountCredits"])
        assertEquals(1000.0, withdrawalRow["transactionSignHeight"])
        assertEquals(13, withdrawalRow.size)

        val preview = IdentityKeyPreview(
            identityIndex = 0,
            derivationPath = "m/9'/1'/5'/0'/0'/0'/0'",
            publicKey = ByteArray(33) { 0x03 },
            privateKey = ByteArray(32) { 0x01 },
        )
        val previewRow = IdentitiesMarshal.registrationKeyPreview(preview)
        assertEquals("01".repeat(32), previewRow["privateKey"])
        assertNull(previewRow["privateKeyWif"])
    }

    @Test
    fun shouldListRemainingBudgetsInKeyIdOrder() {
        assertEquals(
            listOf(
                mapOf("keyId" to 2.0, "remaining" to null),
                mapOf("keyId" to 10.0, "remaining" to "500"),
            ),
            IdentitiesMarshal.remainingBudgets("""{"10": "500", "2": null}"""),
        )
        assertEquals(emptyList<Any>(), IdentitiesMarshal.remainingBudgets("{}"))
    }

    @Test
    fun shouldGiveANullBalanceToAnIdentityNotFound() {
        val json = """[{"identityIdHex":"${"bb".repeat(32)}","balance":18446744073709551615,"found":true},""" +
            """{"identityIdHex":"${"cc".repeat(32)}","balance":0,"found":false}]"""
        assertEquals(
            listOf(
                mapOf("identityId" to "bb".repeat(32), "balance" to "18446744073709551615"),
                mapOf("identityId" to "cc".repeat(32), "balance" to null),
            ),
            IdentitiesMarshal.balances(json),
        )
    }

    @Test
    fun shouldRefuseABalanceThatIsNotAnExactInteger() {
        refused("fetchBalances gave a balance that is not an integer read exactly") {
            IdentitiesMarshal.balances("""[{"identityIdHex":"${"bb".repeat(32)}","balance":1.5,"found":true}]""")
        }
    }

    @Test
    fun shouldReadAddressDestinationsAsTheirStorageBytes() {
        val p2pqkh = "02" + "22".repeat(32)
        val rows = IdentitiesMarshal.destinationCredits(
            JavaOnlyArray.of(
                JavaOnlyMap.of("destination", p2pqkh, "credits", "7000"),
                JavaOnlyMap.of("destination", "00" + "11".repeat(20), "credits", "1"),
            ),
            "destinations",
        )
        assertEquals(2, rows.size)
        assertArrayEquals(Marshal.bytes(p2pqkh, "d"), rows[0].destination.storageBytes)
        assertEquals(7000L, rows[0].credits)
        assertEquals(21, rows[1].destination.storageBytes.size)
        refused("destinations[0].destination is not hex") {
            IdentitiesMarshal.destinationCredits(
                JavaOnlyArray.of(JavaOnlyMap.of("destination", "zz", "credits", "1")),
                "destinations",
            )
        }
        refused("destinations[0].credits is missing") {
            IdentitiesMarshal.destinationCredits(JavaOnlyArray.of(JavaOnlyMap.of("destination", p2pqkh)), "destinations")
        }
        refused("destinations is missing") { IdentitiesMarshal.destinationCredits(null, "destinations") }
    }

    @Test
    fun shouldKeepTheSlotThatDerivedARegistrationKeySet() {
        val keySet = IdentitiesMarshal.registrationKeySet(
            IdentityArgs(
                JavaOnlyMap.of(
                    "identityIndex", 3.0,
                    "keys", JavaOnlyArray.of(keyMap()),
                    "takesClassicalDashPayKeys", false,
                ),
                "args.keySet",
            ),
        )
        assertEquals(3, keySet.identityIndex)
        assertEquals(1, keySet.rows.size)
        refused("args.keySet.identityIndex is missing") {
            IdentitiesMarshal.registrationKeySet(IdentityArgs(JavaOnlyMap.of("keys", JavaOnlyArray.of(keyMap())), "args.keySet"))
        }
        refused("args.keySet.keys is missing") {
            IdentitiesMarshal.registrationKeySet(IdentityArgs(JavaOnlyMap.of("identityIndex", 3.0), "args.keySet"))
        }
        refused("args.keySet is missing") { IdentityArgs(JavaOnlyMap.of(), "args").obj("keySet") }
    }

    @Test
    fun shouldEncodeBase58AsTheSdkKeysRows() {
        assertEquals("1".repeat(32), IdentitiesMarshal.base58(ByteArray(32)))
        assertEquals("112", IdentitiesMarshal.base58(byteArrayOf(0, 0, 1)))
        assertEquals("JxF12TrwUP45BMd", IdentitiesMarshal.base58("Hello World".toByteArray()))
        assertEquals("", IdentitiesMarshal.base58(ByteArray(0)))
    }
}
