package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.keywallet.Mnemonic
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.math.BigInteger
import java.security.MessageDigest

/**
 * End to end through JNI: [PlatformWalletManager.coreAddressPrivateKey]
 * reveals the key of a receive address the wallet derived, with the mnemonic
 * read through the manager's resolver, and refuses an address the wallet does
 * not track. Offline: the wallet is created from a test mnemonic and nothing
 * connects. Port of the reveal behind Swift's `CoreAddressDetailView`
 * (`StorageRecordDetailViews.swift`); the derivation itself is covered by the
 * platform-wallet tests.
 */
@RunWith(AndroidJUnit4::class)
class CoreAddressPrivateKeyRevealTest {

    // BIP39 English test vector (all-zero entropy), as in
    // WalletManagerRoundTripTest; nothing is funded or broadcast.
    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"

    // A second BIP39 English test vector (entropy 0x7f…), for a second wallet
    // loaded beside the first.
    private val otherMnemonic =
        "legal winner thank year wave sausage worth useful legal winner thank yellow"

    // A valid testnet P2PKH address this wallet does not track.
    private val foreignAddress = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA"

    // This wallet's m/44'/1'/0'/0/299 and m/44'/1'/0'/1/250 (as in Rust's
    // core_address_key tests): inside the BIP-44 scan, outside the pool the
    // wallet tracks, so only the scanned reveal reaches them.
    private val scannedReceiveAddress = "yRAQmPT8V8eA4kpjNDoTqKYw24VPMzfiAm"
    private val scannedChangeAddress = "yRUPQQA1bX3tKHHh1irbQfwfNPMuRoKyht"

