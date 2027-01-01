package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.hexToBytes

/**
 * Register a DPNS name for an identity — port of `RegisterNameView.swift`.
 * The label is availability-checked (debounced) via
 * `sdk.dpns.checkAvailability`; registration itself calls the single wallet
 * FFI entry `platform_wallet_register_dpns_name_with_signer` (the watch-only
 * capable path the Swift `registerDpnsName` uses) through
 * `IdentityRegistration.registerDpnsName`.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RegisterNameScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }

    var label by remember { mutableStateOf("") }
    // The answer of the FFI availability check for the current label; null
    // while it is pending, after a label change, and after a registration
    // (the label just registered is no longer available).
    var availability by remember { mutableStateOf<NameAvailability?>(null) }
    // Bumped on every edit, so the check runs again even when an edit and
    // its undo reach the field before the screen redraws (same label key).
    var editRevision by remember { mutableIntStateOf(0) }
    // Normalized labels (Rust's `normalizedLabel`) submitted successfully
    // from this screen: a second preorder for one of them would be paid
    // and then refused (the domain or contest entry already exists).
    val submittedThisVisit = remember { mutableStateListOf<String>() }
    // Contested-ness of the entered label, decided by the FFI (`isContested`
    // in the `dash_sdk_dpns_check_availability` JSON) — ← RegisterNameView's
    // `isNameContested` (`dash_sdk_dpns_is_contested_username`). Drives the
    // contest warning + the contested success wording.
    var isContested by remember { mutableStateOf(false) }
    // What joining the contest of the name above costs now, and how often it was asked again.
    var contestFund by remember { mutableStateOf<ContestFund?>(null) }
    var contestFundReads by remember { mutableIntStateOf(0) }
    var isSubmitting by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var success by remember { mutableStateOf<String?>(null) }

    // Debounced availability check (300ms) — ← RegisterNameView's async check.
    LaunchedEffect(label, editRevision) {
        availability = null
        isContested = false
        // A new label starts a new registration: drop the previous one's
        // success line, which also held the Register button disabled.
        success = null
        if (label.isBlank()) return@LaunchedEffect
        delay(300)
        val activeSdk = sdk ?: return@LaunchedEffect
        val queried = label.trim()
        val checked = try {
            parseNameAvailability(queried, activeSdk.dpns.checkAvailability(queried))
        } catch (e: CancellationException) {
            // The label changed while the check ran: publish nothing for
            // the old label.
            throw e
        } catch (e: Exception) {
            NameAvailability(queried, "Check failed: ${e.message}", available = false)
        }
        val shown = nameAvailabilityForVisit(checked, submittedThisVisit.toSet())
        isContested = shown.isContested
        availability = shown
    }

    // The fund to join the contest (← RegisterNameView's `loadContestFund`),
    // read for the label the check called contested.
    LaunchedEffect(availability, contestFundReads, sdk) {
        contestFund = null
        val checked = availability?.takeIf { it.isContested } ?: return@LaunchedEffect
        val activeSdk = sdk ?: return@LaunchedEffect
        contestFund = readContestFund(checked.label) { activeSdk.dpns.contestFundToJoin(it) }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Register Name") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Name") {
                OutlinedTextField(
                    value = label,
                    onValueChange = {
                        val edited = it.trim()
                        // Drop the old answer in the same event as the
                        // edit, before any recomposition, so a tap that
                        // lands in between cannot use it for the new label.
                        if (edited != label) {
                            availability = null
                            editRevision++
                        }
                        label = edited
                    },
                    label = { Text("Label (without .dash)") },
                    singleLine = true,
                    // Held while a registration runs, so its result always
                    // belongs to the label shown.
                    enabled = !isSubmitting,
                    modifier = Modifier.fillMaxWidth().testTag("registerName.label"),
                )
                availability?.let {
                    Text(
                        it.text,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (it.available) {
                            MaterialTheme.colorScheme.primary
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                        modifier = Modifier.padding(top = 6.dp).testTag("registerName.availability"),
                    )
                }
            }

            // Contest status — ← RegisterNameView's "Contest Status"
            // section. Contested-ness comes from the FFI availability check
            // (`isContested`); the drill-in reads live vote state.
            if (label.isNotBlank()) {
                FormSection(title = "Contest Status") {
                    Text(
                        if (isContested) "Contested" else "Regular",
                        style = MaterialTheme.typography.bodyMedium,
                        color = if (isContested) {
                            MaterialTheme.colorScheme.tertiary
                        } else {
                            MaterialTheme.colorScheme.primary
                        },
                        modifier = Modifier.testTag("registerName.contestStatus"),
                    )
                    androidx.compose.material3.TextButton(
                        onClick = {
                            navController.navigate(
                                org.dashfoundation.example.navigation.ContestDetail(
                                    contestName = label,
                                    identityIdHex = identityIdHex,
                                ),
                            )
                        },
                        modifier = Modifier.testTag("registerName.viewContest"),
                    ) {
                        Text("View Contest Details")
                    }
                }
            }

            // Contest warning — ← RegisterNameView's "Contest Warning"
            // section, shown only for contested labels. Registration still
            // goes through the same single wallet FFI entry; Platform routes
            // a contested name through preorder + a masternode-vote contest.
            if (isContested && label.isNotBlank()) {
                FormSection(title = "Contested Name") {
                    Text(
                        "This name is under 20 characters with only letters " +
                            "(a-z), digits (0, 1), and hyphens. It requires a " +
                            "masternode vote contest to register.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("registerName.contestWarning"),
                    )
                    LabeledContent(
                        "Fund to join",
                        contestFundText(contestFund),
                        modifier = Modifier.testTag("dpnsContestFundToJoin"),
                    )
                    if (contestFund is ContestFund.Failed) {
                        androidx.compose.material3.TextButton(
                            onClick = { contestFundReads++ },
                            modifier = Modifier.testTag("dpnsContestFundToJoin.retry"),
                        ) { Text("Read Again") }
                    }
                }
            }

            success?.let {
                Text(
                    it,
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.testTag("registerName.success"),
                )
            }

            SubmitButton(
                text = "Register",
                isLoading = isSubmitting,
                // ← RegisterNameView's `.disabled(!isValidUsername ||
                // isAvailable != true || isRegistering)`: only a label the
                // FFI check reported available can be paid for.
                // A contested name also waits for its fund: without a stated
                // maximum Rust would pay whatever the contest costs at signing.
                enabled = canRegisterName(label, availability, isSubmitting) &&
                    contestFundAllowsRegistration(availability, contestFund),
                modifier = Modifier.fillMaxWidth().testTag("registerName.submit"),
            ) {
                // The button may still be drawn enabled from an earlier
                // frame: ask again at the tap, against the live label.
                val checked = availability
                if (checked == null || !canRegisterName(label, checked, isSubmitting) ||
                    !contestFundAllowsRegistration(checked, contestFund)
                ) {
                    return@SubmitButton
                }
                // The most the registration pays into its contest is the fund shown.
                // When the contest grew past it meanwhile, Platform refuses the
                // registration instead of charging more.
                val maxContestFund = maxContestFund(checked, contestFund)
                val mgr = manager ?: run { error = "No active wallet manager"; return@SubmitButton }
                // The label and contested-ness the availability check
                // covered, taken at the tap: the field is locked from here
                // (isSubmitting), so nothing typed later can be submitted.
                val checkedLabel = checked.label
                val checkedContested = checked.isContested
                isSubmitting = true
                // The owning wallet drives the signer; resolve it from the
                // identity's stored walletId.
                scope.launch {
                    try {
                        val identity = container.database.identityDao().getByIdentityId(idBytes)
                        val walletId = identity?.walletId
                        val wallet = walletId?.let { mgr.wallet(it) }
                        if (wallet == null) {
                            error = "This identity has no wallet on this device — DPNS registration " +
                                "needs the owning wallet's signer."
                            return@launch
                        }
                        val full = mgr.identityRegistration.registerDpnsName(
                            walletHandle = wallet.handle,
                            identityId = idBytes,
                            label = checkedLabel,
                            signerHandle = mgr.signerHandle,
                            maxContestFund = maxContestFund,
                        )
                        // ← RegisterNameView.registerName's contested vs.
                        // direct success wording. A contested name only
                        // *starts* a masternode-vote contest here; it isn't
                        // owned until the vote resolves.
                        success = if (checkedContested) {
                            val window = if (network == org.dashfoundation.dashsdk.Network.MAINNET) {
                                "14 days"
                            } else {
                                "90 minutes"
                            }
                            "Started contest for $checkedLabel. Awaiting masternode " +
                                "vote — resolution in ~$window. View Contest Details to track."
                        } else {
                            "Registered $full"
                        }
                        // The label is taken now; the next label typed
                        // gets a fresh check, and this one stays blocked.
                        checked.normalizedLabel?.let { submittedThisVisit.add(it) }
                        availability = null
                    } catch (e: Exception) {
                        error = e.message ?: "Registration failed"
                        // The contest may have grown past the fund this attempt stated: read
                        // it again, so another attempt states a fund the person has seen.
                        contestFund = null
                        contestFundReads++
                    } finally {
                        isSubmitting = false
                    }
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/** What a read of the fund to join [label]'s contest answered. */
internal sealed interface ContestFund {
    val label: String

