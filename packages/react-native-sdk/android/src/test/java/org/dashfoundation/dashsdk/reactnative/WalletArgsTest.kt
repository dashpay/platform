package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.security.WalletMetadata
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.ProviderKeyKind
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The wallet area's argument readers: every refusal is a BridgeException
 * naming the argument and field by path, never the value.
 */
class WalletArgsTest {

    private val address = "yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r"

    private fun assertRefused(title: String, expected: String, block: () -> Unit) {
        try {
            block()
            fail("$title: not refused")
        } catch (error: BridgeException) {
            assertTrue("$title: ${error.message}", error.message!!.startsWith(expected))
            assertTrue("$title: the message repeats the value", !error.message!!.contains(address))
        }
    }

    private fun recipient(amount: Any?) = JavaOnlyMap.of("address", address, "amount", amount)

    @Test
    fun shouldReadThePaymentRecipientsAndOmitWhatWasNotGiven() {
        val send = WalletArgs.send(
            JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("100000"), recipient("250000"))),
        )
        assertEquals(listOf(address to 100_000L, address to 250_000L), send.recipients)
        assertNull(send.accountType)
        assertNull(send.accountIndex)

        val chosen = WalletArgs.send(
            JavaOnlyMap.of(
                "recipients", JavaOnlyArray.of(recipient("1")),
                "accountType", "bip32",
                "accountIndex", 2.0,
            ),
        )
        assertEquals(ManagedPlatformWallet.AccountType.BIP32, chosen.accountType)
        assertEquals(2, chosen.accountIndex)
        assertEquals(
            ManagedPlatformWallet.AccountType.ALL_SPENDABLE,
            WalletArgs.send(
                JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("1")), "accountType", "allSpendable"),
            ).accountType,
        )
        assertEquals(
            ManagedPlatformWallet.AccountType.COIN_JOIN,
            WalletArgs.send(
                JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("1")), "accountType", "coinJoin"),
            ).accountType,
        )
    }

    @Test
    fun shouldRefuseEveryBadPaymentArgumentByName() {
        assertRefused("no args", "args is missing") { WalletArgs.send(null) }
        assertRefused("no recipients", "args.recipients is missing") { WalletArgs.send(JavaOnlyMap.of()) }
        assertRefused("recipients not an array", "args.recipients must be an array") {
            WalletArgs.send(JavaOnlyMap.of("recipients", recipient("1")))
        }
        assertRefused("a recipient not an object", "args.recipients[0] must be an object") {
            WalletArgs.send(JavaOnlyMap.of("recipients", JavaOnlyArray.of(address)))
        }
        assertRefused("an amount as a number", "args.recipients[1].amount must be a string") {
            WalletArgs.send(JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("1"), recipient(5.0))))
        }
        assertRefused("a negative amount", "args.recipients[0].amount is not an unsigned decimal string") {
            WalletArgs.send(JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("-5"))))
        }
        assertRefused("an unknown account type", "args.accountType must be") {
            WalletArgs.send(JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("1")), "accountType", "savings"))
        }
        assertRefused("a fractional account index", "args.accountIndex must be a whole number") {
            WalletArgs.send(JavaOnlyMap.of("recipients", JavaOnlyArray.of(recipient("1")), "accountIndex", 0.5))
        }
    }

    /** Txids are given in display order and looked up in the wire order the rows are keyed by. */
    @Test
    fun shouldReadAListOfDisplayOrderTxidsAsWireBytesAndRefuseAnythingElse() {
        val display = (31 downTo 0).joinToString("") { "%02x".format(it) }
        val list = WalletArgs.txidList(JavaOnlyArray.of(display, display.uppercase()), "txids")
        assertArrayEquals(ByteArray(32) { it.toByte() }, list[0])
        assertArrayEquals(ByteArray(32) { it.toByte() }, list[1])
        assertEquals(0, WalletArgs.txidList(JavaOnlyArray.of(), "txids").size)
        assertRefused("missing", "txids is missing") { WalletArgs.txidList(null, "txids") }
        assertRefused("a number", "txids[1] must be a string") { WalletArgs.txidList(JavaOnlyArray.of(display, 1.0), "txids") }
        assertRefused("not hex", "txids[0] is not hex") { WalletArgs.txidList(JavaOnlyArray.of("zz".repeat(32)), "txids") }
        assertRefused("short", "txids[0] must be 32 bytes, got 2") { WalletArgs.txidList(JavaOnlyArray.of("0aff"), "txids") }
    }

    @Test
    fun shouldReadTheKeyAndMetadataArguments() {
        val provider = WalletArgs.providerKey(
            JavaOnlyMap.of("kind", "platformNodeEdDSA", "index", 3.0, "includePrivate", true),
        )
        assertEquals(ProviderKeyKind.PLATFORM_NODE_EDDSA, provider.kind)
        assertEquals(3, provider.index)
        assertTrue(provider.includePrivate)
        assertEquals(
            listOf(ProviderKeyKind.OPERATOR_BLS, ProviderKeyKind.VOTING_ECDSA, ProviderKeyKind.OWNER_ECDSA),
            listOf("operatorBLS", "votingECDSA", "ownerECDSA").map {
                WalletArgs.providerKey(JavaOnlyMap.of("kind", it, "index", 0.0, "includePrivate", false)).kind
            },
        )

        val slot = WalletArgs.deriveAtSlot(
            JavaOnlyMap.of("identityIndex", 2.0, "keyId", 5.0, "keyType", 5.0, "expectedPublicKeyData", "0aff"),
        )
        assertEquals(2, slot.identityIndex)
        assertEquals(5, slot.keyId)
        assertEquals(KeyType.ML_DSA_65, slot.keyType)
        assertArrayEquals(byteArrayOf(0x0a, 0xff.toByte()), slot.expectedPublicKeyData)
        val defaults = WalletArgs.deriveAtSlot(JavaOnlyMap.of("identityIndex", 0.0, "keyId", 1.0))
        assertNull(defaults.keyType)
        assertNull(defaults.expectedPublicKeyData)

        assertEquals(
            WalletMetadata(name = "Main", walletDescription = "daily", networks = listOf("testnet"), birthHeight = 7),
            WalletArgs.keychainMetadata(
                JavaOnlyMap.of(
                    "name", "Main", "description", "daily", "networks", JavaOnlyArray.of("testnet"), "birthHeight", 7.0,
                ),
            ),
        )
        assertEquals(WalletMetadata(), WalletArgs.keychainMetadata(JavaOnlyMap.of()))
    }

    @Test
    fun shouldRefuseBadKeyAndMetadataArgumentsByName() {
        assertRefused("an unknown kind", "args.kind must be") {
            WalletArgs.providerKey(JavaOnlyMap.of("kind", "voting", "index", 0.0, "includePrivate", false))
        }
        assertRefused("includePrivate as a string", "args.includePrivate must be a boolean") {
            WalletArgs.providerKey(JavaOnlyMap.of("kind", "ownerECDSA", "index", 0.0, "includePrivate", "yes"))
        }
        assertRefused("no includePrivate", "args.includePrivate is missing") {
            WalletArgs.providerKey(JavaOnlyMap.of("kind", "ownerECDSA", "index", 0.0))
        }

        assertRefused("no keyId", "args.keyId is missing") {
            WalletArgs.deriveAtSlot(JavaOnlyMap.of("identityIndex", 0.0))
        }
        assertRefused("expected data not hex", "args.expectedPublicKeyData is not hex") {
            WalletArgs.deriveAtSlot(JavaOnlyMap.of("identityIndex", 0.0, "keyId", 1.0, "expectedPublicKeyData", "xy"))
        }
        assertRefused("an unknown key type", "args.keyType is not a key type the Kotlin SDK knows") {
            WalletArgs.deriveAtSlot(JavaOnlyMap.of("identityIndex", 0.0, "keyId", 1.0, "keyType", 200.0))
        }

        assertRefused("networks of numbers", "metadata.networks[0] must be a string") {
            WalletArgs.keychainMetadata(JavaOnlyMap.of("networks", JavaOnlyArray.of(1.0)))
        }
        assertRefused("a negative birth height", "metadata.birthHeight must be a whole number") {
            WalletArgs.keychainMetadata(JavaOnlyMap.of("birthHeight", -1.0))
        }
    }

    /** `storedTransactions` reads in batches under SQLite's 999-variable limit, each id once. */
    @Test
    fun shouldBatchTheIdsOfOneReadWithoutRepeats() {
        val ids = (0 until 1_001).map { index -> byteArrayOf((index shr 8).toByte(), index.toByte()) }
        val repeated = ids + listOf(byteArrayOf(0, 7), byteArrayOf(3, 232.toByte()))
        val chunks = WalletArgs.distinctChunks(repeated)
        assertEquals(listOf(500, 500, 1), chunks.map { it.size })
        assertTrue(chunks.all { it.size <= WalletArgs.ID_CHUNK })
        val flattened = chunks.flatten()
        assertEquals(ids.size, flattened.size)
        ids.zip(flattened).forEach { (expected, actual) -> assertArrayEquals(expected, actual) }
        assertEquals(emptyList<List<ByteArray>>(), WalletArgs.distinctChunks(emptyList()))
    }

    /** The SDK keys an identity's public key rows by this text. */
    @Test
    fun shouldEncodeBase58AsTheSdkStoresIdentityIds() {
        assertEquals("", Base58.encode(ByteArray(0)))
        assertEquals("2NEpo7TZRRrLZSi2U", Base58.encode("Hello World!".toByteArray()))
        assertEquals("11", Base58.encode(byteArrayOf(0, 0)))
        assertEquals("1112", Base58.encode(byteArrayOf(0, 0, 0, 1)))
        assertEquals("11111111111111111111111111111111", Base58.encode(ByteArray(32)))
    }
}
