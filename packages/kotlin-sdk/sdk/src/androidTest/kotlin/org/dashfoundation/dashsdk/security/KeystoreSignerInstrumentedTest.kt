package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.junit.After
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore
import java.security.MessageDigest

/**
 * Native/device coverage for [KeystoreSigner]'s synchronous capability
 * boundary. Constructing the signer creates a Rust handle immediately, and
 * identity-key health depends on AndroidKeyStore, so a local JVM fixture
 * would hide both dependencies this check must coexist with in production.
 */
@RunWith(AndroidJUnit4::class)
class KeystoreSignerInstrumentedTest {

    private lateinit var database: DashDatabase
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        database = DashDatabase.createInMemory(context)
        storage = WalletStorage(context)
        NativeLoader.ensureLoaded()
    }

    @After
    fun tearDown() {
        database.close()
    }

    @Test
    fun canSignWithRejectsAKeyEncryptedUnderAReplacedKeysAlias() = runBlocking {
        val publicKey = ByteArray(33) { index -> if (index == 0) 0x02 else index.toByte() }
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        storage.storePrivateKey(publicKeyHex, ByteArray(32) { 7 })

        KeystoreSigner(
            storage = storage,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            assertTrue(signer.canSignWith(publicKey, keyType = 0))

            // The DataStore entry still exists after a Keystore replacement,
            // but the replacement private key can never decrypt it. Capability
            // must describe signability, not mere ciphertext presence. The
            // default-policy storage writes under KEYS_ALIAS_AUTH_GATED.
            val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            keyStore.deleteEntry(KeystoreManager.KEYS_ALIAS_AUTH_GATED)

            assertFalse(signer.canSignWith(publicKey, keyType = 0))
        }
    }

    /**
     * Rust decides which key types a stored private key signs
     * ([SignerNative.identityPrivateKeySignsKeyType]). An entry stored under
     * a key of a type it does not sign (BLS, BIP13 script hash, EdDSA,
     * ML-KEM, ML-KEM-768 ECDH P-384) is neither reported
     * signable nor signed, before it is decrypted. Under ECDSA P-384 or a
     * post-quantum signing type (ML-DSA-65, SLH-DSA-SHA2-128s, ML-DSA-65
     * Hash256, ML-DSA-65 ECDSA P-384, ML-DSA-44) the
     * entry is reported signable, but the stored bytes are not the private
     * key of this 32-byte key, so Rust refuses to sign and the request
     * completes as key unavailable rather than with a signature of any
     * scheme. The entry itself is stored and decryptable throughout. A signer
     * of the public constructor keeps no identity key's records, so it
     * records nothing about the refusal either: no rejected marker, and the
     * key is still offered.
     */
    /**
     * Storage whose identity keys decrypt without the device-unlock window. CI unlocks the
     * emulator once for the whole run, and auth-gated keys decrypt only within 30 s of that, so a
     * test that checks what the signer does with a stored key must not depend on the window.
     */
    private fun deviceBoundStorage(): WalletStorage =
        WalletStorage(
            InstrumentationRegistry.getInstrumentation().targetContext,
            KeySecurityPolicy.DEVICE_BOUND,
        )

    @Test
    fun signsAStoredKeyOnlyForATypeRustSignsAndOnlyWhenItIsTheKeys() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val publicKey = ByteArray(32) { index -> (index + 1).toByte() }
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        deviceBound.storePrivateKey(publicKeyHex, ByteArray(32) { 7 })
        val payload = ByteArray(40) { 3 }

        KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            // BLS12_381, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160, ML_KEM_768,
            // ML_KEM_1024, ML_KEM_768_ECDH_P384.
            for (keyType in listOf(1, 3, 4, 6, 7, 13)) {
                assertFalse("key type $keyType", signer.canSignWith(publicKey, keyType))
                val refused = signer.signWithStoredKeyForTesting(publicKey, keyType, payload)
                assertNull("key type $keyType", refused.signature)
                assertEquals(
                    "key type $keyType",
                    SignerNative.SIGNER_ERROR_CODE_GENERIC,
                    refused.code,
                )
                assertNotNull("key type $keyType", refused.message)
            }

            // ML_DSA_65, SLH_DSA_SHA2_128S, ML_DSA_65_HASH256, ECDSA_P384,
            // ML_DSA_65_ECDSA_P384, ML_DSA_44, ML_DSA_65_ECDSA_P384_HASH256.
            for (keyType in listOf(5, 8, 9, 10, 11, 12, 14)) {
                assertTrue("key type $keyType", signer.canSignWith(publicKey, keyType))
            }
            // Signing decrypts the auth-gated entry, which the CI emulator allows only within
            // KeystoreManager.AUTH_VALIDITY_SECONDS (30 s) of its single unlock, for every
            // Keystore test after this one too. Rust's check of an SLH_DSA_SHA2_128S seed
            // generates its key pair, which takes seconds in a debug build, so the refusal is
            // exercised with the two ML-DSA-65 forms and ML-DSA-44 only; it is the same Rust
            // check.
            for (keyType in listOf(5, 9, 12)) {
                val refused = signer.signWithStoredKeyForTesting(publicKey, keyType, payload)
                assertNull("key type $keyType", refused.signature)
                assertEquals(
                    "key type $keyType",
                    SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                    refused.code,
                )
            }

            // Not for want of an entry: the stored key is kept, and, with no
            // rows recorded, no marker hides it.
            assertTrue(deviceBound.hasPrivateKey(publicKeyHex))
            for (keyType in listOf(5, 8, 9)) {
                assertFalse("key type $keyType", deviceBound.isPrivateKeyRejected(publicKeyHex, keyType))
                assertTrue("key type $keyType", signer.canSignWith(publicKey, keyType))
            }
        }
        deviceBound.deletePrivateKey(publicKeyHex)
    }

    /**
     * A request a stale [KeystoreSigner.registerAlias] mapping sends to
     * another key's entry is refused: Rust compares that entry's private key
     * with the requested key, which it is not, and the request completes as
     * key unavailable. The refusal is not kept against the entry it read,
     * which holds its own key's valid private key: a direct request for that
     * key, through this signer or one that never registered the alias, is
     * still offered and signs.
     */
    @Test
    fun aRefusalThroughAStaleAliasLeavesTheAliasDestinationUsable() = runBlocking {
        val deviceBound = deviceBoundStorage()
        fun hex(value: String) = ByteArray(value.length / 2) { index ->
            value.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        // The secp256k1 private key 1 and its public key (the generator,
        // compressed), and the public key of the private key 2.
        val privateKeyOne = ByteArray(32).also { it[31] = 1 }
        val keyOneHex = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        val keyTwoHex = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        val keyOne = hex(keyOneHex)
        val keyTwo = hex(keyTwoHex)
        val ecdsaSecp256k1 = 0
        val payload = ByteArray(40) { 3 }
        // The shared DataStore outlives a run.
        deviceBound.deletePrivateKeys(listOf(keyOneHex, keyTwoHex))
        deviceBound.storePrivateKey(keyOneHex, privateKeyOne)

        fun signer() = KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        )
        signer().use { aliased ->
            aliased.registerAlias(keyTwoHex, keyOneHex)
            val refused = aliased.signWithStoredKeyForTesting(keyTwo, ecdsaSecp256k1, payload)
            assertNull(refused.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)

            assertFalse(
                "the refusal is not kept against key one's entry",
                deviceBound.isPrivateKeyRejected(keyOneHex, ecdsaSecp256k1),
            )
            assertTrue(aliased.canSignWith(keyOne, ecdsaSecp256k1))
            val signed = aliased.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)
        }
        signer().use { direct ->
            assertTrue(direct.canSignWith(keyOne, ecdsaSecp256k1))
        }
        deviceBound.deletePrivateKey(keyOneHex)
    }

    /**
     * A signer built for a wallet's identity keys ([KeystoreSigner.forIdentityKeys]) hands
     * what signing learns about the entry stored under the requested bytes to its
     * bookkeeping, with the storage key and the requested key type. Here key one's entry
     * first holds the secp256k1 private key 2, which is not key one's: the refusal is
     * recorded next to the entry through the bookkeeping, and the request still completes as
     * key unavailable when the bookkeeping fails. Once key one's entry holds its own private
     * key, the signature is handed over as an acceptance, with the entry still holding the
     * blob that signed. Through a stale [KeystoreSigner.registerAlias] mapping nothing is
     * handed over, refused or signed.
     */
    @Test
    fun anIdentitySignerHandsItsOwnEntrysVerdictsToItsBookkeeping() = runBlocking {
        val deviceBound = deviceBoundStorage()
        fun hex(value: String) = ByteArray(value.length / 2) { index ->
            value.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        // The secp256k1 private keys 1 and 2, and their public keys
        // (compressed).
        val privateKeyOne = ByteArray(32).also { it[31] = 1 }
        val privateKeyTwo = ByteArray(32).also { it[31] = 2 }
        val keyOneHex = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        val keyTwoHex = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        val keyOne = hex(keyOneHex)
        val keyTwo = hex(keyTwoHex)
        val ecdsaSecp256k1 = 0
        val payload = ByteArray(40) { 3 }
        // The shared DataStore outlives a run.
        deviceBound.deletePrivateKeys(listOf(keyOneHex, keyTwoHex))
        deviceBound.storePrivateKey(keyOneHex, privateKeyTwo)

        val refused = mutableListOf<Pair<String, Int>>()
        val accepted = mutableListOf<Triple<String, Int, Boolean>>()
        var failBookkeeping = false
        val bookkeeping = object : IdentityKeySignBookkeeping {
            override suspend fun signingKeyInvalidated(pubkeyHex: String) = Unit

            override suspend fun signingKeyRefused(
                pubkeyHex: String,
                keyType: Int,
                recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
            ): Boolean {
                val recorded = recordInStorage {}
                if (recorded) refused += pubkeyHex to keyType
                if (failBookkeeping) throw IllegalStateException("bookkeeping failed")
                return recorded
            }

            override suspend fun signingKeyAccepted(
                pubkeyHex: String,
                keyType: Int,
                isStillStored: suspend () -> Boolean,
            ) {
                accepted += Triple(pubkeyHex, keyType, isStillStored())
            }
        }
        fun signer() = KeystoreSigner.forIdentityKeys(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
            bookkeeping = bookkeeping,
        )
        signer().use { direct ->
            val refusal = direct.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertNull(refusal.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refusal.code)
            assertTrue(deviceBound.isPrivateKeyRejected(keyOneHex, ecdsaSecp256k1))
            assertEquals(listOf(keyOneHex to ecdsaSecp256k1), refused)

            failBookkeeping = true
            val again = direct.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertEquals(
                "a failing bookkeeping does not eat the completion",
                SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                again.code,
            )
            assertEquals(2, refused.size)
            assertTrue("nothing was signed", accepted.isEmpty())
        }

        // Key one's entry now holds its own private key: the signature is
        // handed over as an acceptance.
        failBookkeeping = false
        refused.clear()
        deviceBound.storePrivateKey(keyOneHex, privateKeyOne)
        signer().use { direct ->
            val signed = direct.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)
            assertEquals(listOf(Triple(keyOneHex, ecdsaSecp256k1, true)), accepted)
        }

        // A request for key two through a stale alias reads key one's entry
        // and is refused, but nothing is handed over.
        accepted.clear()
        signer().use { aliased ->
            aliased.registerAlias(keyTwoHex, keyOneHex)
            val refusal = aliased.signWithStoredKeyForTesting(keyTwo, ecdsaSecp256k1, payload)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refusal.code)
            assertTrue("nothing is handed over through an alias", refused.isEmpty() && accepted.isEmpty())
        }
        deviceBound.deletePrivateKey(keyOneHex)
        privateKeyOne.fill(0)
        privateKeyTwo.fill(0)
    }

    /**
     * Every key type the wallet derives beyond the 32-byte ones goes through
     * [WalletStorage] as Rust gives it: ML_KEM_768 and ML_KEM_1024 (a 64-byte
     * seed), ECDSA_P384 (a 48-byte scalar), ML_DSA_65_ECDSA_P384 (80 bytes:
     * the ML-DSA-65 seed, then the P-384 scalar), ML_DSA_44 (a 32-byte
     * seed) and ML_KEM_768_ECDH_P384 (112 bytes: the ML-KEM seed, then the
     * P-384 scalar). Each is stored, read back byte for byte, reported recoverable, and
     * matched to its key by Rust ([WalletStorage.checkStoredPrivateKey] with
     * [SignerNative.identityPrivateKeyMatch]). The signer signs the ML_DSA_44
     * key from its stored seed, a 2,420-byte signature, the ECDSA_P384 key
     * from its stored scalar, a 96-byte signature, and the
     * ML_DSA_65_ECDSA_P384 key from its stored seed and scalar, a 3,405-byte
     * signature, and neither offers nor signs the others: Rust does not sign
     * an ML-KEM or ML_KEM_768_ECDH_P384 key, so it refuses them before
     * anything is decrypted.
     */
    @Test
    fun storesEveryDerivedPrivateKeySizeAndSignsOnlyTheTypesRustSigns() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val walletId = ByteArray(32) { 0x5C }
        val bridge = object : NativeMnemonicBridge() {
            // A wallet without a BIP-39 passphrase.
            override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

            override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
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
        val resolver = MnemonicNative.createResolver(bridge)
        val payload = ByteArray(40) { 3 }
        // Key type to its private key's size, as dpp's `KeyType::private_key_size` gives it.
        val sizes = mapOf(6 to 64, 7 to 64, 10 to 48, 11 to 80, 12 to 32, 13 to 112)
        try {
            for ((keyType, privateKeySize) in sizes) {
                val pair = IdentityNative.deriveIdentityKeyOfTypeWithResolver(
                    networkOrd = Network.TESTNET.ffiValue,
                    walletId = walletId,
                    resolverHandle = resolver,
                    keyType = keyType,
                    identityIndex = 0,
                    keyIndex = 1,
                    expectedPublicKeyData = null,
                )
                val privateKey = pair[0]
                val publicKeyData = pair[1]
                val publicKeyHex = publicKeyData.joinToString("") { "%02x".format(it) }
                try {
                    assertEquals("key type $keyType", privateKeySize, privateKey.size)
                    // The shared DataStore outlives a run.
                    deviceBound.deletePrivateKeys(listOf(publicKeyHex))
                    deviceBound.storePrivateKey(publicKeyHex, privateKey, ownerWalletId = walletId)

                    val readBack = deviceBound.retrievePrivateKey(publicKeyHex)
                    assertNotNull("key type $keyType", readBack)
                    assertArrayEquals("key type $keyType", privateKey, readBack)
                    readBack?.fill(0)
                    assertTrue("key type $keyType", deviceBound.probeIdentityKeyRecoverability(publicKeyHex, keyType))
                    assertEquals(
                        "key type $keyType",
                        WalletStorage.StoredPrivateKeyCheck.USABLE,
                        deviceBound.checkStoredPrivateKey(publicKeyHex, keyType, walletId) { stored ->
                            IdentityPrivateKeyMatch.fromCode(
                                SignerNative.identityPrivateKeyMatch(
                                    keyType,
                                    publicKeyData,
                                    stored,
                                    Network.TESTNET.ffiValue,
                                ),
                            )
                        },
                    )

                    KeystoreSigner(
                        storage = deviceBound,
                        network = Network.TESTNET,
                        biometricGate = null,
                        platformAddressDao = database.platformAddressDao(),
                    ).use { signer ->
                        // ML_DSA_44, ECDSA_P384 and ML_DSA_65_ECDSA_P384, by their
                        // signature sizes.
                        val signatureSize = mapOf(12 to 2420, 10 to 96, 11 to 3405)[keyType]
                        val signs = signatureSize != null
                        assertEquals("key type $keyType", signs, signer.canSignWith(publicKeyData, keyType))
                        val result = signer.signWithStoredKeyForTesting(publicKeyData, keyType, payload)
                        if (signs) {
                            assertEquals("no signature: ${result.message}", signatureSize, result.signature?.size)
                        } else {
                            assertNull("key type $keyType", result.signature)
                            assertEquals(
                                "key type $keyType",
                                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                                result.code,
                            )
                            assertFalse(
                                "key type $keyType: refused before decrypting, nothing recorded",
                                deviceBound.isPrivateKeyRejected(publicKeyHex, keyType),
                            )
                        }
                    }
                } finally {
                    privateKey.fill(0)
                    deviceBound.deletePrivateKeys(listOf(publicKeyHex))
                }
            }
        } finally {
            MnemonicNative.destroyResolver(resolver)
        }
    }

    /**
     * A post-quantum key whose seed is stored signs through the ordinary
     * signer path: an ML-DSA-65 Hash256 key (type 9), whose data is the
     * SHA-256 of the 1,952-byte ML-DSA-65 public key of the seed, signs with
     * that public key in front of the 3,309-byte signature, 5,261 bytes in
     * all. The public key Rust puts in front hashes to the key's data.
     * ML-DSA-65 keeps the test inside the CI emulator's 30 s Keystore auth
     * window (see the test above); SLH-DSA-SHA2-128s would not.
     */
    @Test
    fun signsAStoredMlDsa65Hash256SeedWithThePublicKeyInFront() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val seed = ByteArray(32) { 0x2a }
        // `KeyType::ML_DSA_65_HASH256.public_key_data_from_private_key_data(&[0x2a; 32])`.
        val publicKeyHex = "b7acce2ddb11f8cc1aa46e2bafac6eacfa2b732ef192bd636ad8d3a56d649c66"
        val publicKey = ByteArray(32) { index ->
            publicKeyHex.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        deviceBound.storePrivateKey(publicKeyHex, seed)
        val payload = ByteArray(40) { 3 }

        KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            val signed = signer.signWithStoredKeyForTesting(publicKey, keyType = 9, payload)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, signed.code)
            val signature = signed.signature
            assertNotNull("no signature: ${signed.message}", signature)
            assertEquals(5261, signature!!.size)
            assertArrayEquals(
                publicKey,
                MessageDigest.getInstance("SHA-256").digest(signature.copyOfRange(0, 1952)),
            )
        }
        deviceBound.deletePrivateKey(publicKeyHex)
    }

    /**
     * The same for an ML-DSA-65 ECDSA P-384 Hash256 key (type 14), whose private key is 80
     * bytes, the ML-DSA-65 seed and then the P-384 scalar: the 2,001-byte public key goes in
     * front of the 3,405-byte signature, 5,406 bytes in all, and hashes to the key's data.
     */
    @Test
    fun signsAStoredMlDsa65EcdsaP384Hash256KeyWithThePublicKeyInFront() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val keyType = 14
        // `KeyType::ML_DSA_65_ECDSA_P384_HASH256.public_key_data_from_private_key_data` of
        // these 80 bytes.
        val publicKeyHex = "1e9637140bcc5282447a1bba62c46fab92f1edbca47f9f341978d051366b6a8a"
        val publicKey = ByteArray(32) { index ->
            publicKeyHex.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        deviceBound.storePrivateKey(publicKeyHex, ByteArray(80) { 0x2a })

        KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            assertTrue(signer.canSignWith(publicKey, keyType))
            val signed = signer.signWithStoredKeyForTesting(publicKey, keyType, ByteArray(40) { 3 })
            val signature = signed.signature
            assertNotNull("no signature: ${signed.message}", signature)
            assertEquals(5406, signature!!.size)
            assertArrayEquals(
                publicKey,
                MessageDigest.getInstance("SHA-256").digest(signature.copyOfRange(0, 2001)),
            )
        }
        deviceBound.deletePrivateKey(publicKeyHex)
    }

    /**
     * A new identity's ML_DSA_65 key, stored as the registration flows store
     * it: its 32-byte seed under the hex of its whole 1,952-byte public key
     * (`NewIdentityKey.publicKeyHex`), with no breadcrumb anywhere. The signer
     * finds it by the public key bytes Rust asks for, as the IdentityCreate's
     * proof of possession and every later signature ask, and Rust signs it in
     * the key type's scheme: a 3,309-byte ML-DSA-65 signature. The same seed
     * is not offered as a key of another type whose data it is not.
     */
    @Test
    fun signsAStoredMlDsa65SeedFoundByItsWholePublicKey() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val walletId = ByteArray(32) { 0x5D }
        val resolver = MnemonicNative.createResolver(
            object : NativeMnemonicBridge() {
                // A wallet without a BIP-39 passphrase.
                override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

                override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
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
            },
        )
        val pair = try {
            IdentityNative.deriveIdentityKeyOfTypeWithResolver(
                networkOrd = Network.TESTNET.ffiValue,
                walletId = walletId,
                resolverHandle = resolver,
                keyType = 5,
                identityIndex = 0,
                keyIndex = 0,
                expectedPublicKeyData = null,
            )
        } finally {
            MnemonicNative.destroyResolver(resolver)
        }
        val seed = pair[0]
        val publicKey = pair[1]
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        try {
            assertEquals(32, seed.size)
            assertEquals(1952, publicKey.size)
            assertEquals(3904, publicKeyHex.length)
            // The shared DataStore outlives a run.
            deviceBound.deletePrivateKeys(listOf(publicKeyHex))
            deviceBound.storePrivateKey(publicKeyHex, seed, ownerWalletId = walletId)
            assertTrue(deviceBound.hasPrivateKey(publicKeyHex))

            KeystoreSigner(
                storage = deviceBound,
                network = Network.TESTNET,
                biometricGate = null,
                platformAddressDao = database.platformAddressDao(),
            ).use { signer ->
                assertTrue(signer.canSignWith(publicKey, 5))
                val signed = signer.signWithStoredKeyForTesting(publicKey, keyType = 5, ByteArray(40) { 3 })
                assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, signed.code)
                assertEquals("no signature: ${signed.message}", 3309, signed.signature?.size)
                // Asked for as an ML_DSA_44 key, the same bytes name no key the
                // seed is the private key of: refused, not signed.
                val refused = signer.signWithStoredKeyForTesting(publicKey, keyType = 12, ByteArray(40) { 3 })
                assertNull(refused.signature)
                assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
            }
        } finally {
            seed.fill(0)
            deviceBound.deletePrivateKeys(listOf(publicKeyHex))
        }
    }
}