    /** The fund in credits; null when Platform says the name joins no contest. */
    data class Known(override val label: String, val credits: Long?) : ContestFund

    data class Failed(override val label: String, val message: String) : ContestFund
}

/** The fund to join the contest of [label], read with [read] (`Dpns.contestFundToJoin`). */
internal suspend fun readContestFund(label: String, read: suspend (String) -> Long?): ContestFund = try {
    ContestFund.Known(label, read(label))
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    ContestFund.Failed(label, e.message ?: e.javaClass.simpleName)
}

/** [fund] as the form shows it; null is a read that has not answered. */
internal fun contestFundText(fund: ContestFund?): String = when (fund) {
    null -> "Loading…"
    is ContestFund.Failed -> fund.message
    is ContestFund.Known -> fund.credits?.let { "${formatCredits(it)} ($it credits)" } ?: "None"
}

/**
 * The fund a registration of the checked label states as the most it pays
 * into the contest: the one shown for that label, null for a name that is not
 * contested.
 */
internal fun maxContestFund(availability: NameAvailability?, fund: ContestFund?): Long? =
    (fund as? ContestFund.Known)
        ?.takeIf { availability?.isContested == true && it.label == availability.label }
        ?.credits

/** A contested name is not registered before its fund is shown (← `isWaitingForContestFund`). */
internal fun contestFundAllowsRegistration(availability: NameAvailability?, fund: ContestFund?): Boolean =
    availability?.isContested != true || maxContestFund(availability, fund) != null

