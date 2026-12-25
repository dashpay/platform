package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Decoding of the JSON `rs-unified-sdk-jni/src/shield_p2pqkh.rs` returns; its own test pins the same text. */
@RunWith(RobolectricTestRunner::class)
class ShieldedShieldPreflightTest {
    @Test
    fun shouldDecodeWhatTheAccountCanShield() {
        val json = """{"canShield":true,"accountBalanceCredits":100,"usableBalanceCredits":90,""" +
            """"feeReserveCredits":20,"maxShieldableCredits":70,"reason":null}"""
        assertEquals(ShieldedShieldPreflight(true, 100, 90, 20, 70, null), ShieldedShieldPreflight.decode(json))
    }

    @Test
    fun shouldDecodeWhyTheAccountCannotShield() {
        val json = """{"canShield":false,"accountBalanceCredits":5,"usableBalanceCredits":0,""" +
            """"feeReserveCredits":20,"maxShieldableCredits":0,"reason":"too little"}"""
        assertEquals(ShieldedShieldPreflight(false, 5, 0, 20, 0, "too little"), ShieldedShieldPreflight.decode(json))
    }
}
