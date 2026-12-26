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
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * End to end through JNI: [PlatformWalletManager.createWallet] with a BIP-39
 * passphrase creates the wallet of the phrase and the passphrase, keeps the
 * passphrase with the phrase, and the manager's resolver derives that wallet's
 * keys afterwards. Offline: nothing connects. Port of the create half of Swift
 * `MnemonicPassphraseTests`.
 */
@RunWith(AndroidJUnit4::class)
class PassphraseWalletTest {

    // BIP39 English test vector (all-zero entropy), with the passphrase of the
    // BIP39 reference vectors; nothing is funded or broadcast.
    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"
    private val passphrase = "TREZOR"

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
    fun shouldCreateTheWalletOfThePhraseAndThePassphraseAndSignWithItsKeys() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(mnemonic = testMnemonic, passphrase = passphrase)
            try {
                val expectedId = Mnemonic.walletId(testMnemonic, passphrase, Network.TESTNET)
                assertArrayEquals(expectedId, created.walletId)
                assertFalse(
                    "not the wallet of the phrase alone",
                    created.walletId.contentEquals(Mnemonic.walletId(testMnemonic, Network.TESTNET)),
                )

                // Stored beside the phrase.
                val stored = walletStorage.retrievePassphraseUtf8(created.walletId)
                assertEquals(passphrase, stored?.decodeToString())
                stored?.fill(0)

                // Its receive address is not the phrase's alone, and the
                // manager's resolver derives its key: Rust reads the phrase
                // and the passphrase.
                val wallet = manager.wallet(forWalletId = created.walletId)!!
                val address = wallet.coreWallet().use { it.nextReceiveAddress() }
                assertNotEquals(Mnemonic.firstReceiveAddress(testMnemonic, Network.TESTNET), address)
                assertEquals("m/44'/1'/0'/0/0", wallet.findBip44AddressPath(address))
                manager.coreAddressPrivateKey(created.walletId, address).clear()
            } finally {
                manager.removeWallet(created.walletId)
            }
            // Removed with the wallet.
            assertFalse(walletStorage.hasMnemonic(created.walletId))
        }
    }

    @Test
    fun shouldDeriveThePassphraseKeysAgainAfterARestart() = runBlocking {
        val walletId: ByteArray
        val address: String
        val keyBefore: String
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(mnemonic = testMnemonic, passphrase = passphrase)
            walletId = created.walletId
            address = manager.wallet(forWalletId = walletId)!!.coreWallet().use { it.nextReceiveAddress() }
            val key = manager.coreAddressPrivateKey(walletId, address)
            keyBefore = String(key.hex)
            key.clear()
        }

        // A new storage over the same DataStore and a new manager: what a
        // process restart leaves. The wallet loads watch-only, and its key is
        // derived again from the stored phrase and passphrase.
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val restartedStorage = WalletStorage(context)
        PlatformWalletManager(sdk, Network.TESTNET, db, restartedStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            try {
                val key = reloaded.coreAddressPrivateKey(walletId, address)
                try {
                    assertEquals("the key of the phrase and the passphrase", keyBefore, String(key.hex))
                } finally {
                    key.clear()
                }
            } finally {
                reloaded.removeWallet(walletId)
            }
        }
    }

    @Test
    fun shouldCreateTheWalletOfThePhraseAloneWithoutAPassphrase() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            for (none in listOf(null, "")) {
                val created = manager.createWallet(mnemonic = testMnemonic, passphrase = none)
                try {
                    assertArrayEquals(Mnemonic.walletId(testMnemonic, Network.TESTNET), created.walletId)
                    assertNull(walletStorage.retrievePassphraseUtf8(created.walletId))
                } finally {
                    manager.removeWallet(created.walletId)
                }
            }
        }
    }

    @Test
    fun shouldHoldThePassphraseWithAHostHeldMnemonic() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(
                mnemonic = testMnemonic,
                passphrase = passphrase,
                mnemonicStorage = MnemonicStorage.HOST_HELD,
            )
            try {
                assertTrue(walletStorage.holdsMnemonic(created.walletId))
                // Nothing stored: only the held entry answers.
                assertFalse(walletStorage.listEntryNames().any { it.endsWith(created.walletIdHex) })
                assertEquals(passphrase, walletStorage.retrievePassphraseUtf8(created.walletId)?.decodeToString())
                val wallet = manager.wallet(forWalletId = created.walletId)!!
                val address = wallet.coreWallet().use { it.nextReceiveAddress() }
                manager.coreAddressPrivateKey(created.walletId, address).clear()
            } finally {
                manager.removeWallet(created.walletId)
            }
        }
    }

    @Test
    fun shouldUnlockAHostHeldPassphraseWalletOnlyWithItsPassphrase() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(
                mnemonic = testMnemonic,
                passphrase = passphrase,
                mnemonicStorage = MnemonicStorage.HOST_HELD,
            )
            try {
                manager.lockWallet(created.walletId)
                assertFalse(walletStorage.holdsMnemonic(created.walletId))

                // The phrase without its passphrase is another wallet's seed.
                val refused = runCatching {
                    manager.unlockWalletWithMnemonic(created, testMnemonic)
                }.exceptionOrNull()
                assertTrue("refused with the SDK's error, got $refused", refused is DashSdkError)
                assertFalse(walletStorage.holdsMnemonic(created.walletId))

                manager.unlockWalletWithMnemonic(created, testMnemonic, passphrase)
                assertTrue(walletStorage.holdsMnemonic(created.walletId))
                assertEquals(passphrase, walletStorage.retrievePassphraseUtf8(created.walletId)?.decodeToString())
            } finally {
                manager.removeWallet(created.walletId)
            }
        }
    }

    @Test
    fun shouldRefuseAPassphraseWithANulBeforeCreatingAnything() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val refused = runCatching {
                manager.createWallet(mnemonic = testMnemonic, passphrase = "TRE\u0000ZOR")
            }.exceptionOrNull()
            assertTrue("refused with InvalidParameter, got $refused", refused is DashSdkError.InvalidParameter)
            assertTrue(manager.wallets.value.isEmpty())
        }
    }
}