    private lateinit var db: DashDatabase
    private lateinit var walletStorage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        db = DashDatabase.createInMemory(context)
        walletStorage = WalletStorage(context)
        sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
    }

    @After
    fun tearDown() {
        runCatching { db.close() }
        runCatching { sdk.close() }
    }

    @Test
    fun shouldRevealTheKeyOfAnOwnAddressAndRefuseAForeignOne() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(
                mnemonic = testMnemonic,
                name = "address-key-reveal",
                createDefaultAccounts = true,
            )
            val wallet = manager.wallet(forWalletId = created.walletId)
            assertNotNull("created wallet is addressable", wallet)
            val address = wallet!!.coreWallet().use { it.nextReceiveAddress() }

            val key = manager.coreAddressPrivateKey(created.walletId, address)
            try {
                val hex = String(key.hex)
                assertEquals(64, hex.length)
                assertTrue("hex is lowercase hex", hex.all { it in '0'..'9' || it in 'a'..'f' })
                // Compressed testnet WIF: 0xef ‖ secret ‖ 0x01, base58check.
                val payload = base58CheckDecode(String(key.wif))
                assertEquals(34, payload.size)
                assertEquals(0xef.toByte(), payload[0])
                assertEquals(0x01.toByte(), payload[33])
                assertArrayEquals(hex.hexToBytes(), payload.copyOfRange(1, 33))
            } finally {
                key.clear()
            }

            // Rust owns address validity: a foreign or an empty address comes
            // back as the SDK's error type, not a Kotlin precheck.
            for (refused in listOf(foreignAddress, "")) {
                val refusal = runCatching {
                    manager.coreAddressPrivateKey(created.walletId, refused)
                }.exceptionOrNull()
                assertTrue(
                    "address '$refused' is refused with a DashSdkError, got: $refusal",
                    refusal is DashSdkError,
                )
            }
            val unknownWallet = runCatching {
                manager.coreAddressPrivateKey(ByteArray(32) { 0x7f }, address)
            }.exceptionOrNull()
            assertTrue(
                "a wallet the manager has not loaded is NotFound, got: $unknownWallet",
                unknownWallet is DashSdkError.NotFound,
            )
        }
    }

    @Test
    fun shouldFindTheBip44PathOfTheFirstReceiveAddressAndRevealItsKey() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(
                mnemonic = testMnemonic,
                name = "bip44-key-reveal",
                createDefaultAccounts = true,
            )
            val wallet = manager.wallet(forWalletId = created.walletId)!!
            val first = Mnemonic.firstReceiveAddress(testMnemonic, Network.TESTNET)

            assertEquals("m/44'/1'/0'/0/0", wallet.findBip44AddressPath(first))
            assertNull("the scan does not reach a foreign address", wallet.findBip44AddressPath(foreignAddress))
            val mainnetAddress = Mnemonic.firstReceiveAddress(testMnemonic, Network.MAINNET)
            val wrongNetwork = runCatching { wallet.findBip44AddressPath(mainnetAddress) }.exceptionOrNull()
            assertTrue("a mainnet address is refused, got $wrongNetwork", wrongNetwork is DashSdkError)

            assertTrue("testnet account xpub", wallet.bip44AccountXpub().startsWith("tpub"))

            val scanned = manager.bip44AddressPrivateKey(created.walletId, first)
            val tracked = manager.coreAddressPrivateKey(created.walletId, first)
            try {
                assertArrayEquals("both reveals derive one key", tracked.hex, scanned.hex)
                assertArrayEquals(tracked.wif, scanned.wif)
            } finally {
                scanned.clear()
                tracked.clear()
            }

            assertEquals("m/44'/1'/0'/0/299", wallet.findBip44AddressPath(scannedReceiveAddress))
            assertEquals("m/44'/1'/0'/1/250", wallet.findBip44AddressPath(scannedChangeAddress))
            val outOfPool = manager.bip44AddressPrivateKey(created.walletId, scannedReceiveAddress)
            try {
                assertEquals("a 32-byte key in hex", 64, outOfPool.hex.size)
            } finally {
                outOfPool.clear()
            }
            val trackedOnly = runCatching {
                manager.coreAddressPrivateKey(created.walletId, scannedReceiveAddress)
            }.exceptionOrNull()
            assertTrue(
                "the tracked reveal refuses an address outside the pool, got $trackedOnly",
                trackedOnly is DashSdkError,
            )

            val foreign = runCatching {
                manager.bip44AddressPrivateKey(created.walletId, foreignAddress)
            }.exceptionOrNull()
            assertTrue("a foreign address has no scanned key, got $foreign", foreign is DashSdkError)
            val unknownWallet = runCatching {
                manager.bip44AddressPrivateKey(ByteArray(32) { 0x7f }, first)
            }.exceptionOrNull()
            assertTrue(
                "a wallet the manager has not loaded is NotFound, got $unknownWallet",
                unknownWallet is DashSdkError.NotFound,
            )
        }
    }

    @Test
    fun shouldRevealOnlyTheKeysOfTheWalletItIsAskedFor() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val walletA = manager.createWallet(mnemonic = testMnemonic, name = "bip44-wallet-a")
            val walletB = manager.createWallet(mnemonic = otherMnemonic, name = "bip44-wallet-b")
            val firstA = Mnemonic.firstReceiveAddress(testMnemonic, Network.TESTNET)
            val firstB = Mnemonic.firstReceiveAddress(otherMnemonic, Network.TESTNET)

            // With both wallets loaded, each scan and reveal stays in the
            // wallet the id names.
            assertNull(
                "wallet B's scan does not reach wallet A's address",
                manager.wallet(forWalletId = walletB.walletId)!!.findBip44AddressPath(firstA),
            )
            val crossed = runCatching {
                manager.bip44AddressPrivateKey(walletB.walletId, firstA)
            }.exceptionOrNull()
            assertTrue("wallet B has no key for wallet A's address, got $crossed", crossed is DashSdkError)

            val keyA = manager.bip44AddressPrivateKey(walletA.walletId, firstA)
            val keyB = manager.bip44AddressPrivateKey(walletB.walletId, firstB)
            try {
                assertFalse("each wallet reveals its own key", keyA.hex.contentEquals(keyB.hex))
            } finally {
                keyA.clear()
                keyB.clear()
            }
        }
    }

    private fun String.hexToBytes(): ByteArray =
        ByteArray(length / 2) { substring(it * 2, it * 2 + 2).toInt(16).toByte() }

    private fun base58CheckDecode(text: String): ByteArray {
        val alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
        var value = BigInteger.ZERO
        for (c in text) {
            val digit = alphabet.indexOf(c)
            require(digit >= 0) { "not base58" }
            value = value.multiply(BigInteger.valueOf(58)).add(BigInteger.valueOf(digit.toLong()))
        }
        val bytes = value.toByteArray().let { if (it[0] == 0.toByte()) it.copyOfRange(1, it.size) else it }
        val leadingZeros = text.takeWhile { it == '1' }.length
        val full = ByteArray(leadingZeros) + bytes
        val payload = full.copyOfRange(0, full.size - 4)
        val sha = MessageDigest.getInstance("SHA-256")
        val checksum = sha.digest(sha.digest(payload)).copyOfRange(0, 4)
        assertArrayEquals("base58check checksum", checksum, full.copyOfRange(full.size - 4, full.size))
        return payload
    }
}
