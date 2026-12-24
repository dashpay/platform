package org.dashfoundation.dashsdk.identity

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** Which key ids [IdentityUpdates] hands to the native update, and in which argument. */
class IdentityUpdatesTest {

    private val browserKey = IdentityPubkey(
        keyId = 3,
        keyType = KeyType.ECDSA_HASH160,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.HIGH,
        pubkeyBytes = ByteArray(20) { 7 },
    )

    private var disabled: List<Int>? = null
    private var external: List<Int>? = null
    private val updates = IdentityUpdates(
        updateIdentityNative = UpdateIdentityNativeCall { _, _, _, disablePublicKeyIds, _, externalKeyIds ->
            disabled = disablePublicKeyIds.toList()
            external = externalKeyIds.toList()
        },
    )

    @Test
    fun `should hand the external key ids to the native update as given`() = runTest {
        updates.update(
            walletHandle = 1,
            identityId = ByteArray(32) { 5 },
            addPublicKeys = listOf(browserKey),
            disablePublicKeyIds = listOf(1),
            signerHandle = 2,
            externalKeyIds = listOf(3),
        )

        assertEquals(listOf(3), external)
        assertEquals(listOf(1), disabled)
    }

    @Test
    fun `should name no external key unless the caller does`() = runTest {
        updates.addKey(walletHandle = 1, identityId = ByteArray(32) { 5 }, key = browserKey, signerHandle = 2)

        assertEquals(emptyList<Int>(), external)
    }
}
