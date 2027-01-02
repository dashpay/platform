package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.identity.ContractBounds
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Locale
import java.util.TimeZone

/**
 * How a key's budget and expiry read on the key screens, and how typed DASH and a picked
 * date become protocol units. Ports `SwiftExampleAppTests/KeyLimitsFormattingTests.swift`.
 */
class KeyLimitsFormattingTest {

    @Test
    fun shouldRenderCreditsAsDashWithoutTrailingZeros() {
        assertEquals("1 DASH", KeyLimitsFormatting.dash(100_000_000_000uL))
        assertEquals("0.01 DASH", KeyLimitsFormatting.dash(1_000_000_000uL))
        assertEquals("1.23456789012 DASH", KeyLimitsFormatting.dash(123_456_789_012uL))
        assertEquals("0.00000000001 DASH", KeyLimitsFormatting.dash(1uL))
        assertEquals("0 DASH", KeyLimitsFormatting.dash(0uL))
    }

    @Test
    fun shouldParseDashTextToExactCredits() {
        fun parse(text: String) = KeyLimitsFormatting.credits(text, decimalSeparator = '.')
        assertEquals(100_000_000_000uL, parse("1"))
        assertEquals(1_000_000_000uL, parse("0.01"))
        assertEquals(123_456_789_012uL, parse("1.23456789012"))
        assertEquals(1uL, parse("0.00000000001"))
        assertEquals(50_000_000_000uL, parse(".5"))
        assertEquals(200_000_000_000uL, parse("2."))
        assertEquals(10_000_000_000uL, parse(" 0.1 "))
        // Zero parses: whether it raises anything is Rust's answer.
        assertEquals(0uL, parse("0"))
        // 0.1 + 0.2 in binary floating point is not 0.3; the parser never goes through it.
        assertEquals(30_000_000_000uL, parse("0.3"))
    }

    @Test
    fun shouldParseDashTextAsTheInverseOfTheRendering() {
        for (credits in listOf(0uL, 1uL, 999uL, 1_000_000_000uL, 123_456_789_012uL, 100_000_000_000uL, ULong.MAX_VALUE)) {
            assertEquals(credits, KeyLimitsFormatting.credits(KeyLimitsFormatting.dashNumber(credits), '.'))
        }
    }

    @Test
    fun shouldAcceptTheLocaleDecimalSeparator() {
        assertEquals(50_000_000_000uL, KeyLimitsFormatting.credits("0,5", decimalSeparator = ','))
        assertEquals(50_000_000_000uL, KeyLimitsFormatting.credits("0.5", decimalSeparator = ','))
        assertNull(KeyLimitsFormatting.credits("0,5", decimalSeparator = '.'))
    }

    @Test
    fun shouldNotParseTextThatIsNotAnAmount() {
        for (text in listOf("", " ", ".", "abc", "1.2.3", "-1", "+1", "1e3", "1 000", "0x10", "1.5 DASH", "١")) {
            assertNull("$text must not parse", KeyLimitsFormatting.credits(text, '.'))
        }
    }

    @Test
    fun shouldNotParseAnAmountFinerThanACredit() {
        assertNull(KeyLimitsFormatting.credits("0.000000000001", '.'))
        assertNull(KeyLimitsFormatting.credits("1.000000000000", '.'))
    }

    @Test
    fun shouldNotParseAnAmountPastTheLargestCreditAmount() {
        // u64::MAX credits is 184467440.73709551615 DASH.
        assertEquals(ULong.MAX_VALUE, KeyLimitsFormatting.credits("184467440.73709551615", '.'))
        assertNull(KeyLimitsFormatting.credits("184467440.73709551616", '.'))
        assertNull(KeyLimitsFormatting.credits("184467441", '.'))
        assertNull(KeyLimitsFormatting.credits("99999999999999999999999", '.'))
    }

    @Test
    fun shouldConvertAPickedInstantToMillisecondsOnlyFrom1970() {
        assertEquals(1_700_000_000_500uL, KeyLimitsFormatting.millis(1_700_000_000_500))
        assertEquals(0uL, KeyLimitsFormatting.millis(0))
        assertNull(KeyLimitsFormatting.millis(-1))
    }

