package org.dashfoundation.example.ui.dashpay

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressUpdate
import org.dashfoundation.dashsdk.wallet.DashPaySyncSummary
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.avatarUrlProblem
import org.dashfoundation.example.util.downloadAvatar
import org.dashfoundation.example.util.generateQrBitmap
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.mayHaveGoneThroughMessage
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import java.util.concurrent.atomic.AtomicLong
import org.dashfoundation.example.util.errorMessageWithCode

/**
 * Own DashPay profile — port of `DashPayProfileView.swift` plus its companion
 * editor: read-only display (avatar / name / DPNS / public message / id), the
 * DIP-15 auto-accept QR (via `buildAutoAcceptQr`, rendered with the ZXing
 * `generateQrBitmap` helper), and an inline edit mode calling
 * `createOrUpdateProfile` (doCreate when no profile exists yet).
 *
 * The profile's public payment addresses show read-only below the header
 * and are edited in the edit mode's Payment addresses section, ported from
 * `DashPayPaymentAddressesSection.swift` and the `DashPayProfileEditorView`
 * wiring in `IdentityDetailView.swift`. Each address is Keep by default, so
 * an edit that does not touch them leaves them as published.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DashPayProfileScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }

    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val walletId = identity?.walletId
    val wallet = remember(manager, walletId) { walletId?.let { manager?.wallet(forWalletId = it) } }

    // The profile as the wallet holds it in memory. Only a wallet read is
    // trusted to say whether a profile exists: [profileChecked] is true once
    // it holds the profile, or once a DashPay sync pass has completed with
    // none. The screen asks for that pass itself on a miss, since the app's
    // DashPay sync may be two minutes from its next one. The wallet runs one
    // pass at a time, so the two cannot race.
    var profile by remember { mutableStateOf<DashPayProfile?>(null) }
    var profileExists by remember { mutableStateOf(false) }
    var profileChecked by remember { mutableStateOf(false) }
    var isCheckingProfile by remember { mutableStateOf(false) }
    // The wallet holds a cached profile it cannot read: neither checked nor
    // waiting for a sync, so Edit and Create stay off and the screen says so.
    var profileUnreadable by remember { mutableStateOf(false) }
    // The profile Edit started from: an update sends only the text fields
    // the user changed from it, so it cannot write back stale text.
    var editSnapshot by remember { mutableStateOf<DashPayProfile?>(null) }
    var qrUri by remember { mutableStateOf<String?>(null) }
    var qrError by remember { mutableStateOf<String?>(null) }

    // Encode the QR off the main thread (ZXing is CPU work).
    val qrBitmap by produceState<Bitmap?>(initialValue = null, qrUri) {
        val uri = qrUri
        value = if (uri != null) withContext(Dispatchers.Default) { generateQrBitmap(uri) } else null
    }

    var isEditing by remember { mutableStateOf(false) }
    var displayNameField by remember { mutableStateOf("") }
    var publicMessageField by remember { mutableStateOf("") }
    var avatarUrlField by remember { mutableStateOf("") }
    var isSaving by remember { mutableStateOf(false) }
    var saveError by remember { mutableStateOf<String?>(null) }
    // A save of this identity's profile that is running or may have gone
    // through ([ProfileSaveHolds]): Edit and Save stay off, with this
    // message. Process-wide, so leaving the screen does not drop it.
    val saveHolds by ProfileSaveHolds.holds.collectAsStateWithLifecycle()
    val heldMessage = saveHolds[identityIdHex]?.message
    // Set while a hold is seen, cleared once the profile was read after its
    // release: Edit stays off until then.
    var reloadAfterHold by remember { mutableStateOf(false) }
    // A fresh editor model per edit session, over the profile as it was
    // when Edit was tapped (Swift's `DashPayPaymentAddressEditorModel`).
    var addressEditor by remember { mutableStateOf<DashPayPaymentAddressEditorModel?>(null) }

    LaunchedEffect(addressEditor) {
        val model = addressEditor ?: return@LaunchedEffect
        val w = wallet
        model.start(
            network = manager?.network?.takeIf { w != null },
            loadSupport = w?.let { { it.dashpay.paymentAddressSupport() } },
        )
    }

    // The persisted own profile on this identity's network. Rust does not
    // restore an own profile at launch, so its in-memory copy is empty until
    // a profile sync. This row is shown as the last known profile only until
    // the wallet has checked: it is display only, never a reason to update
    // rather than create, since a profile deleted on Platform leaves it here.
    val persistedOwnRow by remember(idBytes) {
        container.database.dashpayDao().observeProfileByIdentity(idBytes)
    }.collectAsStateWithLifecycle(initialValue = null)
    val persistedOwnProfile = persistedOwnRow?.takeIf { it.networkRaw == identity?.networkRaw }

    // The app's DashPay sync (`PlatformWalletManager.startDashPaySync`), one
    // pass at a time, fetches the own profiles. Reading the wallet again
    // when a pass ends lets the screen follow it.
    val dashPaySyncing by remember(manager) {
        manager?.dashPaySyncIsSyncing ?: MutableStateFlow(false)
    }.collectAsStateWithLifecycle(initialValue = false)

    // A miss counts as "no profile" only after a whole sync pass that
    // started after this screen opened ([OwnProfileChecker]). The wallet
    // cannot yet say whether that pass's fetch failed (#6187).
    val checker = remember(manager, wallet) {
        val w = wallet
        val m = manager
        if (w == null || m == null) {
            null
        } else {
            OwnProfileChecker(
                readProfile = { w.dashpay.getProfile(idBytes) },
                // A failed read is unknown, never a recorded "no pass yet".
                readLastSync = { runCatching { m.dashPayLastSyncUnixSeconds() }.getOrNull() },
                runPass = { runCatching { m.dashPaySyncNow() }.getOrNull() },
            )
        }
    }

    // The checker of the wallet shown now. A read launched in `scope` outlives
    // a wallet or network switch, so it applies its answer only while the
    // checker that issued it is still this one.
    val currentChecker by rememberUpdatedState(checker)

    /** Show [answer] of [from]'s read, unless a read started later already answered. */
    fun applyAnswer(from: OwnProfileChecker, answer: OwnProfileChecker.Answer) {
        if (!from.take(answer)) return
        profileChecked = answer.checked
        profileUnreadable = answer.unreadable
        isCheckingProfile = !answer.checked && !answer.unreadable
        profileExists = answer.raw != null
        profile = parseDashPayProfile(answer.raw)
    }

    /**
     * Read the profile from the wallet. A miss counts as "no profile" only
     * after a sync pass that started after the screen opened has completed.
     * The answer is applied only while [applyIf] holds when it arrives: a
     * read started with the editor closed must not change the mode of a
     * draft opened while it ran.
     */
    suspend fun loadProfile(applyIf: () -> Boolean) {
        val c = checker ?: run {
            if (!applyIf()) return
            // No wallet on the selected network holds this identity (for
            // example after a network switch): nothing is checked, so Edit
            // stays off and the wallet's earlier answer is not reused.
            profileChecked = false
            profileUnreadable = false
            profileExists = false
            profile = null
            return
        }
        val answer = c.read()
        if (applyIf()) applyAnswer(c, answer)
    }

    LaunchedEffect(wallet, dashPaySyncing, persistedOwnProfile?.lastUpdated?.time) {
        if (!isEditing) loadProfile { !isEditing }
    }

    // Until the wallet has answered, read again every two seconds: a pass
    // that finds no profile writes nothing to Room and can run between the
    // one-second samples of the sync status, so neither key above changes.
    // One coroutine per checker: it waits while the screen is checked and
    // polls again whenever it is unchecked, even when a later answer turned
    // it unchecked again before a recomposition (an effect keyed on the flag
    // would see the same keys and stay finished).
    LaunchedEffect(checker) {
        val c = checker ?: return@LaunchedEffect
        c.pollWheneverUnchecked(
            shownStates = snapshotFlow { profileChecked },
            shownChecked = { profileChecked },
        ) { answer ->
            if (!isEditing) applyAnswer(c, answer)
        }
    }

    // A save released its hold (it succeeded or sent nothing), maybe one
    // started by a screen closed since: read the profile again before Edit
    // comes back, so the next edit starts from it.
    LaunchedEffect(heldMessage != null) {
        if (heldMessage != null) {
            reloadAfterHold = true
        } else if (reloadAfterHold) {
            // Dropped if the wallet changed meanwhile: its own effect reads it.
            val issuing = checker
            loadProfile { !isEditing && currentChecker === issuing }
            reloadAfterHold = false
        }
    }

    // What the screen shows: the wallet's profile, or the last known one
    // until the wallet has checked.
    val shownProfile = profile ?: persistedOwnProfile?.takeIf { !profileChecked }?.toDashPayProfile()

    LaunchedEffect(wallet) {
        val w = wallet ?: return@LaunchedEffect
        val m = manager
        if (m != null && qrUri == null && qrError == null) {
            val username = (identity?.mainDpnsName ?: identity?.dpnsName)?.trim().orEmpty()
            try {
                qrUri = w.dashpay.buildAutoAcceptQr(idBytes, username, m.mnemonicResolverHandle)
            } catch (e: Exception) {
                qrError = "Couldn't build the QR: ${e.message ?: "unknown error"}"
            }
        }
    }

    val displayName = shownProfile?.displayName?.trim()?.takeIf { it.isNotEmpty() }
        ?: (identity?.mainDpnsName ?: identity?.dpnsName)
        ?: (Base58.encode(idBytes).take(12) + "…")

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Your Profile") },
                navigationIcon = {
                    TextButton(
                        onClick = { navController.popBackStack() },
                        modifier = Modifier.testTag("dashpay.profile.done"),
                    ) { Text("Done") }
                },
                actions = {
                    TextButton(
                        onClick = {
                            if (!isEditing) {
                                val start = if (profileExists) profile else null
                                editSnapshot = start
                                displayNameField = start?.displayName.orEmpty()
                                publicMessageField = start?.publicMessage.orEmpty()
                                avatarUrlField = start?.avatarUrl.orEmpty()
                                saveError = null
                                addressEditor = DashPayPaymentAddressEditorModel(existing = start)
                            } else {
                                addressEditor = null
                                editSnapshot = null
                                // Answers are not applied while editing, so
                                // read the wallet again now: a profile that
                                // could not be read before a create may be
                                // readable, or found, since. Read only, and
                                // dropped if the editor reopened or the
                                // wallet changed meanwhile.
                                val issuing = checker
                                scope.launch { loadProfile { !isEditing && currentChecker === issuing } }
                            }
                            isEditing = !isEditing
                        },
                        enabled = isEditing || profileEditCanOpen(
                            checked = profileChecked,
                            held = heldMessage != null,
                            reloadingAfterHold = reloadAfterHold,
                            saving = isSaving,
                        ),
                        modifier = Modifier.testTag("dashpay.profile.edit"),
                    ) { Text(if (isEditing) "Cancel" else "Edit") }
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
            if (isEditing) {
                FormSection(title = "Edit profile") {
                    OutlinedTextField(
                        value = displayNameField,
                        onValueChange = { displayNameField = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Display name") },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = publicMessageField,
                        onValueChange = { publicMessageField = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Public message") },
                    )
                    OutlinedTextField(
                        value = avatarUrlField,
                        onValueChange = { avatarUrlField = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Avatar URL") },
                        supportingText = { Text("An https:// link to a PNG, JPEG or GIF image of at most 1 MiB") },
                        singleLine = true,
                    )
                    if (editSnapshot != null) {
                        Text(
                            "A published text can be replaced, but not removed: a field you empty keeps " +
                                "what is published.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("dashpay.profile.textsNotRemovable"),
                        )
                    }
                }
                addressEditor?.let { model ->
                    DashPayPaymentAddressEditorSection(
                        model = model,
                        onUseCoreWalletAddress = {
                            scope.launch {
                                model.useCoreWalletAddress(
                                    wallet?.let { w ->
                                        { onIo { w.coreWallet().use { core -> core.nextReceiveAddress(0) } } }
                                    },
                                )
                            }
                        },
                        onUseShieldedWalletAddress = {
                            val m = manager
                            val wid = walletId
                            scope.launch {
                                model.useShieldedWalletAddress(
                                    if (m != null && wid != null) {
                                        { m.prepareShieldedIdentityAddress(wid, idBytes) }
                                    } else {
                                        null
                                    },
                                )
                            }
                        },
                    )
                }
                FormSection {
                    saveError?.let {
                        Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                    }
                    val hasChanges = profileSaveHasChanges(
                        snapshot = editSnapshot,
                        displayName = displayNameField,
                        publicMessage = publicMessageField,
                        avatarUrl = avatarUrlField,
                        addressesChanged = addressEditor?.hasChanges == true,
                    )
                    SubmitButton(
                        text = if (profileExists) "Save" else "Create",
                        isLoading = isSaving,
                        enabled = !isSaving && heldMessage == null && hasChanges && !profileUnreadable &&
                            addressEditor?.hasIncompleteSet != true,
                        modifier = Modifier.fillMaxWidth().testTag("dashpay.profile.save"),
                    ) {
                        val m = manager ?: return@SubmitButton
                        val w = wallet ?: return@SubmitButton
                        val model = addressEditor
                        // Recheck at submit: a wallet fill may have started
                        // since the button was last enabled.
                        if (model?.hasIncompleteSet == true) return@SubmitButton
                        val updates = try {
                            DashPayPaymentAddressKind.entries.associateWith {
                                model?.update(it) ?: DashPayPaymentAddressUpdate.Keep
                            }
                        } catch (e: IllegalStateException) {
                            saveError = e.message
                            return@SubmitButton
                        }
                        // A create sends every filled field. An update sends a
                        // text field only when the user changed it from the
                        // profile Edit started from (null keeps the field as
                        // published), so an address-only edit cannot write
                        // back text another device changed since.
                        val snapshot = editSnapshot
                        val displayNameUpdate = profileTextFieldUpdate(displayNameField, snapshot, snapshot?.displayName)
                        val publicMessageUpdate = profileTextFieldUpdate(publicMessageField, snapshot, snapshot?.publicMessage)
                        val avatarUrlUpdate = profileTextFieldUpdate(avatarUrlField, snapshot, snapshot?.avatarUrl)
                        avatarUrlUpdate?.let(::avatarUrlProblem)?.let {
                            saveError = it
                            return@SubmitButton
                        }
                        // Reserved before the first suspension, so no other
                        // save of this identity can start meanwhile.
                        val running = ProfileSaveHolds.reserve(identityIdHex) ?: return@SubmitButton
                        isSaving = true
                        saveError = null
                        // The wallet this save writes to: answers read for it
                        // are dropped once another wallet is shown.
                        val issuing = checker
                        // The download can take a while: an edit cancelled or a
                        // wallet switched meanwhile sends nothing.
                        val stillWanted = { addressEditor === model && currentChecker === issuing }
                        // Atomic start: a screen closed before the body runs
                        // still reaches `finally`, which releases the reservation.
                        scope.launch(start = CoroutineStart.ATOMIC) {
                            // Set at the paid call; any end before it sent
                            // nothing and releases the reservation.
                            var dispatched = false
                            try {
                                // A new avatar URL needs the image itself: the
                                // wallet computes the hash and fingerprint the
                                // contract wants beside it.
                                val avatarBytes = avatarUrlUpdate?.let { url ->
                                    runWhile(stillWanted) { downloadAvatar(url) } ?: return@launch
                                }
                                // Before a create, ask the wallet again: a sync
                                // pass may have found the profile while the form
                                // was open, and a second create is rejected.
                                if (!profileExists) {
                                    val raw = try {
                                        w.dashpay.getProfile(idBytes)
                                    } catch (e: CancellationException) {
                                        throw e
                                    } catch (e: Exception) {
                                        // Unknown whether a profile exists:
                                        // never create over it.
                                        if (currentChecker !== issuing) return@launch
                                        profileUnreadable = true
                                        profileChecked = false
                                        saveError = PROFILE_UNREADABLE_MESSAGE +
                                            " Your profile was not created."
                                        return@launch
                                    }
                                    if (currentChecker !== issuing) return@launch
                                    val found = parseDashPayProfile(raw)
                                    if (found != null) {
                                        profile = found
                                        profileExists = true
                                        editSnapshot = found
                                        displayNameField = found.displayName.orEmpty()
                                        publicMessageField = found.publicMessage.orEmpty()
                                        avatarUrlField = found.avatarUrl.orEmpty()
                                        addressEditor = DashPayPaymentAddressEditorModel(existing = found)
                                        // The draft is not carried over: Save stays
                                        // off until something is changed again,
                                        // so a second tap cannot pay for an
                                        // update that changes nothing.
                                        saveError = "Your profile was found on Platform while you were editing, " +
                                            "so your changes were not saved. Make them again and save."
                                        return@launch
                                    }
                                }
                                // A screen closed before this point sends
                                // nothing: `finally` releases the reservation.
                                ensureActive()
                                if (!stillWanted()) return@launch
                                dispatched = true
                                try {
                                    // Not cancelled by leaving the screen, so
                                    // the hold follows the call's real outcome.
                                    withContext(NonCancellable) {
                                        w.dashpay.createOrUpdateProfile(
                                            identityId = idBytes,
                                            displayName = displayNameUpdate,
                                            publicMessage = publicMessageUpdate,
                                            avatarUrl = avatarUrlUpdate,
                                            avatarBytes = avatarBytes,
                                            doCreate = !profileExists,
                                            signerHandle = m.signerHandle,
                                            corePaymentAddress = updates.getValue(DashPayPaymentAddressKind.CORE),
                                            platformPaymentAddress = updates.getValue(DashPayPaymentAddressKind.PLATFORM),
                                            shieldedAddress = updates.getValue(DashPayPaymentAddressKind.SHIELDED),
                                        )
                                    }
                                } catch (e: CancellationException) {
                                    // Not this screen leaving (the call is
                                    // non-cancellable): the outcome is unknown.
                                    ProfileSaveHolds.holdUntilRestart(
                                        identityIdHex,
                                        running,
                                        "The profile save stopped before its result arrived. It may have gone through.",
                                    )
                                    throw e
                                } catch (e: Exception) {
                                    if (paymentMayHaveGoneThrough(e)) {
                                        ProfileSaveHolds.holdUntilRestart(identityIdHex, running, mayHaveGoneThroughMessage(e))
                                    } else {
                                        ProfileSaveHolds.release(identityIdHex, running)
                                    }
                                    throw e
                                }
                                ProfileSaveHolds.release(identityIdHex, running)
                                // Dropped if the wallet changed meanwhile, and
                                // so is closing the editor: it may hold the new
                                // wallet's draft by now.
                                loadProfile { currentChecker === issuing }
                                if (currentChecker !== issuing) return@launch
                                addressEditor = null
                                editSnapshot = null
                                isEditing = false
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                if (currentChecker !== issuing) return@launch
                                if (paymentMayHaveGoneThrough(e)) {
                                    // The write may be on Platform and is
                                    // held until the app restarts (above).
                                    // The draft is dropped.
                                    addressEditor = null
                                    editSnapshot = null
                                    isEditing = false
                                } else {
                                    saveError = errorMessageWithCode(e) ?: "Save failed"
                                }
                            } finally {
                                if (!dispatched) ProfileSaveHolds.release(identityIdHex, running)
                                isSaving = false
                            }
                        }
                    }
                }
            } else {
                FormSection {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(vertical = 12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        DashPayAvatar(shownProfile?.avatarUrl, displayName, size = 96.dp)
                        Text(displayName, style = MaterialTheme.typography.titleLarge)
                        (identity?.mainDpnsName ?: identity?.dpnsName)?.let {
                            Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.primary)
                        }
                        shownProfile?.publicMessage?.trim()?.takeIf { it.isNotEmpty() }?.let {
                            Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
                        }
                        when {
                            heldMessage != null -> Text(
                                heldMessage,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                                modifier = Modifier.testTag("dashpay.profile.saveHeld"),
                            )
                            profileUnreadable && wallet != null -> Text(
                                PROFILE_UNREADABLE_MESSAGE,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                                modifier = Modifier.testTag("dashpay.profile.unreadable"),
                            )
                            isCheckingProfile && wallet != null -> Text(
                                "Waiting for the DashPay sync to read your profile…",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.testTag("dashpay.profile.checking"),
                            )
                            !profileChecked && shownProfile != null -> Text(
                                "Last known profile; it may have changed since.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }

            FormSection(title = "Identity") {
                Text(
                    Base58.encode(idBytes),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            if (!isEditing) {
                // Rendered for the identity's own network, never the
                // selected one: a route restored after a network switch
                // still names this identity, and the stored Core and
                // Platform bytes carry no network.
                DashPayPublishedPaymentAddressesSection(
                    profile = shownProfile,
                    network = identity?.networkRaw?.let { raw -> Network.entries.firstOrNull { it.ffiValue == raw } },
                    identifierPrefix = "dashpay.profile.paymentAddress",
                    showsUnpublished = true,
                )
            }

            FormSection(title = "Add me (DIP-15 QR)") {
                val uri = qrUri
                when {
                    uri != null -> {
                        val bitmap = qrBitmap
                        Column(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            if (bitmap != null) {
                                Image(
                                    bitmap = bitmap.asImageBitmap(),
                                    contentDescription = "Auto-accept QR",
                                    modifier = Modifier
                                        .size(200.dp)
                                        .background(Color.White, RoundedCornerShape(12.dp))
                                        .padding(8.dp),
                                )
                            }
                            Text(
                                "Scan to send me a contact request — auto-accepted for 1 hour.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                            Text(
                                uri,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 2,
                                modifier = Modifier.testTag("dashpay.profile.qrURI"),
                            )
                        }
                    }
                    qrError != null -> Text(
                        qrError!!,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.tertiary,
                    )
                    else -> Row(
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                        Text("Generating QR…", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
    }
}

/**
 * The result of [work], or null when [wanted], read from snapshot state,
 * turned false first: [work] is cancelled then.
 */
internal suspend fun <T : Any> runWhile(wanted: () -> Boolean, work: suspend () -> T): T? = coroutineScope {
    val result = async { work() }
    val watch = launch {
        snapshotFlow { wanted() }.first { !it }
        result.cancel()
    }
    try {
        result.await().takeIf { wanted() }
    } catch (e: CancellationException) {
        ensureActive() // the caller itself was cancelled
        null
    } finally {
        watch.cancel()
    }
}

/** What Your Profile shows when the wallet cannot read its cached profile. */
internal const val PROFILE_UNREADABLE_MESSAGE =
    "Your profile could not be read from this wallet, so it cannot be edited here."

/**
 * The value a profile write sends for one text field. A create ([snapshot]
 * null) sends the typed text, or null when empty. An update sends the typed
 * text only when it differs from [before], the field in the profile Edit
 * started from, and null otherwise, which keeps the published value: an
 * update that left the field alone cannot write back text another device
 * changed since. An emptied field also sends null: the SDK cannot remove a
 * published text, and the form says so.
 */
internal fun profileTextFieldUpdate(value: String, snapshot: DashPayProfile?, before: String?): String? {
    val typed = value.trim().ifEmpty { null }
    if (snapshot == null) return typed
    return if (typed != before?.trim()?.ifEmpty { null }) typed else null
}

/**
 * Whether a save would send anything. An update that changes nothing would
 * still be a paid document replacement, and a create ([snapshot] null) with
 * no field filled in is a profile Platform refuses.
 */
internal fun profileSaveHasChanges(
    snapshot: DashPayProfile?,
    displayName: String,
    publicMessage: String,
    avatarUrl: String,
    addressesChanged: Boolean,
): Boolean = addressesChanged ||
    profileTextFieldUpdate(displayName, snapshot, snapshot?.displayName) != null ||
    profileTextFieldUpdate(publicMessage, snapshot, snapshot?.publicMessage) != null ||
    profileTextFieldUpdate(avatarUrl, snapshot, snapshot?.avatarUrl) != null

/**
 * Whether Edit may open a new draft. It waits for the wallet's check (until
 * then it is unknown whether Save creates or updates), for any hold of the
 * identity and the reread after one is released, and for a save of this
 * screen still running after Cancel: that save ends by closing the editor
 * and writing into the draft, so a draft opened before it ends would be lost.
 */
internal fun profileEditCanOpen(checked: Boolean, held: Boolean, reloadingAfterHold: Boolean, saving: Boolean): Boolean =
    checked && !held && !reloadingAfterHold && !saving

/**
 * Reads Your Profile's answer from the wallet: the cached own profile, and
 * whether a miss there may count as "no profile" yet ([OwnProfileCheckGate]).
 * The readers are injected so the polling is testable without JNI.
 */
internal class OwnProfileChecker(
    private val readProfile: suspend () -> String?,
    private val readLastSync: suspend () -> Long?,
    /** Runs one DashPay sync pass now; null when that failed. */
    private val runPass: suspend () -> DashPaySyncSummary? = { null },
) {
    /**
     * The cached profile JSON, and whether the screen may act on it (a hit,
     * or a miss after a pass). [unreadable]: the wallet holds a cached
     * profile it cannot read, which a sync does not change while the
     * published profile stays as it is.
     */
    data class Answer(
        val raw: String?,
        val checked: Boolean,
        val unreadable: Boolean = false,
        /** When its read started among this checker's reads; see [take]. */
        val readOrder: Long = 0,
    )

    private val gate = OwnProfileCheckGate()

    /** This checker had its own pass run, so none is asked for again. */
    @Volatile private var ranPass = false

    /** While it runs, its time stamp is not for the gate: it may have failed. */
    @Volatile private var runningPass = false

    /** That pass had no error, so a miss read after it counts as "no profile". */
    @Volatile private var ownPassCompleted = false
    private val readsStarted = AtomicLong(0)
    private var newestTaken = 0L
    private var takenChecked = false

    /**
     * Whether [answer] may be shown: true, and recorded, unless an answer of
     * a read that started later was already taken. Reads overlap (the poll,
     * a sync-driven read, a reload), and an older one that ends last must
     * not replace a newer answer, such as a readable profile with an
     * unreadable one.
     */
    @Synchronized
    fun take(answer: Answer): Boolean {
        if (answer.readOrder <= newestTaken) return false
        newestTaken = answer.readOrder
        takenChecked = answer.checked
        return true
    }

    /** Whether the newest answer [take] accepted, the one shown, is checked. */
    @Synchronized
    fun shownAnswerChecked(): Boolean = takenChecked

    /**
     * A cached profile the wallet cannot read (a field holding a NUL, say)
     * is unknown: never "no profile", which would offer a second, paid
     * create, and never a sync still pending. The poll goes on, in case the
     * profile is published again in a form the wallet can read.
     */
    suspend fun read(): Answer {
        val order = readsStarted.incrementAndGet()
        // Taken before the read: a miss read while the pass still ran is no answer.
        val afterOwnPass = ownPassCompleted
        val raw = try {
            readProfile()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            return Answer(null, checked = false, unreadable = true, readOrder = order)
        }
        val passed = if (runningPass) gate.passed else gate.observe(readLastSync())
        return Answer(raw, raw != null || afterOwnPass || passed, readOrder = order)
    }

    /**
     * Have a sync pass run, once per checker: it starts after the screen
     * opened, so nothing has to wait for the app's own passes, which are two
     * minutes apart while the state transition stream works. True when it
     * ended without an error; otherwise [OwnProfileCheckGate] still decides,
     * without counting this pass.
     */
    private suspend fun runOwnPass(): Boolean {
        if (ranPass) return false
        runningPass = true
        val summary = try {
            runPass()
        } finally {
            runningPass = false
        } ?: return false
        // No time stamp: the wallet was already in a pass and ran none for us.
        if (summary.syncUnixSeconds == 0L) return false
        ranPass = true
        ownPassCompleted = summary.errors == 0
        if (!ownPassCompleted) gate.skipFailed(summary.syncUnixSeconds)
        return ownPassCompleted
    }

    /**
     * Read now and every [intervalMs], handing each answer to [onAnswer],
     * until the answer shown is checked ([shownChecked]; by default the
     * newest one [take]n), asking once for a sync pass after a miss
     * ([runOwnPass]). Not until this read's own answer is: a newer,
     * unchecked one may have been taken in its place, and with the poll gone
     * nothing would read again.
     */
    suspend fun pollUntilChecked(
        intervalMs: Long = 2_000,
        shownChecked: () -> Boolean = ::shownAnswerChecked,
        onAnswer: (Answer) -> Unit,
    ) {
        while (true) {
            val answer = read()
            onAnswer(answer)
            if (shownChecked()) return
            // A sync does not make an unreadable profile readable.
            if (!answer.unreadable && runOwnPass()) continue
            delay(intervalMs)
        }
    }

    /**
     * [pollUntilChecked] each time [shownStates], whether the screen shows a
     * checked answer, is false, for as long as the caller runs: it waits
     * while the screen is checked and polls again once it is not. One loop
     * per checker, so an answer that turns the screen unchecked again right
     * after a poll ended still starts another.
     */
    suspend fun pollWheneverUnchecked(
        shownStates: Flow<Boolean>,
        intervalMs: Long = 2_000,
        shownChecked: () -> Boolean,
        onAnswer: (Answer) -> Unit,
    ): Nothing {
        while (true) {
            shownStates.first { !it }
            pollUntilChecked(intervalMs, shownChecked, onAnswer)
        }
    }
}

/** What Your Profile shows while a save of the profile runs, also after the screen that started it closed. */
internal const val PROFILE_SAVE_RUNNING_MESSAGE =
    "A profile save is running. Wait for its result before editing again."

/** Added to the message of a save that may have gone through: nothing releases that hold (#6187). */
internal const val PROFILE_SAVE_HELD_UNTIL_RESTART =
    "Editing this profile stays off until the app restarts."

/**
 * Identities whose profile save is running or may have gone through
 * ([paymentMayHaveGoneThrough]), with the message Your Profile shows: Edit
 * and Save stay off, since another save would pay for a second replacement
 * or create. A save reserves its identity before its first suspension and
 * is refused while any hold exists. The reservation is released when the
 * paid call succeeded or sent nothing; after one that may have gone through
 * it stays until the app restarts, since only an identity-scoped wallet
 * check could settle it (#6187). Process-wide, keyed by identity, so leaving
 * the screen does not drop a hold. ← Swift app `DashPayProfileSaveHolds`.
 */
internal object ProfileSaveHolds {
    /** One hold. Compared by identity, so a late release cannot drop a newer hold. */
    class Hold(val message: String)

    private val state = MutableStateFlow<Map<String, Hold>>(emptyMap())
    val holds: StateFlow<Map<String, Hold>> = state

    fun current(identityIdHex: String): Hold? = state.value[identityIdHex]

    /** Reserve [identityIdHex] for a save; null while it holds any hold. */
    fun reserve(identityIdHex: String): Hold? {
        var reserved: Hold? = null
        state.update {
            if (identityIdHex in it) {
                reserved = null
                it
            } else {
                val hold = Hold(PROFILE_SAVE_RUNNING_MESSAGE)
                reserved = hold
                it + (identityIdHex to hold)
            }
        }
        return reserved
    }

    /**
     * Keep [reservation]'s identity held with [message] until the app
     * restarts; nothing if [reservation] is no longer held.
     */
    fun holdUntilRestart(identityIdHex: String, reservation: Hold, message: String) {
        val held = Hold("$message\n$PROFILE_SAVE_HELD_UNTIL_RESTART")
        state.update { if (it[identityIdHex] === reservation) it + (identityIdHex to held) else it }
    }

    /** Drop [reservation]; nothing if it is no longer held. */
    fun release(identityIdHex: String, reservation: Hold) {
        state.update { if (it[identityIdHex] === reservation) it - identityIdHex else it }
    }
}

/**
 * Decides when a miss in the wallet's own-profile cache can count as "no
 * profile": only after a whole DashPay sync pass that started after the
 * screen opened, since a pass queries only the identities it collected when
 * it started (an identity recovered later is not in it).
 *
 * Fed the manager's last completed pass time on every read. The first value
 * is the baseline. Each later change to a new nonzero value is one more pass
 * completed: the first may be the pass that was already running at open, so
 * the second is the first pass that surely started after it. Values are
 * compared for change, not order, so a wall-clock correction still counts,
 * and zero (no pass recorded) is never a completion. A null value is a read
 * that failed: it is ignored, and never becomes the baseline. Once passed
 * it stays passed. To be replaced by the identity-scoped result in #6187.
 */
internal class OwnProfileCheckGate {
    private var lastSeen: Long? = null
    private var changes = 0

    /** Whether a pass started after the first read has completed. */
    val passed: Boolean get() = changes >= 2

    /**
     * The pass that ended at [syncUnixSeconds] ran for this screen and failed,
     * so it is not counted, though the wallet records its time like any other.
     * Passes run one at a time, so the next one surely starts after the
     * screen opened, and is enough.
     */
    fun skipFailed(syncUnixSeconds: Long) {
        lastSeen = syncUnixSeconds
        changes = maxOf(changes, 1)
    }

    /** Record [lastSyncUnixSeconds]; true once a pass started after the first read has completed. */
    fun observe(lastSyncUnixSeconds: Long?): Boolean {
        if (lastSyncUnixSeconds == null) return passed
        val seen = lastSeen
        when {
            seen == null -> lastSeen = lastSyncUnixSeconds
            lastSyncUnixSeconds != 0L && lastSyncUnixSeconds != seen -> {
                lastSeen = lastSyncUnixSeconds
                changes++
            }
        }
        return passed
    }
}