/**
 * The availability check's answer for one label: the label it was asked
 * about, the text to show and whether the FFI said it can be registered.
 * [available] is Rust's `available` flag as is; Kotlin adds no rule of its
 * own.
 */
internal data class NameAvailability(
    val label: String,
    val text: String,
    val available: Boolean,
    val isContested: Boolean = false,
    /** Rust's homograph-safe `normalizedLabel`; null when the check gave none. */
    val normalizedLabel: String? = null,
)

/**
 * Read the `dash_sdk_dpns_check_availability` JSON. Anything other than a
 * JSON `"available": true` counts as not available, so a missing or
 * unreadable answer never enables Register.
 */
internal fun parseNameAvailability(label: String, json: String?): NameAvailability {
    if (json == null) return NameAvailability(label, "Unknown", available = false)
    val obj = Json.parseToJsonElement(json).jsonObject
    val available = obj["available"]?.jsonPrimitive?.content == "true"
    // `isContested` is a JSON boolean the FFI computes from the normalized
    // (homograph-safe) label: 3-19 chars, only [a-z0-1-].
    val isContested = obj["isContested"]?.jsonPrimitive?.content == "true"
    val text = when {
        available -> "Available"
        obj["valid"]?.jsonPrimitive?.content == "false" -> "Invalid label"
        else -> obj["message"]?.jsonPrimitive?.content ?: "Taken"
    }
    val normalizedLabel = obj["normalizedLabel"]?.jsonPrimitive?.content
    return NameAvailability(label, text, available, isContested, normalizedLabel)
}

/**
 * [checked] as this screen shows it: a name whose normalized label was
 * already submitted from this screen is not offered again (Rust's check
 * still calls it available until the domain lands, or for good when a
 * contest entry holds it), while a genuinely different name is.
 */
internal fun nameAvailabilityForVisit(
    checked: NameAvailability,
    submittedThisVisit: Set<String>,
): NameAvailability =
    if (checked.available && checked.normalizedLabel != null &&
        checked.normalizedLabel in submittedThisVisit
    ) {
        checked.copy(text = "Already submitted from this screen", available = false)
    } else {
        checked
    }

/**
 * Register is offered only for a non-blank label the check reported
 * available, and only while that answer is about the label now entered.
 */
internal fun canRegisterName(
    label: String,
    availability: NameAvailability?,
    isSubmitting: Boolean,
): Boolean = label.isNotBlank() &&
    availability?.available == true &&
    availability.label == label.trim() &&
    !isSubmitting
