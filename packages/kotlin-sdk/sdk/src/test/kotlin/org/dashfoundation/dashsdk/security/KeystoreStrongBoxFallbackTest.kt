package org.dashfoundation.dashsdk.security

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.StrongBoxUnavailableException
import android.util.Log
import kotlinx.coroutines.CancellationException
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.shadows.ShadowLog
import java.io.InputStream
import java.io.OutputStream
import java.security.GeneralSecurityException
import java.security.Key
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.KeyPairGeneratorSpi
import java.security.KeyStoreSpi
import java.security.Provider
import java.security.ProviderException
import java.security.PublicKey
import java.security.SecureRandom
import java.security.Security
import java.security.cert.Certificate
import java.security.spec.AlgorithmParameterSpec
import java.util.Collections
import java.util.Date
import java.util.Enumeration
import javax.crypto.KeyGenerator
import javax.crypto.KeyGeneratorSpi
import javax.crypto.SecretKey

/**
 * Pins the StrongBox→TEE key-generation fallback for every alias
 * [KeystoreManager] provisions.
 *
 * A device can advertise StrongBox and still fail generation with something
 * other than [StrongBoxUnavailableException]: codename `rothko` on Android 16
 * throws a plain `ProviderException("Keystore key generation failed")` caused
 * by KeyMint `UNIMPLEMENTED` (-100). That used to escape without the TEE being
 * tried, so no wallet could be created on the device.
 *
 * AndroidKeyStore has no Robolectric provider, so [FakeAndroidKeyStore] stands
 * in for it: it records the real [KeyGenParameterSpec] of each attempt and
 * fails the ones a test chooses. It proves which attempts are made and with
 * which parameters, not how any real KeyMint behaves.
 */
@RunWith(RobolectricTestRunner::class)
class KeystoreStrongBoxFallbackTest {

    private val keystore = FakeAndroidKeyStore()

    @Before
    fun installFakeKeystore() {
        Security.addProvider(keystore)
    }

    @After
    fun removeFakeKeystore() {
        Security.removeProvider(keystore.name)
    }

    // ── Falling back ──────────────────────────────────────────────────

    @Test
    fun unimplementedStrongBoxFallsBackToTeeForEveryAlias() {
        for (alias in GENERATED_ALIASES) {
            keystore.reset { spec -> unimplemented().takeIf { spec.isStrongBoxBacked } }

            KeystoreManager().encrypt(SECRET, alias)

            assertStrongBoxThenTeeWithSameParameters(alias)
        }
    }

    @Test
    fun strongBoxUnavailableStillFallsBackToTeeForEveryAlias() {
        for (alias in GENERATED_ALIASES) {
            keystore.reset { spec ->
                StrongBoxUnavailableException("no StrongBox").takeIf { spec.isStrongBoxBacked }
            }

            KeystoreManager().encrypt(SECRET, alias)

            assertStrongBoxThenTeeWithSameParameters(alias)
        }
    }

    @Test
    fun fallbackKeepsTheLockBindingAndTheAuthenticationGate() {
        // Losing StrongBox is no reason to weaken anything else, and an
        // auth-gated write must not be redirected to the DEVICE_BOUND alias.
        keystore.reset { spec -> unimplemented().takeIf { spec.isStrongBoxBacked } }

        KeystoreManager().encrypt(SECRET)
        val gated = KeystoreManager(KeySecurityPolicy.AUTH_GATED).encryptForIdentityKeys(SECRET)

        assertEquals(KeystoreManager.KEYS_ALIAS_AUTH_GATED, gated.alias)
        val master = keystore.generated.getValue(KeystoreManager.MASTER_ALIAS)
        assertTrue(master.isUnlockedDeviceRequired)
        val identity = keystore.generated.getValue(KeystoreManager.KEYS_ALIAS_AUTH_GATED)
        assertTrue(identity.isUnlockedDeviceRequired)
        assertTrue(identity.isUserAuthenticationRequired)
        assertFalse(KeystoreManager.KEYS_ALIAS_DEVICE_BOUND in keystore.generated)
    }

    @Test
    fun fallbackLogsTheStrongBoxFailure() {
        val failure = unimplemented()
        keystore.reset { spec -> failure.takeIf { spec.isStrongBoxBacked } }

        KeystoreManager().encrypt(SECRET)

        val warning = ShadowLog.getLogsForTag("KeystoreManager").single { it.type == Log.WARN }
        assertSame(failure, warning.throwable)
        assertTrue(warning.msg.contains(KeystoreManager.MASTER_ALIAS))
    }

