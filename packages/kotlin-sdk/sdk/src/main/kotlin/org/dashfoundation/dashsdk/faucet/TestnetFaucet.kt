package org.dashfoundation.dashsdk.faucet

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.DeserializationStrategy
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.coroutines.coroutineContext

/**
 * **Dev/QA tool only.** Client for the testnet DASH faucet at
 * `faucet.thepasta.org`. Port of `SwiftDashSDK/Utils/TestnetFaucet.swift`,
 * promoted into the SDK from KotlinExampleApp as the Swift one was from
 * SwiftExampleApp, so apps do not carry drifting copies.
 *
 * A plain `HttpURLConnection` client plus a `cap.js` proof-of-work solver. It
 * does not touch the wallet, Platform or any native code. It lets QA top up
 * a fresh or drained testnet wallet with one tap instead of going through the
 * web faucet.
 *
 * The faucet enforces a `cap.js` captcha: the soft challenge is a small
 * proof-of-work solved on the device off the main thread. The hard challenge
 * returned on a rate limit is too expensive to solve here, so on a rate limit
 * or any other failure the caller falls back to the web faucet ([WEB_URL]).
 */
class TestnetFaucet {
    private val json = Json { ignoreUnknownKeys = true }

    @Serializable
    private data class FaucetStatus(val capEndpoint: String, val coreFaucetAmount: Double)

    @Serializable
    private data class Challenge(val c: Int, val s: Int, val d: Int)

    @Serializable
    private data class ChallengeResponse(val challenge: Challenge, val token: String)

    @Serializable
    private data class RedeemRequest(val token: String, val solutions: List<Long>)

    @Serializable
    private data class RedeemResponse(val success: Boolean, val token: String? = null)

    @Serializable
    private data class FaucetResult(val txid: String? = null)

    @Serializable
    private data class CoreFaucetRequest(val address: String, val capToken: String)

    /**
     * Request testnet DASH to [address]: solve the soft captcha on the device
     * and post to `/api/core-faucet`. Never throws: every failure maps to an
     * outcome. Port of Swift `TestnetFaucet.requestCoreDash(address:)`.
     */
    suspend fun requestCoreDash(address: String): TestnetFaucetOutcome {
        val trimmed = address.trim()
        if (trimmed.isEmpty()) return TestnetFaucetOutcome.Failed("No address available")

        val status = try {
            getJson("$HOST/api/status", FaucetStatus.serializer())
        } catch (e: Exception) {
            return TestnetFaucetOutcome.Failed("Faucet status unavailable: ${e.message}")
        }

        // Only solve against an HTTPS endpoint on the faucet's own registrable
        // domain: a response naming an http:// or foreign URL would otherwise
        // downgrade the exchange (leaking the redeemed capToken) or repoint
        // the requests, which carry the receive address, off the host.
        if (!isTrustedCapEndpoint(status.capEndpoint)) {
            return TestnetFaucetOutcome.Failed("Untrusted captcha endpoint")
        }

        val capToken = try {
            solveCaptcha(status.capEndpoint)
        } catch (e: Exception) {
            return TestnetFaucetOutcome.Failed("Captcha solve failed: ${e.message}")
        }

        return postFaucet(trimmed, capToken, status.coreFaucetAmount)
    }

    /** The cap.js handshake: request a challenge, solve its sub-challenges, redeem. */
    private suspend fun solveCaptcha(capEndpoint: String): String {
        val base = capEndpoint.trimEnd('/')
        val challenge = postJson("$base/challenge", "{}", ChallengeResponse.serializer())
        val c = challenge.challenge.c
        val s = challenge.challenge.s
        val d = challenge.challenge.d
        val token = challenge.token
        checkChallengeSize(c, s, d)

        // Solve every sub-challenge off the main thread, in parallel, under an
        // overall timeout that cancels the solve.
        val solutions: List<Long> = withTimeout(SOLVE_TIMEOUT_MS) {
            coroutineScope {
                (1..c).map { i ->
                    async(Dispatchers.Default) {
                        val salt = CapSolver.prng("$token$i", s)
                        val target = CapSolver.prng("$token${i}d", d)
                        CapSolver.solve(salt, target)
                    }
                }.awaitAll()
            }
        }

        val redeem = postJson(
            "$base/redeem",
            json.encodeToString(RedeemRequest.serializer(), RedeemRequest(token, solutions)),
            RedeemResponse.serializer(),
        )
        val capToken = redeem.token
        require(redeem.success && capToken != null) { "Captcha redeem rejected" }
        return capToken
    }

