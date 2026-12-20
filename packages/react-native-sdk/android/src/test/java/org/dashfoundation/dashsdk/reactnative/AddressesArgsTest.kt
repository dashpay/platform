package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

/**
 * The Platform address area's argument readers: arrays of objects, an
 * array field of an object argument, byte-sized numbers and fixed-length
 * hashes. Every refusal is a BridgeException naming the argument by path,
 * never its value.
 */
class AddressesArgsTest {

    private val hash = "11".repeat(20)
    private val hashBytes = ByteArray(20) { 0x11 }

    private fun refused(expected: String, read: () -> Unit) {
        try {
            read()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    @Test
    fun `should read credit outputs from an array of objects`() {
        val outputs = AddressesArgs.creditOutputs(
            JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", hash.uppercase(), "credits", "1000")),
            "outputs",
        )

        assertEquals(1, outputs.size)
        assertEquals(0, outputs[0].addressType)
        assertArrayEquals(hashBytes, outputs[0].hash)
        assertEquals(1000L, outputs[0].credits)
    }

    @Test
    fun `should refuse a bad outputs array by index`() {
        refused("outputs is missing") { AddressesArgs.creditOutputs(null, "outputs") }
        refused("outputs[0] is missing") { AddressesArgs.creditOutputs(JavaOnlyArray.of(null), "outputs") }
        refused("outputs[0] must be an object") { AddressesArgs.creditOutputs(JavaOnlyArray.of("x"), "outputs") }
        refused("outputs[1].hash is missing") {
            AddressesArgs.creditOutputs(
                JavaOnlyArray.of(
                    JavaOnlyMap.of("addressType", 0.0, "hash", hash, "credits", "1"),
                    JavaOnlyMap.of("addressType", 0.0, "credits", "1"),
                ),
                "outputs",
            )
        }
    }

    @Test
    fun `should refuse an address type that is not a byte and a hash of another length`() {
        refused("outputs[0].addressType must be a whole number from 0 to 255") {
            AddressesArgs.creditOutputs(
                JavaOnlyArray.of(JavaOnlyMap.of("addressType", 256.0, "hash", hash, "credits", "1")),
                "outputs",
            )
        }
        refused("outputs[0].addressType must be a whole number from 0 to 255") {
            AddressesArgs.creditOutputs(
                JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.5, "hash", hash, "credits", "1")),
                "outputs",
            )
        }
        try {
            AddressesArgs.creditOutputs(
                JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", "11".repeat(21), "credits", "1")),
                "outputs",
            )
            fail("expected a refusal")
        } catch (error: BridgeException) {
            assertEquals(true, error.message?.startsWith("outputs[0].hash"))
            assertFalse(error.message!!.contains("11".repeat(21)))
        }
    }

    @Test
    fun `should read funding recipients from the args field with remainder credits as the SDK's null`() {
        val args = JavaOnlyMap.of(
            "recipients",
            JavaOnlyArray.of(
                JavaOnlyMap.of("addressType", 0.0, "hash", hash, "credits", "remainder"),
                JavaOnlyMap.of("addressType", 0.0, "hash", "22".repeat(20), "credits", "5"),
            ),
        )

        val recipients = AddressesArgs.fundingRecipients(args, "args", "recipients")

        assertNull(recipients[0].credits)
        assertEquals(5L, recipients[1].credits)
        assertArrayEquals(hashBytes, recipients[0].hash)
    }

    @Test
    fun `should refuse a funding recipient whose credits are missing, null or not a string`() {
        fun recipients(vararg credits: Any?) = JavaOnlyMap.of(
            "recipients",
            JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", hash, *credits)),
        )
        refused("args.recipients[0].credits is missing") {
            AddressesArgs.fundingRecipients(recipients(), "args", "recipients")
        }
        refused("args.recipients[0].credits is missing") {
            AddressesArgs.fundingRecipients(recipients("credits", null), "args", "recipients")
        }
        refused("args.recipients[0].credits must be a string") {
            AddressesArgs.fundingRecipients(recipients("credits", 5.0), "args", "recipients")
        }
        refused("args.destinations[0].credits is missing") {
            AddressesArgs.destinationFundings(
                JavaOnlyMap.of("destinations", JavaOnlyArray.of(JavaOnlyMap.of("destination", "00$hash"))),
                "args",
                "destinations",
            )
        }
    }

    @Test
    fun `should refuse a missing or non-array recipients field by path`() {
        refused("args is missing") { AddressesArgs.fundingRecipients(null, "args", "recipients") }
        refused("args.recipients is missing") {
            AddressesArgs.fundingRecipients(JavaOnlyMap.of(), "args", "recipients")
        }
        refused("args.recipients must be an array") {
            AddressesArgs.fundingRecipients(JavaOnlyMap.of("recipients", "x"), "args", "recipients")
        }
        refused("args.recipients[0].credits is not an unsigned decimal string") {
            AddressesArgs.fundingRecipients(
                JavaOnlyMap.of(
                    "recipients",
                    JavaOnlyArray.of(JavaOnlyMap.of("addressType", 0.0, "hash", hash, "credits", "-1")),
                ),
                "args",
                "recipients",
            )
        }
    }

    @Test
    fun `should read destinations of any length as storage bytes`() {
        val credit = AddressesArgs.destinationCredits(
            JavaOnlyArray.of(JavaOnlyMap.of("destination", "02" + "33".repeat(32), "credits", "7")),
            "destinations",
        )
        val funding = AddressesArgs.destinationFundings(
            JavaOnlyMap.of(
                "destinations",
                JavaOnlyArray.of(JavaOnlyMap.of("destination", "00$hash", "credits", "remainder")),
            ),
            "args",
            "destinations",
        )

        assertEquals(33, credit[0].destination.storageBytes.size)
        assertEquals(7L, credit[0].credits)
        assertEquals(21, funding[0].destination.storageBytes.size)
        assertNull(funding[0].credits)
    }

    @Test
    fun `should read byte strings and refuse an element that is not a string`() {
        assertEquals(2, AddressesArgs.byteStrings(JavaOnlyArray.of("00$hash", "ab"), "addresses").size)
        refused("addresses[1] must be a string") {
            AddressesArgs.byteStrings(JavaOnlyArray.of("ab", 1.0), "addresses")
        }
        refused("addresses[0] is not hex") { AddressesArgs.byteStrings(JavaOnlyArray.of("zz"), "addresses") }
    }

    @Test
    fun `should refuse a missing boolean by name`() {
        refused("includeCompacted is missing") { AddressesArgs.boolean(null, "includeCompacted") }
        assertEquals(true, AddressesArgs.boolean(true, "includeCompacted"))
    }
}
