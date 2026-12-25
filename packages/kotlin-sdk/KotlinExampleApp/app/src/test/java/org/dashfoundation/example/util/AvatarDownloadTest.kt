package org.dashfoundation.example.util

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.SocketTimeoutException
import java.net.URL
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** [downloadAvatar] against a fake connection: no network. */
class AvatarDownloadTest {
    private class FakeConnection(
        url: URL,
        private val status: Int = 200,
        private val body: () -> InputStream,
    ) : HttpURLConnection(url) {
        @Volatile
        var disconnected = false

        override fun getResponseCode(): Int = status
        override fun getInputStream(): InputStream = body()
        override fun connect() = Unit
        override fun disconnect() {
            disconnected = true
        }

        override fun usingProxy(): Boolean = false
    }

    private lateinit var connection: FakeConnection

    private fun download(
        url: String = LINK,
        status: Int = 200,
        totalTimeoutMillis: Long = AVATAR_TOTAL_TIMEOUT_MILLIS,
        body: () -> InputStream,
    ): ByteArray = runBlocking {
        downloadAvatar(url, totalTimeoutMillis) { opened ->
            FakeConnection(opened, status, body).also { connection = it }
        }
    }

    private fun failure(
        url: String = LINK,
        status: Int = 200,
        totalTimeoutMillis: Long = AVATAR_TOTAL_TIMEOUT_MILLIS,
        body: () -> InputStream = { ByteArrayInputStream(ByteArray(1)) },
    ): String = assertThrows(AvatarDownloadException::class.java) {
        download(url, status, totalTimeoutMillis, body)
    }.message.orEmpty()

    @Test
    fun `should return the image bytes within the timeouts`() {
        val image = ByteArray(40_000) { it.toByte() }

        assertArrayEquals(image, download { ByteArrayInputStream(image) })
        assertEquals(AVATAR_TIMEOUT_MILLIS, connection.connectTimeout)
        assertEquals(AVATAR_TIMEOUT_MILLIS, connection.readTimeout)
        assertTrue(connection.instanceFollowRedirects)
        assertTrue(connection.disconnected)
    }

    @Test
    fun `should accept an image of the largest size and refuse one byte more`() {
        assertEquals(AVATAR_MAX_BYTES, download { ByteArrayInputStream(ByteArray(AVATAR_MAX_BYTES)) }.size)

        assertEquals(
            "Avatar download failed: the image is larger than 1048576 bytes. Nothing was sent.",
            failure { ByteArrayInputStream(ByteArray(AVATAR_MAX_BYTES + 1)) },
        )
        assertTrue(connection.disconnected)
    }

    @Test
    fun `should name the status and server of a refused download`() {
        assertEquals(
            "Avatar download failed: HTTP status 404 from example.org. Nothing was sent.",
            failure(status = 404),
        )
        assertTrue(connection.disconnected)
    }

    @Test
    fun `should refuse a redirect the connection did not follow`() {
        assertEquals(
            "Avatar download failed: example.org redirects to a link that cannot be followed. Nothing was sent.",
            failure(status = 302),
        )
    }

    @Test
    fun `should give the reason of a failed connection`() {
        assertEquals(
            "Avatar download failed: Read timed out. Nothing was sent.",
            failure { throw SocketTimeoutException("Read timed out") },
        )
        assertEquals("Avatar download failed: IOException. Nothing was sent.", failure { throw IOException() })
    }

    @Test
    fun `should stop a server that keeps trickling bytes`() {
        val trickle = object : InputStream() {
            override fun read(): Int = 0
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                Thread.sleep(5)
                return 1
            }
        }

        assertEquals(
            "Avatar download failed: it took longer than 1 seconds. Nothing was sent.",
            failure(totalTimeoutMillis = 1_000) { trickle },
        )
        assertTrue(connection.disconnected)
    }

    @Test
    fun `should close a stalled connection when cancelled`() {
        // A read that ends only when the connection is closed, as a socket's does.
        val reading = CountDownLatch(1)
        val stalled = object : InputStream() {
            override fun read(): Int = 0
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                reading.countDown()
                while (!connection.disconnected) Thread.sleep(1)
                throw IOException("Socket closed")
            }
        }
        runBlocking {
            var failure: Throwable? = null
            val job = launch(Dispatchers.Default) {
                failure = runCatching {
                    downloadAvatar(LINK) { FakeConnection(it, 200) { stalled }.also { opened -> connection = opened } }
                }.exceptionOrNull()
            }
            assertTrue(reading.await(5, TimeUnit.SECONDS))
            withTimeout(5_000) { job.cancelAndJoin() }
            assertTrue("$failure", failure is CancellationException)
        }
    }

    @Test
    fun `should refuse a link the wallet would not show or that gives a secret away`() {
        val longest = LINK + "a".repeat(AVATAR_URL_MAX_BYTES - LINK.length)
        assertNull(avatarUrlProblem(longest))
        assertEquals(AVATAR_URL_TOO_LONG, avatarUrlProblem(longest + "a"))
        assertEquals(AVATAR_URL_HAS_CREDENTIALS, avatarUrlProblem("https://user:pass@example.org/a.png"))
        assertNull(avatarUrlProblem("https://my_bucket.example.org/a.png?size=96"))
    }

    @Test
    fun `should open no connection for a link that is not https`() {
        val refused = listOf(
            "http://example.org/a.png", "file:///a.png", "ipfs://abc/a.png", "example.org/a.png", "HTTPS://example.org/a.png",
            "https:///a.png", "https://", "https://example.org/a b.png", "",
        )
        for (url in refused) {
            assertEquals(url, AVATAR_URL_NOT_HTTPS, avatarUrlProblem(url))
            assertThrows(url, AvatarDownloadException::class.java) {
                runBlocking { downloadAvatar(url) { error("opened $url") } }
            }
        }
    }

    private companion object {
        const val LINK = "https://example.org/a.png"
    }
}