    @Test
    fun aKeyMadeByTheFallbackIsReusedNotRegenerated() {
        keystore.reset { spec -> unimplemented().takeIf { spec.isStrongBoxBacked } }
        val manager = KeystoreManager()

        val blob = manager.encrypt(SECRET)
        val opened = manager.decrypt(blob)

        assertArrayEquals(SECRET, opened)
        assertEquals("one StrongBox and one TEE attempt, ever", 2, keystore.attempts.size)
    }

    @Test
    fun anIdentityKeyPairMadeByTheFallbackIsReusedNotRegenerated() {
        for (policy in KeySecurityPolicy.entries) {
            keystore.reset { spec -> unimplemented().takeIf { spec.isStrongBoxBacked } }
            val manager = KeystoreManager(policy)

            val first = manager.encryptForIdentityKeys(SECRET)
            val second = manager.encryptForIdentityKeys(SECRET)

            assertEquals(
                "$policy: one StrongBox and one TEE attempt, ever",
                listOf(STRONGBOX, TEE),
                keystore.attempts.map { it.isStrongBoxBacked },
            )
            assertEquals("$policy", first.keyFingerprint, second.keyFingerprint)
            assertArrayEquals("$policy", SECRET, manager.decrypt(first.blob, first.alias))
            assertArrayEquals("$policy", SECRET, manager.decrypt(second.blob, second.alias))
        }
    }

    @Test
    fun aFirstUseThatFailedBeforeLeavesNothingInTheWay() {
        // The upgrade case: earlier attempts failed on both, then one works.
        keystore.reset { unimplemented() }
        val manager = KeystoreManager()
        assertThrows(ProviderException::class.java) { manager.encrypt(SECRET) }

        keystore.reset { spec -> unimplemented().takeIf { spec.isStrongBoxBacked } }

        assertArrayEquals(SECRET, manager.decrypt(manager.encrypt(SECRET)))
    }

    // ── Not falling back ──────────────────────────────────────────────

    @Test
    fun workingStrongBoxNeverTouchesTee() {
        for (alias in GENERATED_ALIASES) {
            keystore.reset { null }

            KeystoreManager().encrypt(SECRET, alias)

            assertEquals(alias, listOf(true), keystore.attempts.map { it.isStrongBoxBacked })
        }
    }

    @Test
    fun errorsThatAreNotKeystoreFailuresPropagateWithoutATeeAttempt() {
        val unrelated = listOf(
            IllegalStateException("unrelated"),
            CancellationException("cancelled"),
        )
        for (error in unrelated) {
            keystore.reset { error }

            val thrown = assertThrows(error.javaClass) { KeystoreManager().encrypt(SECRET) }

            assertSame(error, thrown)
            assertEquals(listOf(true), keystore.attempts.map { it.isStrongBoxBacked })
        }
    }

    // ── Lock-screen rejections ────────────────────────────────────────

    @Test
    fun lockScreenRejectionFromStrongBoxDegradesLockBindingAsBefore() {
        for (alias in listOf(KeystoreManager.MASTER_ALIAS, KeystoreManager.KEYS_ALIAS_DEVICE_BOUND)) {
            keystore.reset { spec -> lockScreenRejection().takeIf { spec.isUnlockedDeviceRequired } }

            KeystoreManager().encrypt(SECRET, alias)

            assertEquals(
                alias,
                listOf(STRONGBOX to LOCK_BOUND, STRONGBOX to UNBOUND),
                keystore.attempts.map { it.isStrongBoxBacked to it.isUnlockedDeviceRequired },
            )
        }
    }

    @Test
    fun lockScreenRejectionFromTeeAfterAStrongBoxFailureDegradesLockBinding() {
        // Attaching the StrongBox failure must not hide the TEE's lock-screen
        // signal from the classifier.
        keystore.reset { spec ->
            when {
                spec.isStrongBoxBacked -> unimplemented()
                spec.isUnlockedDeviceRequired -> lockScreenRejection()
                else -> null
            }
        }

        KeystoreManager().encrypt(SECRET)

        assertEquals(
            listOf(
                STRONGBOX to LOCK_BOUND,
                TEE to LOCK_BOUND,
                STRONGBOX to UNBOUND,
                TEE to UNBOUND,
            ),
            keystore.attempts.map { it.isStrongBoxBacked to it.isUnlockedDeviceRequired },
        )
    }

    @Test
    fun lockScreenRejectionOfTheAuthGatedAliasRedirectsAndNeverDropsTheGate() {
        keystore.reset { spec -> lockScreenRejection().takeIf { spec.isUserAuthenticationRequired } }

        val blob = KeystoreManager(KeySecurityPolicy.AUTH_GATED).encryptForIdentityKeys(SECRET)

        assertEquals(KeystoreManager.KEYS_ALIAS_DEVICE_BOUND, blob.alias)
        val gatedAttempts =
            keystore.attempts.filter { it.keystoreAlias == KeystoreManager.KEYS_ALIAS_AUTH_GATED }
        assertEquals(1, gatedAttempts.size)
        assertTrue(gatedAttempts.single().isUserAuthenticationRequired)
    }

