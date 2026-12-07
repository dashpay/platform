package org.dashfoundation.example.ui.voting

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import java.math.BigDecimal
import java.math.MathContext
import java.math.RoundingMode
import java.text.NumberFormat
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus

/** What [EmergencySwitchesScreen] shows. */
sealed interface EmergencySwitchesState {
    /** A read is running. */
    data object Loading : EmergencySwitchesState

    /**
     * The read failed; [message] carries the SDK's error message. Below protocol version 16
     * the network refuses the read.
     */
    data class Failed(val message: String) : EmergencySwitchesState

    /**
     * The statuses as `Sdk.emergencySwitches.statuses()` returned them, in its order. Empty
     * when no switch exists at the protocol version.
     */
    data class Loaded(val statuses: List<EmergencySwitchStatus>) : EmergencySwitchesState
}

/**
 * The emergency switch read of [EmergencySwitchesScreen], held by the screen's back-stack
 * entry so a rotation or a tab switch keeps what was read instead of reading again.
 *
 * The read is keyed by the SDK it goes to, held weakly: a network switch or a devnet edit
 * replaces the SDK, and the screen then reads from the new one. An answer that arrives for an
 * SDK the screen no longer reads from is dropped.
 */
class EmergencySwitchesViewModel : ViewModel() {

    var state by mutableStateOf<EmergencySwitchesState>(EmergencySwitchesState.Loading)
        private set

    private var source: WeakReference<Any>? = null
    private var loadJob: Job? = null
    private var generation = 0

    /**
     * Read the statuses with [read] from [source], the SDK [read] calls, unless they were
     * already read from that same SDK; [force] reads again (Refresh). A new read replaces
     * the one running.
     */
    fun load(
        source: Any,
        force: Boolean = false,
        read: suspend () -> List<EmergencySwitchStatus>,
    ) {
        if (!force && this.source?.get() === source) return
        this.source = WeakReference(source)
        loadJob?.cancel()
        val current = ++generation
        state = EmergencySwitchesState.Loading
        loadJob = viewModelScope.launch {
            val next = try {
                EmergencySwitchesState.Loaded(read())
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                EmergencySwitchesState.Failed("Loading failed: ${e.message ?: e::class.simpleName}")
            }
            if (current == generation) state = next
        }
    }

    /** There is no SDK to read from (it is still being built). */
    fun unavailable() {
        loadJob?.cancel()
        generation++
        source = null
        state = EmergencySwitchesState.Failed("SDK not initialized")
    }
}

/** How a switch stands, as the SDK reports it; chooses the colour of its state line. */
enum class EmergencySwitchCondition { OFF, PAUSED, NOT_PAUSED }

/**
 * One switch's lines on [EmergencySwitchesScreen] (← `EmergencySwitchUI.row` in
 * `EmergencySwitchPresentation.swift`). Every value is the SDK's: `off` and `paused` are
 * decided in Rust (`paused` against the time of the block that answered, never the device
 * clock), and this only words them.
 */
data class EmergencySwitchRow(
    /** The switch's camelCase name as the SDK returned it. */
    val name: String,
    /** [name] in words. */
    val title: String,
    val condition: EmergencySwitchCondition,
    /** "Off since …", "Paused until …" or "Not paused". */
    val state: String,
    /** "Flipped by N of M evonodes (P%)"; see [flipShareText]. */
    val flipped: String,
    val pauseTiers: String,
    /** "Last pause ended …" when the switch is neither off nor paused and was paused before. */
    val lastPause: String?,
) {
    companion object {
        /** [status] worded for [locale], its times in [zone]. */
        fun of(status: EmergencySwitchStatus, locale: Locale, zone: ZoneId): EmergencySwitchRow {
            val condition = when {
                status.off -> EmergencySwitchCondition.OFF
                status.paused -> EmergencySwitchCondition.PAUSED
                else -> EmergencySwitchCondition.NOT_PAUSED
            }
            val state = when (condition) {
                EmergencySwitchCondition.OFF ->
                    status.offSinceMs?.let { "Off since ${formatSwitchTime(it, locale, zone)}" }
                        ?: "Off"
                EmergencySwitchCondition.PAUSED ->
                    status.pausedUntilMs?.let { "Paused until ${formatSwitchTime(it, locale, zone)}" }
                        ?: "Paused"
                EmergencySwitchCondition.NOT_PAUSED -> "Not paused"
            }
            val lastPause = status.pausedUntilMs
                ?.takeIf { condition == EmergencySwitchCondition.NOT_PAUSED }
                ?.let { "Last pause ended ${formatSwitchTime(it, locale, zone)}" }
            return EmergencySwitchRow(
                name = status.emergencySwitch,
                title = switchTitle(status.emergencySwitch),
                condition = condition,
                state = state,
                flipped = flipShareText(status.flippedEvonodes, status.totalEvonodes, locale),
                pauseTiers = "Pause tiers fired: ${status.pauseTiersFired}",
                lastPause = lastPause,
            )
        }
    }
}