    /** Post the funding request and map the answer: 200 sent, 429 rate limited, anything else failed. */
    private suspend fun postFaucet(
        address: String,
        capToken: String,
        amount: Double,
    ): TestnetFaucetOutcome = withContext(Dispatchers.IO) {
        try {
            val conn = openPost("$HOST/api/core-faucet")
            val body = json.encodeToString(CoreFaucetRequest.serializer(), CoreFaucetRequest(address, capToken))
            conn.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
            when (val code = conn.responseCode) {
                200 -> {
                    val text = conn.inputStream.bufferedReader().use { it.readText() }
                    val txid = runCatching { json.decodeFromString(FaucetResult.serializer(), text).txid }
                        .getOrNull()
                    if (txid != null) {
                        TestnetFaucetOutcome.Sent(txid, amount)
                    } else {
                        TestnetFaucetOutcome.Failed("Unexpected success payload")
                    }
                }
                429 -> TestnetFaucetOutcome.RateLimited("Rate limited (3/hour per IP). Try the web faucet.")
                else -> {
                    val text = conn.errorStream?.bufferedReader()?.use { it.readText() }.orEmpty()
                    TestnetFaucetOutcome.Failed("Faucet error $code: ${errorDetail(text)}")
                }
            }
        } catch (e: Exception) {
            TestnetFaucetOutcome.Failed("Network error: ${e.message}")
        }
    }

    private suspend fun <T> getJson(url: String, deserializer: DeserializationStrategy<T>): T =
        withContext(Dispatchers.IO) {
            val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = HTTP_TIMEOUT_MS
                readTimeout = HTTP_TIMEOUT_MS
                // A redirect is a failure, never followed: every request goes
                // only to the faucet host it names.
                instanceFollowRedirects = false
            }
            if (conn.responseCode != 200) throw IllegalStateException("status ${conn.responseCode}")
            json.decodeFromString(deserializer, conn.inputStream.bufferedReader().use { it.readText() })
        }

    private suspend fun <T> postJson(url: String, body: String, deserializer: DeserializationStrategy<T>): T =
        withContext(Dispatchers.IO) {
            val conn = openPost(url)
            conn.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
            if (conn.responseCode != 200) throw IllegalStateException("HTTP ${conn.responseCode}")
            json.decodeFromString(deserializer, conn.inputStream.bufferedReader().use { it.readText() })
        }

    private fun openPost(url: String): HttpURLConnection =
        (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = "POST"
            connectTimeout = HTTP_TIMEOUT_MS
            readTimeout = HTTP_TIMEOUT_MS
            doOutput = true
            // Never follow a redirect: the body (the captcha token, the
            // challenge answer, the address) goes only to the host named
            // here, and any other status is a failure.
            instanceFollowRedirects = false
            setRequestProperty("Content-Type", "application/json")
        }

    companion object {
        /** The faucet's web page, the fallback when the API path fails. */
        const val WEB_URL = "https://faucet.thepasta.org/"

        private const val HOST = "https://faucet.thepasta.org"
        private const val HTTP_TIMEOUT_MS = 30_000
        private const val SOLVE_TIMEOUT_MS = 30_000L

        /**
         * The highest expected proof-of-work accepted, `c * 16^d` hashes. The
         * live soft challenge is c=100, d=4 (about 6.6 million); 64 million
         * leaves about ten times headroom while bounding the worst case to a
         * few seconds of parallel hashing. Same bound as the Swift SDK.
         */
        internal const val MAX_EXPECTED_WORK = 64_000_000.0

        /**
         * Refuse a pathological or unsupported challenge before solving it:
         * `c` (sub-challenges) and `s` (salt length) in 1..256, `d`
         * (difficulty) in 1..6, and at most [MAX_EXPECTED_WORK] expected
         * hashes in all. A faucet answer outside these would otherwise pin
         * every core until the timeout.
         */
        internal fun checkChallengeSize(c: Int, s: Int, d: Int) {
            require(c in 1..256 && s in 1..256 && d in 1..6) {
                "Unsupported captcha challenge (c=$c, s=$s, d=$d)"
            }
            val expectedWork = c.toDouble() * Math.pow(16.0, d.toDouble())
            require(expectedWork <= MAX_EXPECTED_WORK) {
                "Captcha challenge too expensive (c=$c, d=$d, expectedWork=${expectedWork.toLong()} > " +
                    "${MAX_EXPECTED_WORK.toLong()})"
            }
        }

        /** Whether [capEndpoint] is an HTTPS URL on the faucet's registrable domain. */
        internal fun isTrustedCapEndpoint(capEndpoint: String): Boolean {
            val url = try {
                URL(capEndpoint)
            } catch (_: Exception) {
                return false
            }
            val host = url.host ?: return false
            return url.protocol == "https" && sameRegistrableDomain(host, URL(HOST).host)
        }

        /**
         * True when two hosts share their registrable domain (the last two DNS
         * labels), e.g. `cap.thepasta.org` and `faucet.thepasta.org`.
         */
        internal fun sameRegistrableDomain(a: String, b: String): Boolean {
            fun base(host: String) = host.split(".").takeLast(2).joinToString(".")
            val baseA = base(a)
            return baseA.contains(".") && baseA == base(b)
        }

        private val detailJson = Json { ignoreUnknownKeys = true }

        /**
         * The readable error of a faucet error body: `detail.error` of
         * `{"detail":{"error":"..."}}`, or a string `detail`, else the first 80
         * characters of the body. Port of Swift `parseErrorDetail(from:)`.
         */
        internal fun errorDetail(body: String): String {
            val root = runCatching { detailJson.parseToJsonElement(body) as? JsonObject }.getOrNull()
            when (val detail = root?.get("detail")) {
                is JsonObject -> (detail["error"] as? JsonPrimitive)?.takeIf { it.isString }?.let { return it.content }
                is JsonPrimitive -> if (detail.isString) return detail.content
                else -> Unit
            }
            return body.take(80)
        }
    }
}