    // ── Both failing ──────────────────────────────────────────────────

    @Test
    fun whenTeeFailsTooItsErrorIsThrownWithTheStrongBoxFailureSuppressed() {
        for (alias in GENERATED_ALIASES) {
            val strongBoxFailure = unimplemented()
            val teeFailure = ProviderException("Keystore key generation failed")
            keystore.reset { spec -> if (spec.isStrongBoxBacked) strongBoxFailure else teeFailure }

            val thrown = assertThrows(ProviderException::class.java) {
                KeystoreManager().encrypt(SECRET, alias)
            }

            assertSame(alias, teeFailure, thrown)
            assertSame(alias, strongBoxFailure, thrown.suppressed.single())
            assertFalse(alias in keystore.generated)
        }
    }

    // ── Helpers ───────────────────────────────────────────────────────

    private fun assertStrongBoxThenTeeWithSameParameters(alias: String) {
        val attempts = keystore.attempts
        assertEquals(alias, listOf(true, false), attempts.map { it.isStrongBoxBacked })
        assertEquals(alias, parametersOf(attempts[0]), parametersOf(attempts[1]))
        assertTrue(alias in keystore.generated)
    }

    /** Every parameter [KeystoreManager] sets, except StrongBox itself. */
    private fun parametersOf(spec: KeyGenParameterSpec): Map<String, Any?> = mapOf(
        "alias" to spec.keystoreAlias,
        "keySize" to spec.keySize,
        "purposes" to spec.purposes,
        "blockModes" to spec.blockModes.toList(),
        "encryptionPaddings" to spec.encryptionPaddings.toList(),
        "digests" to if (spec.isDigestsSpecified) spec.digests.toSet() else null,
        "unlockedDeviceRequired" to spec.isUnlockedDeviceRequired,
        "userAuthenticationRequired" to spec.isUserAuthenticationRequired,
        "userAuthenticationValidity" to spec.userAuthenticationValidityDurationSeconds,
        "userAuthenticationType" to
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) spec.userAuthenticationType else null,
    )

    /** The `rothko` / Android 16 failure, by type name, message and code. */
    private fun unimplemented() = ProviderException(
        "Keystore key generation failed",
        SimulatedKeyStoreException(
            "Not implemented (internal Keystore code: -100 message: " +
                "system/security/keystore2/src/security_level.rs:835 " +
                "Caused by: Error::Km(r#UNIMPLEMENTED))",
            numericErrorCode = -100,
        ),
    )

    /** KeyMint's no-secure-lock-screen rejection (see [KeystoreKeyGenPolicyTest]). */
    private fun lockScreenRejection() = ProviderException(
        "Keystore key generation failed",
        SimulatedKeyStoreException("System error", numericErrorCode = 10309),
    )

    /** `android.security.KeyStoreException` has no public constructor. */
    private class SimulatedKeyStoreException(
        message: String,
        private val numericErrorCode: Int,
    ) : GeneralSecurityException(message) {
        @Suppress("unused") // reflectively invoked by the classifier
        fun getNumericErrorCode(): Int = numericErrorCode
    }

    private companion object {
        val SECRET = "not a real secret".toByteArray()

        /** Every alias [KeystoreManager] can generate a key for. */
        val GENERATED_ALIASES = listOf(
            KeystoreManager.MASTER_ALIAS,
            KeystoreManager.MASTER_ALIAS_UNBOUND,
            KeystoreManager.KEYS_ALIAS_AUTH_GATED,
            KeystoreManager.KEYS_ALIAS_DEVICE_BOUND,
            KeystoreManager.KEYS_ALIAS_DEVICE_BOUND_UNBOUND,
        )

        const val STRONGBOX = true
        const val TEE = false
        const val LOCK_BOUND = true
        const val UNBOUND = false
    }
}

/**
 * JCE provider registered under the name `AndroidKeyStore`. Generates ordinary
 * JDK keys, records each generation attempt's spec, and throws whatever
 * [failure] returns for it.
 */
@Suppress("DEPRECATION") // Provider(String, double, String) is the one on every JDK
private class FakeAndroidKeyStore : Provider("AndroidKeyStore", 1.0, "test double") {

    val attempts = mutableListOf<KeyGenParameterSpec>()
    val generated = mutableMapOf<String, KeyGenParameterSpec>()
    private val storedKeys = mutableMapOf<String, Key>()
    private val storedCertificates = mutableMapOf<String, Certificate>()
    private var failure: (KeyGenParameterSpec) -> Exception? = { null }