    @Test
    fun shouldMoveThePickedDayAndTimeInTheLocalZone() {
        val zone = TimeZone.getTimeZone("Asia/Bangkok") // UTC+7
        // 2023-11-14 22:13:20 UTC is 2023-11-15 05:13:20 in Bangkok.
        val picked = 1_700_000_000_000L
        assertEquals(1_700_006_400_000L, KeyLimitsFormatting.dateUtcMillis(picked, zone)) // 2023-11-15 UTC midnight
        assertEquals(5 to 13, KeyLimitsFormatting.timeOfDay(picked, zone))
        // 2024-01-02 picked: same local time of day, on that day.
        val moved = KeyLimitsFormatting.withDate(picked, 1_704_153_600_000L, zone)
        assertEquals(1_704_153_600_000L, KeyLimitsFormatting.dateUtcMillis(moved, zone))
        assertEquals(5 to 13, KeyLimitsFormatting.timeOfDay(moved, zone))
        // 23:45 local on the same day, seconds cleared.
        val late = KeyLimitsFormatting.withTime(picked, 23, 45, zone)
        assertEquals(23 to 45, KeyLimitsFormatting.timeOfDay(late, zone))
        assertEquals(0L, late % 60_000)
        assertEquals(1_700_006_400_000L, KeyLimitsFormatting.dateUtcMillis(late, zone))
    }

    @Test
    fun shouldLabelTheSyncedTotalAndThePlatformRemainingApart() {
        assertEquals(
            "Last-synced budget 0.01 DASH · 0.004 DASH left on Platform",
            KeyLimitsFormatting.budget(1_000_000_000uL, 400_000_000uL),
        )
        assertEquals("Last-synced budget 0.01 DASH", KeyLimitsFormatting.budget(1_000_000_000uL, null))
    }

    @Test
    fun shouldShowAnExpiryPastTheCalendarAsFutureMilliseconds() {
        val far = ULong.MAX_VALUE
        assertEquals("$far ms after 1970", KeyLimitsFormatting.expiryDate(far))
        assertTrue(KeyLimitsFormatting.expiryRelative(far, 1_700_000_000_000).startsWith("Expires in "))
        assertTrue(KeyLimitsFormatting.expiryRelative((Long.MAX_VALUE.toULong() + 1uL), 0).startsWith("Expires in "))
        // The last instant of year 9999 still renders as a date.
        assertEquals(
            "Dec 31, 9999, 11:59 PM",
            KeyLimitsFormatting.expiryDate(253_402_300_799_999uL, Locale.US, TimeZone.getTimeZone("UTC"))
                .replace('\u202F', ' '),
        )
    }

    @Test
    fun shouldOpenThePickerOnADayInsideItsYearsInEveryTimeZone() {
        val lastUtc = KeyLimitsFormatting.maxPickableMillis(TimeZone.getTimeZone("UTC"))
        for (zoneId in listOf("Pacific/Kiritimati", "UTC", "Etc/GMT+12")) { // UTC+14, UTC, UTC-12
            val zone = TimeZone.getTimeZone(zoneId)
            for (instant in listOf(lastUtc, KeyLimitsFormatting.maxPickableMillis(zone))) {
                val day = java.util.GregorianCalendar(TimeZone.getTimeZone("UTC"), Locale.ROOT).apply {
                    timeInMillis = KeyLimitsFormatting.pickerDateUtcMillis(instant, zone)
                }
                assertTrue(zoneId, day.get(java.util.Calendar.YEAR) in KeyLimitsFormatting.PICKABLE_YEARS)
            }
        }
    }

    @Test
    fun shouldUseTheGregorianYearWhateverTheDefaultLocale() {
        val previous = Locale.getDefault()
        try {
            Locale.setDefault(Locale.forLanguageTag("th-TH"))
            assertEquals(253_402_300_799_999L, KeyLimitsFormatting.maxPickableMillis(TimeZone.getTimeZone("UTC")))
            assertEquals(
                1_700_006_400_000L,
                KeyLimitsFormatting.dateUtcMillis(1_700_000_000_000L, TimeZone.getTimeZone("Asia/Bangkok")),
            )
        } finally {
            Locale.setDefault(previous)
        }
    }

    @Test
    fun shouldEndTheEditableRangeAtTheLastLocalDayOfTheDevice() {
        // 9999-12-31 20:00 UTC is noon on Dec 31 at UTC-8, so it can still be moved later there.
        val dec31Evening = 253_402_286_400_000L
        val pacific = TimeZone.getTimeZone("Etc/GMT+8")
        assertTrue(dec31Evening < KeyLimitsFormatting.maxPickableMillis(pacific))
        assertEquals(253_402_329_599_999L, KeyLimitsFormatting.maxPickableMillis(pacific)) // +8 h
        assertTrue(KeyLimitsFormatting.withTime(dec31Evening, 23, 0, pacific) > dec31Evening)
        // In UTC the same day ends earlier.
        assertEquals(253_402_300_799_999L, KeyLimitsFormatting.maxPickableMillis(TimeZone.getTimeZone("UTC")))
    }