/**
 * The header above the switches: all clear, or how many are off and paused (worded as Swift's
 * `EmergencySwitchUI.summaryText` in `EmergencySwitchPresentation.swift`).
 */
data class EmergencySwitchesSummary(val allClear: Boolean, val text: String) {
    companion object {
        /** The summary of [statuses]; null when there is none to sum up. */
        fun of(statuses: List<EmergencySwitchStatus>): EmergencySwitchesSummary? {
            if (statuses.isEmpty()) return null
            val off = statuses.count { it.off }
            val paused = statuses.count { !it.off && it.paused }
            val total = if (statuses.size == 1) "1 switch" else "${statuses.size} switches"
            if (off == 0 && paused == 0) {
                return EmergencySwitchesSummary(
                    allClear = true,
                    text = "All clear: none of the $total is paused or off",
                )
            }
            val parts = listOfNotNull(
                "$off off".takeIf { off > 0 },
                "$paused paused".takeIf { paused > 0 },
            )
            return EmergencySwitchesSummary(
                allClear = false,
                text = "${parts.joinToString(", ")} of $total",
            )
        }
    }
}

/**
 * "Flipped by N of M evonodes (P%)". The share is cut, never rounded up, so it never reads as
 * a share the evonodes have not reached; it is worked out in decimal, as a double times 100
 * would show 29 of 100 as 28.9%. With M 0 (a switch nobody ever voted on keeps no status, so
 * it reads 0 of 0) there is no share to show.
 */
internal fun flipShareText(flipped: Long, total: Long, locale: Locale): String {
    if (total <= 0) {
        return when (flipped) {
            0L -> "No evonode has flipped it"
            1L -> "Flipped by 1 evonode"
            else -> "Flipped by $flipped evonodes"
        }
    }
    val share = NumberFormat.getPercentInstance(locale).apply {
        maximumFractionDigits = 1
        roundingMode = RoundingMode.DOWN
    }.format(BigDecimal.valueOf(flipped).divide(BigDecimal.valueOf(total), MathContext.DECIMAL64))
    val evonodes = if (total == 1L) "evonode" else "evonodes"
    return "Flipped by $flipped of $total $evonodes ($share)"
}

/**
 * A camelCase switch name in words, "stopTransfersToCore" as "Stop Transfers To Core": a
 * generic transform, so a switch a later protocol version adds is shown without an app change.
 */
internal fun switchTitle(name: String): String =
    name.replace(CAMEL_CASE_BOUNDARY, " ").replaceFirstChar { it.titlecase(Locale.ROOT) }

private val CAMEL_CASE_BOUNDARY = Regex("(?<=[a-z0-9])(?=[A-Z])")

/** [ms] since the Unix epoch as a date and time of [locale] in [zone], the zone named. */
internal fun formatSwitchTime(ms: Long, locale: Locale, zone: ZoneId): String {
    val time = Instant.ofEpochMilli(ms).atZone(zone)
    val dateTime = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
        .withLocale(locale)
        .format(time)
    val zoneName = DateTimeFormatter.ofPattern("zzz", locale).format(time)
    return "$dateTime $zoneName"
}