/** Result of a faucet funding attempt: port of Swift `TestnetFaucetOutcome`. */
sealed interface TestnetFaucetOutcome {
    /** Funds were sent: [txid] is the Core transaction id, [amount] the tDASH amount the faucet reports. */
    data class Sent(val txid: String, val amount: Double) : TestnetFaucetOutcome

    /** The faucet rate-limited the request (HTTP 429). */
    data class RateLimited(val message: String) : TestnetFaucetOutcome

    /** Any other failure (network, solve, a non-200 answer). */
    data class Failed(val reason: String) : TestnetFaucetOutcome
}

/** The cap.js proof-of-work solver, bit-identical to `@cap.js/widget`. Port of Swift `CapSolver`. */
internal object CapSolver {
    /**
     * cap.js seeded PRNG: an FNV-1a style seed, then xorshift32. Emits
     * [length] lowercase hex characters. All arithmetic is unsigned 32-bit.
     */
    fun prng(seed: String, length: Int): String {
        var state = 2166136261u
        for (ch in seed) {
            state = state xor ch.code.toUInt()
            val sh = (state shl 1) + (state shl 4) + (state shl 7) + (state shl 8) + (state shl 24)
            state += sh
        }
        val out = StringBuilder()
        while (out.length < length) {
            state = state xor (state shl 13)
            state = state xor (state shr 17)
            state = state xor (state shl 5)
            out.append(state.toLong().toString(16).padStart(8, '0'))
        }
        return out.substring(0, length)
    }

    /**
     * The smallest non-negative nonce such that the lowercase hex of
     * `SHA256(salt + nonce)` starts with [target]. Compares raw digest bytes
     * rather than building the hex string. Checks for cancellation every
     * 65,536 attempts, so the caller's timeout stops a slow solve.
     */
    suspend fun solve(salt: String, target: String): Long {
        val fullBytes = target.length / 2
        val hasNibble = target.length % 2 == 1
        val prefix = ByteArray(fullBytes) { i ->
            ((hexNibble(target[i * 2]) shl 4) or hexNibble(target[i * 2 + 1])).toByte()
        }
        val nibble = if (hasNibble) hexNibble(target[fullBytes * 2]) else 0

        val saltBytes = salt.toByteArray(Charsets.UTF_8)
        val md = MessageDigest.getInstance("SHA-256")
        var nonce = 0L
        while (true) {
            md.reset()
            md.update(saltBytes)
            md.update(nonce.toString().toByteArray(Charsets.UTF_8))
            if (digestHasPrefix(md.digest(), prefix, nibble, hasNibble)) return nonce
            nonce++
            if (nonce and 0xFFFF == 0L) coroutineContext.ensureActive()
        }
    }

    private fun digestHasPrefix(digest: ByteArray, prefix: ByteArray, nibble: Int, hasNibble: Boolean): Boolean {
        for (i in prefix.indices) {
            if (digest[i] != prefix[i]) return false
        }
        if (hasNibble) return ((digest[prefix.size].toInt() and 0xFF) ushr 4) == nibble
        return true
    }

    private fun hexNibble(c: Char): Int = when (c) {
        in '0'..'9' -> c - '0'
        in 'a'..'f' -> c - 'a' + 10
        in 'A'..'F' -> c - 'A' + 10
        else -> 0
    }
}