    init {
        service("KeyStore", "AndroidKeyStore") { Store() }
        service("KeyGenerator", "AES") { AesGenerator() }
        service("KeyPairGenerator", "RSA") { RsaGenerator() }
    }

    fun reset(failure: (KeyGenParameterSpec) -> Exception?) {
        attempts.clear()
        generated.clear()
        storedKeys.clear()
        storedCertificates.clear()
        this.failure = failure
    }

    private fun service(type: String, algorithm: String, create: () -> Any) {
        putService(
            object : Service(this, type, algorithm, "fake.$type", null, null) {
                override fun newInstance(constructorParameter: Any?): Any = create()
            },
        )
    }

    private fun <T> attempt(spec: KeyGenParameterSpec, generate: () -> T, store: (T) -> Unit): T {
        attempts += spec
        failure(spec)?.let { throw it }
        return generate().also {
            generated[spec.keystoreAlias] = spec
            store(it)
        }
    }

    private inner class AesGenerator : KeyGeneratorSpi() {
        private lateinit var spec: KeyGenParameterSpec

        override fun engineInit(params: AlgorithmParameterSpec, random: SecureRandom?) {
            spec = params as KeyGenParameterSpec
        }

        override fun engineInit(random: SecureRandom?) = throw UnsupportedOperationException()

        override fun engineInit(keysize: Int, random: SecureRandom?) =
            throw UnsupportedOperationException()

        override fun engineGenerateKey(): SecretKey = attempt(
            spec,
            generate = {
                KeyGenerator.getInstance("AES").apply { init(spec.keySize) }.generateKey()
            },
            store = { storedKeys[spec.keystoreAlias] = it },
        )
    }

    private inner class RsaGenerator : KeyPairGeneratorSpi() {
        private lateinit var spec: KeyGenParameterSpec

        override fun initialize(params: AlgorithmParameterSpec, random: SecureRandom?) {
            spec = params as KeyGenParameterSpec
        }

        override fun initialize(keysize: Int, random: SecureRandom?) =
            throw UnsupportedOperationException()

        override fun generateKeyPair(): KeyPair = attempt(
            spec,
            generate = {
                KeyPairGenerator.getInstance("RSA").apply { initialize(spec.keySize) }
                    .generateKeyPair()
            },
            store = {
                storedKeys[spec.keystoreAlias] = it.private
                storedCertificates[spec.keystoreAlias] = PublicKeyCertificate(it.public)
            },
        )
    }

    /**
     * AndroidKeyStore exposes a key pair's public half only through its
     * certificate; [KeystoreManager] reads nothing else from it.
     */
    private class PublicKeyCertificate(private val key: PublicKey) : Certificate("fake") {
        override fun getPublicKey(): PublicKey = key
        override fun getEncoded(): ByteArray = throw UnsupportedOperationException()
        override fun verify(key: PublicKey) = throw UnsupportedOperationException()
        override fun verify(key: PublicKey, sigProvider: String) =
            throw UnsupportedOperationException()

        override fun toString(): String = "PublicKeyCertificate"
    }

    /** The lookups [KeystoreManager] makes. */
    private inner class Store : KeyStoreSpi() {
        override fun engineGetKey(alias: String, password: CharArray?): Key? = storedKeys[alias]
        override fun engineGetCertificate(alias: String): Certificate? = storedCertificates[alias]
        override fun engineDeleteEntry(alias: String) {
            storedKeys.remove(alias)
            storedCertificates.remove(alias)
        }

        override fun engineContainsAlias(alias: String): Boolean = alias in storedKeys
        override fun engineIsKeyEntry(alias: String): Boolean = alias in storedKeys
        override fun engineIsCertificateEntry(alias: String): Boolean = false
        override fun engineAliases(): Enumeration<String> = Collections.enumeration(storedKeys.keys)
        override fun engineSize(): Int = storedKeys.size
        override fun engineLoad(stream: InputStream?, password: CharArray?) = Unit
        override fun engineGetCertificateChain(alias: String): Array<Certificate>? = null
        override fun engineGetCreationDate(alias: String): Date? = null
        override fun engineGetCertificateAlias(cert: Certificate?): String? = null
        override fun engineStore(stream: OutputStream?, password: CharArray?) = Unit
        override fun engineSetKeyEntry(
            alias: String,
            key: Key?,
            password: CharArray?,
            chain: Array<out Certificate>?,
        ) = throw UnsupportedOperationException()

        override fun engineSetKeyEntry(
            alias: String,
            key: ByteArray?,
            chain: Array<out Certificate>?,
        ) = throw UnsupportedOperationException()

        override fun engineSetCertificateEntry(alias: String, cert: Certificate?) =
            throw UnsupportedOperationException()
    }
}