    @Test
    fun shouldMoveADecember30ExpiryToDecember31OfTheLastYearInUtc() {
        val utc = TimeZone.getTimeZone("UTC")
        val dec30Noon = 253_402_171_200_000L // 9999-12-30 12:00 UTC
        val dec31 = KeyLimitsFormatting.withDate(dec30Noon, 253_402_214_400_000L, utc)
        assertEquals(253_402_257_600_000L, dec31) // 9999-12-31 12:00 UTC
        assertTrue(dec31 <= KeyLimitsFormatting.maxPickableMillis(utc))
        assertEquals(253_402_214_400_000L, KeyLimitsFormatting.pickerDateUtcMillis(dec31, utc))
    }

    @Test
    fun shouldStartAtTheLatestExpiryTheNetworkTakes() {
        val day = 24L * 60 * 60 * 1000
        val now = 1_700_000_000_000L
        val last = KeyLimitsFormatting.maxPickableMillis(TimeZone.getTimeZone("UTC"))
        fun start(current: Long, latest: Long?) =
            KeyLimitsFormatting.startingExpiry(current, latest?.toULong(), now, last)

        assertEquals("no bound", now + 35 * day, start(now + 5 * day, null))
        assertEquals("already expired", now + 30 * day, start(now - day, null))
        assertEquals("a bound further away", now + 35 * day, start(now + 5 * day, now + 90 * day))
        val latest = now + 14 * day + 59_999
        assertEquals("the minute the picker shows", latest / 60_000 * 60_000, start(now + 5 * day, latest))
        assertEquals("never before the current expiry", now + 20 * day, start(now + 20 * day, latest))
        assertEquals("an absurd bound", now + 35 * day,
            KeyLimitsFormatting.startingExpiry(now + 5 * day, ULong.MAX_VALUE, now, last))
    }

    @Test
    fun shouldOfferNoDayAfterTheLatestExpiry() {
        val utc = TimeZone.getTimeZone("UTC")
        val lateEvening = 1_700_002_800_000uL // 2023-11-14 23:00 UTC
        val day14 = 1_699_920_000_000L
        val day15 = day14 + 24L * 60 * 60 * 1000
        assertTrue(KeyLimitsFormatting.isDayOffered(day14, lateEvening, utc))
        assertFalse(KeyLimitsFormatting.isDayOffered(day15, lateEvening, utc))
        assertTrue("already the 15th in Tokyo",
            KeyLimitsFormatting.isDayOffered(day15, lateEvening, TimeZone.getTimeZone("Asia/Tokyo")))
        assertTrue("no bound", KeyLimitsFormatting.isDayOffered(day15, null, utc))
        assertTrue("a bound past the picker", KeyLimitsFormatting.isDayOffered(day15, ULong.MAX_VALUE, utc))
    }

    @Test
    fun shouldCountTheExpiryInstantAsExpired() {
        val expiresAt = 1_700_000_000_000uL
        assertFalse(KeyLimitsFormatting.isExpired(expiresAt, 1_699_999_999_999))
        assertTrue(KeyLimitsFormatting.isExpired(expiresAt, 1_700_000_000_000))
    }

    @Test
    fun shouldNameBothDirectionsOfTheExpiry() {
        val expiresAt = 1_700_000_000_000uL
        assertEquals("Expires in 1 hour", KeyLimitsFormatting.expiryRelative(expiresAt, 1_699_996_400_000))
        assertEquals("Expired 2 days ago", KeyLimitsFormatting.expiryRelative(expiresAt, 1_700_172_800_000))
    }

    @Test
    fun shouldRenderTheExpiryDateInTheGivenLocaleAndZone() {
        assertEquals(
            "Nov 14, 2023, 10:13 PM",
            KeyLimitsFormatting.expiryDate(1_700_000_000_000uL, Locale.US, TimeZone.getTimeZone("UTC"))
                .replace(' ', ' '),
        )
    }

    @Test
    fun shouldReadRemainingBudgetsByKeyId() {
        val read = KeyLimitsFormatting.remainingBudgets("""{"5": "1000", "6": null, "4294967295": "18446744073709551615"}""")
        assertEquals(1_000uL, read[5])
        assertTrue(read.containsKey(6))
        assertNull(read[6])
        assertEquals(ULong.MAX_VALUE, read[-1])
        assertTrue(KeyLimitsFormatting.remainingBudgets(null).isEmpty())
    }

    @Test
    fun shouldNameWhatAKeyIsBoundTo() {
        val id = ByteArray(32) { 0x44 }
        val base58 = Base58.encode(id)
        val short = "${base58.take(6)}…${base58.takeLast(6)}"
        assertEquals("Contract $short", KeyLimitsFormatting.bounds(ContractBounds.SingleContract(id)))
        assertEquals(
            "Contract $short, type note",
            KeyLimitsFormatting.bounds(ContractBounds.SingleContractDocumentType(id, "note")),
        )
        assertEquals("Contract group $short", KeyLimitsFormatting.bounds(ContractBounds.ContractGroup(id)))
    }
}
