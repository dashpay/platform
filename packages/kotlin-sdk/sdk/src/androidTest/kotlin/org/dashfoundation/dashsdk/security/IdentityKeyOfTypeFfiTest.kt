package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The resolver-keyed identity key derive and sign JNI exports
 * ([IdentityNative.deriveIdentityKeyOfTypeWithResolver],
 * [IdentityNative.signWithIdentityKeyAtPathWithResolver]) bind with the
 * descriptors Kotlin declares and pass Rust's verdicts through: a key of each
 * type the wallet derives comes back with its type's sizes (a private key of
 * 32, 48, 64 or 80 bytes), a key that is not the expected key is Rust's
 * `NotFound`, and refused input is refused.
 *
 * The resolver answers from memory, not from [WalletStorage]: nothing is
 * stored or decrypted, so the test runs on a locked device and outside CI's
 * single unlock window.
 */
@RunWith(AndroidJUnit4::class)
class IdentityKeyOfTypeFfiTest {

    private val walletId = ByteArray(32) { 0x5A }
    private val walletWithoutMnemonic = ByteArray(32) { 0x5B }
    private var resolverHandle = 0L

    private val network = Network.TESTNET.ffiValue
    private val notFound =
        DashSdkError.PLATFORM_WALLET_CODE_OFFSET + DashSdkError.PLATFORM_WALLET_NOT_FOUND_CODE

    /** `PlatformWalletFFIResultCode::ErrorInvalidParameter` (2), as the bridge throws it. */
    private val invalidParameter = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 2

    /** `PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable` (31), as the bridge throws it. */
    private val signingKeyUnavailable = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 31

    /** Resolves the all-`abandon` test phrase for [walletId] and nothing else. */
    private val bridge = object : NativeMnemonicBridge() {
        // A wallet without a BIP-39 passphrase.
        override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

        override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
            if (!walletId.contentEquals(this@IdentityKeyOfTypeFfiTest.walletId)) {
                return RESOLVE_NOT_FOUND
            }
            val phrase = (
                "abandon abandon abandon abandon abandon abandon abandon abandon " +
                    "abandon abandon abandon about"
                ).encodeToByteArray()
            if (phrase.size > out.size) return RESOLVE_BUFFER_TOO_SMALL
            phrase.copyInto(out)
            val length = phrase.size
            phrase.fill(0)
            return length
        }
    }

    @Before
    fun setUp() {
        NativeLoader.ensureLoaded()
        resolverHandle = MnemonicNative.createResolver(bridge)
    }

    @After
    fun tearDown() {
        MnemonicNative.destroyResolver(resolverHandle)
        resolverHandle = 0L
    }

    private fun derive(keyType: Int, keyIndex: Int, expected: ByteArray? = null): Array<ByteArray> =
        IdentityNative.deriveIdentityKeyOfTypeWithResolver(
            networkOrd = network,
            walletId = walletId,
            resolverHandle = resolverHandle,
            keyType = keyType,
            identityIndex = 0,
            keyIndex = keyIndex,
            expectedPublicKeyData = expected,
        )

    @Test
    fun derivesEachKeyTypeTheWalletDerivesAndRefusesAnotherKey() {
        // Key type to (private key size, key data size), as dpp's `KeyType`
        // gives them (`private_key_size`, `default_size`).
        val sizes = mapOf(
            0 to (32 to 33), // ECDSA_SECP256K1: the compressed key
            2 to (32 to 20), // ECDSA_HASH160: its HASH160
            5 to (32 to 1952), // ML_DSA_65: the public key
            6 to (64 to 1184), // ML_KEM_768: the seed, the encapsulation key
            7 to (64 to 1568), // ML_KEM_1024: the seed, the encapsulation key
            8 to (32 to 32), // SLH_DSA_SHA2_128S: the public key
            9 to (32 to 32), // ML_DSA_65_HASH256: the SHA-256 of the key
            10 to (48 to 49), // ECDSA_P384: the scalar, the compressed point
            11 to (80 to 2001), // ML_DSA_65_ECDSA_P384: seed then scalar, both keys
            12 to (32 to 1312), // ML_DSA_44: the seed, the public key
            13 to (112 to 1233), // ML_KEM_768_ECDH_P384: seed then scalar, both keys
        )
        for ((keyType, size) in sizes) {
            val (privateKey, publicKeyData) = derive(keyType, keyIndex = 1)
            assertEquals("key type $keyType private key", size.first, privateKey.size)
            assertEquals("key type $keyType key data", size.second, publicKeyData.size)

            // The key's own data is the expected data: the same key again.
            val checked = derive(keyType, keyIndex = 1, expected = publicKeyData)
            assertArrayEquals("key type $keyType", privateKey, checked[0])

            // Another slot's key is not this key: Rust's NotFound.
            val other = assertThrows(DashSDKException::class.java) {
                derive(keyType, keyIndex = 2, expected = publicKeyData)
            }
            assertEquals("key type $keyType", notFound, other.code)
            privateKey.fill(0)
            checked[0].fill(0)
        }
    }

    @Test
    fun refusesKeyTypesTheWalletDoesNotDerive() {
        val ecdsa = derive(0, keyIndex = 0)
        // BLS12_381 with the ECDSA data a legacy breadcrumb would find, BIP13_SCRIPT_HASH
        // (no private key gives a script hash), ML_DSA_65_ECDSA_P384_HASH256 (Rust's hardened
        // tree has no branch for it), and a byte that names no key type: Rust's invalid
        // parameter. Every other key type is derived (see the test above).
        for (keyType in listOf(1, 3, 14, 200)) {
            val refused = assertThrows(DashSDKException::class.java) {
                derive(keyType, keyIndex = 0, expected = ecdsa[1])
            }
            assertEquals("key type $keyType", invalidParameter, refused.code)
        }
        // A value outside a byte is refused at the JNI boundary.
        val outside = assertThrows(DashSDKException::class.java) { derive(256, keyIndex = 0) }
        assertEquals(1, outside.code)
        ecdsa[0].fill(0)
    }

    @Test
    fun signsAtTheKeysPathOnlyForTheKeyDerivedThere() {
        val (privateKey, publicKeyData) = derive(5, keyIndex = 1)
        privateKey.fill(0)
        val data = ByteArray(40) { 3 }
        // Test-only literals: the testnet ML_DSA_65 path at (0, 1), and the
        // SLH_DSA_SHA2_128S path at the same slot.
        val mlDsaPath = "m/9'/1'/5'/0'/5'/0'/1'"
        val slhDsaPath = "m/9'/1'/5'/0'/8'/0'/1'"
        fun sign(keyType: Int, path: String, wallet: ByteArray = walletId) =
            IdentityNative.signWithIdentityKeyAtPathWithResolver(
                resolverHandle = resolverHandle,
                walletId = wallet,
                networkOrd = network,
                keyType = keyType,
                derivationPath = path,
                publicKeyData = publicKeyData,
                data = data,
            )

        assertEquals(3_309, sign(5, mlDsaPath).size)
        assertEquals(notFound, assertThrows(DashSDKException::class.java) { sign(5, slhDsaPath) }.code)
        assertEquals(
            invalidParameter,
            assertThrows(DashSDKException::class.java) { sign(1, mlDsaPath) }.code,
        )
        assertEquals(
            invalidParameter,
            assertThrows(DashSDKException::class.java) { sign(5, "not a path") }.code,
        )
        assertEquals(
            signingKeyUnavailable,
            assertThrows(DashSDKException::class.java) {
                sign(5, mlDsaPath, wallet = walletWithoutMnemonic)
            }.code,
        )
    }
}
