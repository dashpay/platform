package org.dashfoundation.dashsdk.tokens

import org.json.JSONException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The JSON `rs-unified-sdk-jni/src/dashpay.rs` emits for an invitation's claim
 * status and amount check. A payload missing a field throws: no amount and no
 * verdict is made up.
 */
@RunWith(RobolectricTestRunner::class)
class InvitationClaimStatusTest {
    private val id = "07".repeat(32)

    private fun json(claimedByThisWallet: String) =
        """{"prospectiveIdentityId":"$id","amountDuffs":480000,"isInstant":true,""" +
            """"isChainLocked":false,"alreadyClaimed":true,"claimedByThisWallet":$claimedByThisWallet}"""

    @Test
    fun shouldDecodeAClaimStatusWithWhoseClaimItWas() {
        for ((text, expected) in listOf("true" to true, "false" to false, "null" to null)) {
            assertEquals(
                InvitationClaimStatus(
                    prospectiveIdentityIdHex = id,
                    amountDuffs = 480_000L,
                    isInstant = true,
                    isChainLocked = false,
                    alreadyClaimed = true,
                    claimedByThisWallet = expected,
                ),
                InvitationClaimStatus.fromJson(json(text)),
            )
        }
    }

    @Test
    fun shouldDecodeAnAmountCheck() {
        assertEquals(
            InvitationAmountCheck(estimatedDuffs = 514_611L, mayBeTooSmall = true),
            InvitationAmountCheck.fromJson("""{"estimatedDuffs":514611,"mayBeTooSmall":true}"""),
        )
    }

    @Test
    fun shouldRefuseAPayloadThatMissesAField() {
        assertThrows(JSONException::class.java) { InvitationClaimStatus.fromJson("{}") }
        assertThrows(JSONException::class.java) {
            InvitationAmountCheck.fromJson("""{"estimatedDuffs":514611}""")
        }
    }
}
