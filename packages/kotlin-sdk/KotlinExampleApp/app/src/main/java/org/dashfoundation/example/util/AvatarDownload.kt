package org.dashfoundation.example.util

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.MalformedURLException
import java.net.URI
import java.net.URISyntaxException
import java.net.URL

/** The avatar image could not be downloaded; [message] says why and fits a form. */
class AvatarDownloadException(detail: String, cause: Throwable? = null) :
    Exception("Avatar download failed: $detail. Nothing was sent.", cause)

/** Shown when the avatar URL is not an https link. ← Swift, same text. */
const val AVATAR_URL_NOT_HTTPS = "Avatar URL must be an https:// link."

/** Most image bytes accepted. ← Swift `avatarFetchMaxBytes`. */
internal const val AVATAR_MAX_BYTES = 1024 * 1024

/** Longest wait to connect, and for more data. ← Swift `avatarFetchTimeout`. */
internal const val AVATAR_TIMEOUT_MILLIS = 15_000

/** Longest whole download, so a server that trickles bytes cannot hold a save. */
internal const val AVATAR_TOTAL_TIMEOUT_MILLIS = 60_000L

/** Longest avatar URL, in bytes: the wallet shows no avatar for a longer one. */
internal const val AVATAR_URL_MAX_BYTES = 2048

/** Shown when the avatar URL is longer than [AVATAR_URL_MAX_BYTES]. */
const val AVATAR_URL_TOO_LONG = "Avatar URL must be at most $AVATAR_URL_MAX_BYTES bytes long."

/** Shown when the avatar URL carries a user name or password. */
const val AVATAR_URL_HAS_CREDENTIALS =
    "Avatar URL must not contain a user name or password: everyone can read your profile."

/**
 * Why [url] cannot be saved as an avatar, or null when it can. The scheme
 * must be lowercase, as the wallet drops any other from the profiles it reads.
 */
fun avatarUrlProblem(url: String): String? {
    val parsed = httpsUrlOrNull(url)
    return when {
        parsed == null -> AVATAR_URL_NOT_HTTPS
        url.encodeToByteArray().size > AVATAR_URL_MAX_BYTES -> AVATAR_URL_TOO_LONG
        parsed.userInfo != null -> AVATAR_URL_HAS_CREDENTIALS
        else -> null
    }
}

private fun httpsUrlOrNull(url: String): URL? = try {
    // Through URI: it refuses what the contract's `uri` format does, such as a space.
    URI(url).takeIf { url.startsWith("https://") }?.toURL()?.takeIf { it.host.isNotEmpty() }
} catch (_: URISyntaxException) {
    null
} catch (_: IllegalArgumentException) {
    null // no scheme
} catch (_: MalformedURLException) {
    null // a scheme with no handler
}

/**
 * Download the image at [url] and return its raw bytes, for the wallet to
 * compute the profile's `avatarHash` and `avatarFingerprint` from (it also
 * refuses bytes that are no image). Redirects are followed between https
 * links only: Android's [HttpURLConnection] never follows one from https to
 * http. Cancelling closes the connection, so a stalled server holds nothing.
 * ← Swift `fetchAvatarBytes`.
 *
 * @throws AvatarDownloadException when there is no image to use
 */
suspend fun downloadAvatar(
    url: String,
    totalTimeoutMillis: Long = AVATAR_TOTAL_TIMEOUT_MILLIS,
    open: (URL) -> HttpURLConnection = { it.openConnection() as HttpURLConnection },
): ByteArray {
    val source = httpsUrlOrNull(url) ?: throw AvatarDownloadException("the link is not an https:// link")
    val bytes = try {
        withTimeoutOrNull(totalTimeoutMillis) {
            withContext(Dispatchers.IO) {
                val connection = open(source)
                // The only place that disconnects: at the end, and at once when
                // cancelled or out of time, which ends a read that is waiting.
                val closer = launch(start = CoroutineStart.UNDISPATCHED) {
                    try {
                        awaitCancellation()
                    } finally {
                        connection.disconnect()
                    }
                }
                try {
                    connection.connectTimeout = AVATAR_TIMEOUT_MILLIS
                    connection.readTimeout = AVATAR_TIMEOUT_MILLIS
                    val status = connection.responseCode
                    if (status in 300..399) {
                        throw AvatarDownloadException("${source.host} redirects to a link that cannot be followed")
                    }
                    if (status !in 200..299) {
                        throw AvatarDownloadException("HTTP status $status from ${source.host}")
                    }
                    val received = ByteArrayOutputStream()
                    connection.inputStream.use { input ->
                        val buffer = ByteArray(16 * 1024)
                        while (true) {
                            ensureActive()
                            val count = input.read(buffer)
                            if (count < 0) break
                            // Stops here rather than after the whole body.
                            if (received.size() + count > AVATAR_MAX_BYTES) {
                                throw AvatarDownloadException("the image is larger than $AVATAR_MAX_BYTES bytes")
                            }
                            received.write(buffer, 0, count)
                        }
                    }
                    received.toByteArray()
                } catch (e: IOException) {
                    // The closed connection of a cancelled download is no failure.
                    ensureActive()
                    throw e
                } finally {
                    closer.cancel()
                }
            }
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: AvatarDownloadException) {
        throw e
    } catch (e: Exception) {
        throw AvatarDownloadException(e.message ?: e.javaClass.simpleName, e)
    }
    return bytes ?: throw AvatarDownloadException("it took longer than ${totalTimeoutMillis / 1000} seconds")
}
