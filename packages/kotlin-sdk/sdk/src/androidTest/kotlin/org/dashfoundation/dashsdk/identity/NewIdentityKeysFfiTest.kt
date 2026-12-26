package org.dashfoundation.dashsdk.identity

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The new-identity keys and provisioning exports, on a real wallet, without
 * the network:
 *  - [IdentityRegistration.newIdentityKeys] and
 *    [IdentityRegistration.provisionNewIdentity] map the exports' refusals
 *    like every registration call: an unknown wallet handle is
 *    [DashSdkError.PlatformWallet.NotFound], and a wallet whose seed the
 *    resolver cannot give is refused before the network is asked
 *    ([DashSdkError.PlatformWallet.WalletOperation]);
 *  - the typed derive ([PlatformWalletManager.deriveIdentityKeyPair],
 *    `ECDSA_SECP256K1` at a DashPay pair key id) gives the key the secp256k1
 *    key-set preview derives at that slot, as the pair Rust provisions does.
 *
 * The keys and the slot Rust decides from the network's proved protocol
 * version need a network; the Rust tests of
 * `platform_wallet_new_identity_keys`, of
 * `platform_wallet_provision_new_identity_with_private_keys` and of the blob
 * encoders cover them.
 */
@RunWith(AndroidJUnit4::class)
class NewIdentityKeysFfiTest {

    // BIP39 English test vector (all-zero entropy).
    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"

    private lateinit var db: DashDatabase
    private lateinit var walletStorage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        db = DashDatabase.createInMemory(context)
        walletStorage = WalletStorage(context, KeySecurityPolicy.DEVICE_BOUND)
        // Testnet, no overrides: an offline client build (no connection made).
        sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
    }

    @After
    fun tearDown() {
        runCatching { db.close() }
        runCatching { sdk.close() }
    }

    @Test
    fun refusesAnUnknownWalletHandleThroughTheSdk() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val failure = runCatching {
                manager.identityRegistration.newIdentityKeys(
                    walletHandle = Long.MAX_VALUE,
                    mnemonicResolverHandle = manager.mnemonicResolverHandle,
                    identityIndex = 0,
                )
            }.exceptionOrNull()
            assertTrue("$failure", failure is DashSdkError.PlatformWallet.NotFound)
        }
    }

    @Test
    fun refusesAWalletWhoseSeedTheResolverCannotGiveBeforeTheNetwork() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val wallet = manager.createWallet(mnemonic = testMnemonic, name = "new-identity-keys")
            val resolver = MnemonicNative.createResolver(
                object : NativeMnemonicBridge() {
                    // A wallet without a BIP-39 passphrase.
                    override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

                    override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int =
                        RESOLVE_NOT_FOUND
                },
            )
            try {
                val refused = assertThrows(DashSDKException::class.java) {
                    IdentityNative.newIdentityKeys(wallet.handle, resolver, 0)
                }
                // ErrorWalletOperation (6): the seed is resolved before the
                // network is asked for its protocol version.
                assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, refused.code)
            } finally {
                MnemonicNative.destroyResolver(resolver)
                walletStorage.deleteMnemonic(wallet.walletId)
            }
        }
    }

    @Test
    fun provisionRefusesAnUnknownWalletHandleThroughTheSdk() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            for (withClassicalDashPayKeys in listOf(true, false)) {
                val failure = runCatching {
                    manager.identityRegistration.provisionNewIdentity(
                        walletHandle = Long.MAX_VALUE,
                        mnemonicResolverHandle = manager.mnemonicResolverHandle,
                        withClassicalDashPayKeys = withClassicalDashPayKeys,
                    )
                }.exceptionOrNull()
                assertTrue("$failure", failure is DashSdkError.PlatformWallet.NotFound)
            }
        }
    }

    @Test
    fun provisionRefusesAWalletWhoseSeedTheResolverCannotGiveBeforeTheNetwork() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val wallet = manager.createWallet(mnemonic = testMnemonic, name = "provision-new-identity")
            val resolver = MnemonicNative.createResolver(
                object : NativeMnemonicBridge() {
                    // A wallet without a BIP-39 passphrase.
                    override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

                    override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int =
                        RESOLVE_NOT_FOUND
                },
            )
            try {
                val refused = assertThrows(DashSDKException::class.java) {
                    IdentityNative.provisionNewIdentity(wallet.handle, resolver, true)
                }
                // ErrorWalletOperation (6): the seed is resolved before a slot
                // is held or the network is asked for its protocol version.
                assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, refused.code)
            } finally {
                MnemonicNative.destroyResolver(resolver)
                walletStorage.deleteMnemonic(wallet.walletId)
            }
        }
    }

    @Test
    fun theDashPayPairIsTheKeyTheKeySetPreviewDerivedAtItsSlots() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val wallet = manager.createWallet(mnemonic = testMnemonic, name = "dashpay-pair")
            val identityIndex = 3
            try {
                // The classical key-set preview: key ids 0..5, the DashPay
                // pair at 4 and 5.
                val previews = manager.identityRegistration.previewRegistrationKeySet(
                    walletHandle = wallet.handle,
                    mnemonicResolverHandle = manager.mnemonicResolverHandle,
                    identityIndex = identityIndex,
                    count = 6,
                )
                try {
                    assertEquals(6, previews.size)
                    for (keyIndex in listOf(4, 5)) {
                        val (privateKey, publicKeyData) = manager.deriveIdentityKeyPair(
                            walletId = wallet.walletId,
                            keyType = RegistrationKeys.DASHPAY_KEY_TYPE,
                            identityIndex = identityIndex,
                            keyIndex = keyIndex,
                        )
                        try {
                            assertArrayEquals("key $keyIndex", previews[keyIndex].publicKey, publicKeyData)
                            assertArrayEquals("key $keyIndex", previews[keyIndex].privateKey, privateKey)
                        } finally {
                            privateKey.fill(0)
                        }
                    }
                } finally {
                    previews.forEach { it.privateKey.fill(0) }
                }
            } finally {
                walletStorage.deleteMnemonic(wallet.walletId)
            }
        }
    }
}
