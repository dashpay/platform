package org.dashfoundation.dashsdk.faucet

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.security.MessageDigest

/**
 * The faucet client's pure parts: the cap.js solver, the challenge bounds, the
 * captcha endpoint check and the error body reading. No network.
 */
class TestnetFaucetTest {

    private fun sha256Hex(text: String): String =
        MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }

    @Test
    fun `should produce the cap js prng output of the Swift algorithm`() {
        // Computed with the Swift SDK's `CapSolver.prng` algorithm (FNV-1a
        // style seed, then xorshift32), unsigned 32-bit throughout.
        assertEquals("a240feb00f42af1b", CapSolver.prng("abc1", 16))
        assertEquals("6e9", CapSolver.prng("token7d", 3))
        assertEquals("4622a677", CapSolver.prng("", 8))
    }

    @Test
    fun `should find the smallest nonce whose digest starts with the target`() = runBlocking {
        val salt = CapSolver.prng("abc1", 16)
        val target = CapSolver.prng("abc1d", 3)

        val nonce = CapSolver.solve(salt, target)

        assertEquals(3897L, nonce)
        assertTrue(sha256Hex(salt + nonce).startsWith(target))
        for (smaller in 0 until nonce) assertFalse(sha256Hex(salt + smaller).startsWith(target))
    }

    @Test
    fun `should accept the live soft challenge and refuse a too expensive one`() {
        TestnetFaucet.checkChallengeSize(c = 100, s = 32, d = 4)
        assertThrows(IllegalArgumentException::class.java) { TestnetFaucet.checkChallengeSize(256, 32, 6) }
        assertThrows(IllegalArgumentException::class.java) { TestnetFaucet.checkChallengeSize(0, 32, 4) }
        assertThrows(IllegalArgumentException::class.java) { TestnetFaucet.checkChallengeSize(1, 257, 4) }
        assertThrows(IllegalArgumentException::class.java) { TestnetFaucet.checkChallengeSize(1, 32, 7) }
    }

    @Test
    fun `should trust only an https captcha endpoint on the faucet domain`() {
        assertTrue(TestnetFaucet.isTrustedCapEndpoint("https://cap.thepasta.org/abc/"))
        assertFalse(TestnetFaucet.isTrustedCapEndpoint("http://cap.thepasta.org/abc/"))
        assertFalse(TestnetFaucet.isTrustedCapEndpoint("https://cap.example.org/abc/"))
        assertFalse(TestnetFaucet.isTrustedCapEndpoint("not a url"))
        assertFalse(TestnetFaucet.sameRegistrableDomain("org", "org"))
    }

    @Test
    fun `should read the error detail of a faucet error body`() {
        assertEquals("bad address", TestnetFaucet.errorDetail("""{"detail":{"error":"bad address"}}"""))
        assertEquals("too many", TestnetFaucet.errorDetail("""{"detail":"too many"}"""))
        assertEquals("x".repeat(80), TestnetFaucet.errorDetail("x".repeat(200)))
    }

    @Test
    fun `should fail without a request for an empty address`() = runBlocking {
        assertEquals(
            TestnetFaucetOutcome.Failed("No address available"),
            TestnetFaucet().requestCoreDash("   "),
        )
    }
}
