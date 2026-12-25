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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.RegistrationProgress
import org.dashfoundation.example.services.IdentityKeyPersistence
import org.dashfoundation.example.services.IdentityRegistrationController
import org.dashfoundation.example.services.NewIdentityKeyStore
import org.dashfoundation.example.services.assetlock.IdentityAssetLockRecovery
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.credits.PostQuantumPart
import org.dashfoundation.example.ui.credits.rememberPlatformAccountFunds
import org.dashfoundation.example.ui.wallet.toHexString
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.PlatformAccountFunds
import org.dashfoundation.example.util.ShieldedCreationFallback
import org.dashfoundation.example.util.formatDuffs

/**
 * Create-identity flow — port of `CreateIdentityView.swift`, split into the
 * source-wallet + [FundingSection] + [KeysSection] composables the Swift view
 * factors into. This milestone wires the **wallet-balance (Core-funded)**
 * path plus Platform-address, shielded, and existing-asset-lock funding.
 * Existing-lock recovery selects from Rust's tracked-lock snapshot and
 * submits that exact outpoint; the walletless raw-proof path remains out of
 * scope.
 *
 * Submit sequence (mirrors Swift): provision the new identity (Rust picks the
 * next free identity slot and decides its keys from the network's protocol
 * version; a resume takes the keys at the lock's slot) and persist the keys
 * (the `.preparingKeys` phase), then `coordinator.startRegistration` at that
 * slot with a body that calls the single registration FFI entry point; no
 * orchestration on the Kotlin side. The funding checks that depend on the keys are Rust's:
 * the asset-lock registration refuses an amount below its keys' minimum
 * before any lock is built, and the Platform-address registration picks its
 * own inputs so the first keeps the fee.
 *
 * The Core amount is prefilled once Rust gave the minimum for the keys a new
 * identity registers now (`IdentityRegistration.newIdentityFundingMinimumCredits`),
 * as [coreFundingPrefillDuffs]; until then, and when the network could not
 * be asked, the field holds nothing the app made up.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CreateIdentityScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val protocolVersion by appState.platformProtocolVersion.collectAsStateWithLifecycle()
    // The shielded fixed-denomination set is protocol-version-gated (0.03
    // and 0.25 DASH only exist from v13; 0.3 DASH is retired at v13).
    val shieldedDenominations = shieldedIdentityDenominations(protocolVersion)
    val coordinator = container.registrationCoordinator

    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap<String, ManagedPlatformWallet>())
    }.collectAsStateWithLifecycle()
    val wallets = remember(walletsMap) { walletsMap.values.toList() }

    var selectedWallet by remember(wallets) { mutableStateOf(wallets.firstOrNull()) }
    var fundingSource by remember { mutableStateOf(CreateIdentityFundingSource.CoreBalance) }
    // Empty until the Core prefill (or the user) fills it: see coreFundingPrefillDuffs.
    var amountText by remember { mutableStateOf("") }
    // Whether the user typed an amount; the Core prefill then leaves it alone.
    var amountEdited by remember { mutableStateOf(false) }
    // Rust's minimum for a Core-funded registration; null with no wallet to ask about.
    var coreFundingMinimum by remember { mutableStateOf<CoreFundingMinimum?>(null) }
    val showsCoreFundingMinimum = fundingSource == CreateIdentityFundingSource.CoreBalance
    val coreIncludesDashPayKeys = CreateIdentityFundingSource.CoreBalance.includesDashPayKeys

    // Ask Rust whether a new identity on this network takes the classical
    // DashPay pair (not from protocol version 16, where its keys include the
    // two keys for key exchanges), then for the credits a lock funding the
    // keys a new identity registers now must hold, the pair included when the
    // Core path adds it and Rust says the network takes it. Network calls, run
    // by the SDK on IO; a failure is shown, never replaced by a figure or an
    // answer of the app's own. Asked again when the wallet, the funding source
    // or the DashPay pair changes, as iOS does.
    LaunchedEffect(manager, selectedWallet, showsCoreFundingMinimum, coreIncludesDashPayKeys) {
        if (!showsCoreFundingMinimum) return@LaunchedEffect
        val mgr = manager
        val wallet = selectedWallet
        if (mgr == null || wallet == null) {
            coreFundingMinimum = null
            return@LaunchedEffect
        }
        coreFundingMinimum = CoreFundingMinimum.Loading
        coreFundingMinimum = try {
            val includesDashPayKeys = coreIncludesDashPayKeys &&
                mgr.identityRegistration.newIdentityTakesClassicalDashPayKeys(wallet.handle)
            val credits = mgr.identityRegistration.newIdentityFundingMinimumCredits(
                walletHandle = wallet.handle,
                includeDashPayKeys = includesDashPayKeys,
            )
            CoreFundingMinimum.Known(
                duffs = creditsToDuffsRoundingUp(credits),
                credits = credits,
                includesDashPayKeys = includesDashPayKeys,
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            CoreFundingMinimum.Failed(
                (e as? DashSdkError)?.userMessage?.takeIf { it.isNotBlank() }
                    ?: e.message
                    ?: "The network could not be asked for the minimum.",
            )
        }
    }

    // Prefill the Core amount from Rust's minimum, unless the user typed one.
    // While the minimum is unknown the field is left empty rather than
    // holding a guess (or another source's amount in another unit).
    LaunchedEffect(coreFundingMinimum, fundingSource) {
        if (fundingSource != CreateIdentityFundingSource.CoreBalance || amountEdited) {
            return@LaunchedEffect
        }
        amountText = coreFundingPrefillDuffs(coreFundingMinimum)?.toString().orEmpty()
    }

    // Re-snap a shielded amount when the version-gated set changes (a
    // protocol-version refresh can land after the user picked, retiring
    // the chosen denomination mid-session).
    LaunchedEffect(shieldedDenominations) {
        if (fundingSource == CreateIdentityFundingSource.ShieldedBalance &&
            amountText.toLongOrNull() !in shieldedDenominations.map { it.first }
        ) {
            amountText = shieldedDenominations.first().first.toString()
        }
    }
    var isSubmitting by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var recoveryLocks by remember { mutableStateOf(emptyList<TrackedAssetLock>()) }
    var selectedRecoveryLock by remember { mutableStateOf<TrackedAssetLock?>(null) }
    var recoveryLoadError by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(manager, selectedWallet, fundingSource) {
        recoveryLoadError = null
        recoveryLocks = try {
            val mgr = manager
            val wallet = selectedWallet
            if (mgr == null || wallet == null) emptyList() else {
                IdentityAssetLockRecovery.registrations(
                    mgr.trackedIdentityRecoveryAssetLocks(wallet.walletId),
                )
            }
        } catch (e: Exception) {
            recoveryLoadError = e.message ?: "Failed to load tracked registration locks"
            emptyList()
        }
        selectedRecoveryLock = recoveryLocks.firstOrNull()
    }

    // The slot the wallet picked for a fresh registration that an earlier one
    // holds: shown on hold until its release or another selection.
    var refusedSlot by remember { mutableStateOf<Int?>(null) }
    LaunchedEffect(selectedWallet, fundingSource) { refusedSlot = null }

    val scope = androidx.compose.runtime.rememberCoroutineScope()

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Create Identity") },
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
            FormSection(title = "Source Wallet") {
                if (wallets.isEmpty()) {
                    Text(
                        "No wallets on ${network.displayName}. Create a wallet first.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    AccessiblePicker(
                        label = "Wallet",
                        options = wallets,
                        selected = selectedWallet ?: wallets.first(),
                        optionLabel = { it.walletIdHex.take(12) + "…" },
                        testTag = "createIdentity.sourceWalletPicker",
                        onSelected = { selectedWallet = it },
                    )
                }
            }

            val platformFunds = rememberPlatformAccountFunds(selectedWallet?.walletId)
                .firstOrNull { it.accountIndex == PLATFORM_FUNDING_ACCOUNT }
            FundingSection(
                platformFunds = platformFunds,
                source = fundingSource,
                onSourceChange = { newSource ->
                    fundingSource = newSource
                    // The shielded path spends a FIXED denomination, not a
                    // free-form amount — snap to a valid one when switching in.
                    if (newSource == CreateIdentityFundingSource.ShieldedBalance &&
                        amountText.toLongOrNull() !in
                        shieldedDenominations.map { it.first }
                    ) {
                        amountText = shieldedDenominations.first().first.toString()
                    }
                },
                amountText = amountText,
                onAmountChange = {
                    amountText = it.filter(Char::isDigit)
                    amountEdited = true
                },
                onDenominationChange = { amountText = it.toString() },
                coreFundingMinimum = coreFundingMinimum,
                recoveryLocks = recoveryLocks,
                recoveryLoadError = recoveryLoadError,
                selectedRecoveryLock = selectedRecoveryLock,
                onRecoveryLockChange = { selectedRecoveryLock = it },
                shieldedDenominations = shieldedDenominations,
            )

            KeysSection(
                resumedSlot = selectedRecoveryLock
                    ?.takeIf { fundingSource == CreateIdentityFundingSource.AssetLockResume }
                    ?.registrationIndex,
            )

            val resumeLock = selectedRecoveryLock
                ?.takeIf { fundingSource == CreateIdentityFundingSource.AssetLockResume }
            CreateIdentitySubmitArea(
                coordinator = coordinator,
                walletId = selectedWallet?.walletId,
                identityIndex = resumeLock?.registrationIndex ?: refusedSlot,
                resuming = resumeLock?.let { PaymentFailure.outPoint(it.outpointTxid, it.outpointVout) },
                isSubmitting = isSubmitting,
                canSubmit = selectedWallet != null &&
                    isCreateIdentityFundingAmountValid(
                        fundingSource,
                        amountText.toLongOrNull(),
                        coreFundingMinimum,
                    ) &&
                    (fundingSource != CreateIdentityFundingSource.AssetLockResume ||
                        selectedRecoveryLock != null),
            ) {
                val wallet = selectedWallet ?: return@CreateIdentitySubmitArea
                val submission = createIdentitySubmissionSnapshot(
                    fundingSource = fundingSource,
                    amountText = amountText,
                    selectedRecoveryLock = selectedRecoveryLock,
                ) ?: return@CreateIdentitySubmitArea
                val amount = submission.amount
                if (!isCreateIdentityFundingAmountValid(submission.fundingSource, amount)) {
                    error = "Funding amount must be positive."
                    return@CreateIdentitySubmitArea
                }
                val mgr = manager ?: return@CreateIdentitySubmitArea
                isSubmitting = true
                scope.launch {
                    try {
                        // Freeze and validate the funding prerequisites that do
                        // not depend on the keys BEFORE deriving or persisting
                        // any registration key. The UI remains interactive while
                        // this coroutine runs, but every operation below uses
                        // only `submission`.
                        val shieldedFallbackAddress = if (
                            submission.fundingSource == CreateIdentityFundingSource.ShieldedBalance
                        ) {
                            // Rust names the address type the network credits:
                            // a post-quantum one from protocol version 16,
                            // where a P2PKH fallback is refused.
                            val fallback = ShieldedCreationFallback.of(
                                OwnFundingRecipient.ask(wallet),
                                container.database.platformAddressDao().observeByWallet(wallet.walletId).first(),
                            )
                            when (fallback) {
                                is ShieldedCreationFallback.Use -> fallback.destination.storageBytes
                                is ShieldedCreationFallback.Refuse -> {
                                    error = fallback.reason
                                    return@launch
                                }
                            }
                        } else {
                            null
                        }

                        // Step 1 (`.preparingKeys`): one Rust call decides the
                        // slot and the keys. Fresh funding provisions a new
                        // identity: the wallet picks the next free slot and
                        // holds it, and decides its keys from the network's
                        // protocol version with the classical DashPay pair
                        // after them where the network takes it (below
                        // protocol version 16). Asset-lock resume registers the
                        // keys at the lock's own slot, without the pair
                        // (§ DashPay resume exclusion). Each private key goes to
                        // the Keystore and each row is registered unchanged.
                        // Asking the network for its version blocks, so this
                        // runs on IO inside the SDK call.
                        // Every key is prestored BEFORE the registration
                        // broadcasts: only the owner index makes it reachable by
                        // wallet deletion until the public_keys row commits.
                        val persister = IdentityKeyPersistence.PrivateKeyPersister { hex, priv, owner ->
                            container.walletStorage.storePrivateKey(hex, priv, ownerWalletId = owner)
                        }
                        val resumedLock = submission.recoveryLock
                        val keySet = if (resumedLock == null) {
                            mgr.identityRegistration.provisionNewIdentity(
                                walletHandle = wallet.handle,
                                mnemonicResolverHandle = mgr.mnemonicResolverHandle,
                                withClassicalDashPayKeys = submission.includesDashPayKeys,
                            ).use { provisioned ->
                                // A failed store gives the slot back: nothing
                                // registers there. Past this point every path
                                // starts the registration, which ends the hold
                                // itself when nothing is sent.
                                NewIdentityKeyStore.storeProvisioned(
                                    keys = provisioned,
                                    walletId = wallet.walletId,
                                    persister = persister,
                                    releaseSlot = { slot ->
                                        mgr.identityRegistration.releaseProvisionedIdentitySlot(wallet.handle, slot)
                                    },
                                )
                            }
                        } else {
                            mgr.identityRegistration.newIdentityKeys(
                                walletHandle = wallet.handle,
                                mnemonicResolverHandle = mgr.mnemonicResolverHandle,
                                identityIndex = resumedLock.registrationIndex,
                            ).use { lockKeys ->
                                NewIdentityKeyStore.store(lockKeys, wallet.walletId, persister)
                            }
                        }
                        val identityIndex = keySet.identityIndex
                        val keys = keySet.rows
                        // The form is off while the lock's slot is on hold, but an
                        // attempt may have failed on the slot while the keys were
                        // derived. Starting would only show that old failure again.
                        // A slot provisioned here is not given back, so the next
                        // create takes another one.
                        val resuming = resumedLock?.let {
                            PaymentFailure.outPoint(it.outpointTxid, it.outpointVout)
                        }
                        coordinator.holdAgainst(wallet.walletId, identityIndex, resuming)?.let { hold ->
                            if (resumedLock == null) refusedSlot = identityIndex
                            error = hold.message
                            return@launch
                        }
                        // Step 2: hand the single registration FFI entry point to
                        // the coordinator as the body — no orchestration here. The
                        // funding source picks which registration FFI runs (ID-01
                        // Core asset lock vs ID-08 Platform addresses). The checks
                        // that depend on the keys are Rust's, made before any
                        // asset lock is built or input signed: the Core path
                        // refuses an amount below the keys' minimum
                        // (IdentityFundingBelowMinimum, not sent, carrying the
                        // minimum), and the Platform path picks inputs whose first
                        // keeps the fee, or refuses as not sent.
                        when (submission.fundingSource) {
                            CreateIdentityFundingSource.CoreBalance -> {
                                coordinator.startRegistration(
                                    walletId = wallet.walletId,
                                    identityIndex = identityIndex,
                                    fundingKind = IdentityRegistrationController.FundingKind.AssetLock,
                                    body = {
                                        mgr.identityRegistration.registerWithWalletFunding(
                                            walletHandle = wallet.handle,
                                            amountDuffs = amount
                                                ?: error("A funding amount is required"),
                                            accountIndex = 0,
                                            identityIndex = identityIndex,
                                            keys = keys,
                                            signerHandle = mgr.signerHandle,
                                            coreSignerHandle = mgr.mnemonicResolverHandle,
                                        )
                                    },
                                )
                            }
                            CreateIdentityFundingSource.PlatformAddress -> {
                                val amountCredits = amount
                                    ?: error("A funding amount is required")
                                coordinator.startRegistration(
                                    walletId = wallet.walletId,
                                    identityIndex = identityIndex,
                                    fundingKind =
                                        IdentityRegistrationController.FundingKind.PlatformAddresses,
                                    body = {
                                        // From P2PKH and post-quantum
                                        // addresses alike; Rust picks.
                                        mgr.identityRegistration.registerFromAccountAddresses(
                                            walletHandle = wallet.handle,
                                            identityIndex = identityIndex,
                                            keys = keys,
                                            signerHandle = mgr.signerHandle,
                                            resolverHandle = mgr.mnemonicResolverHandle,
                                            accountIndex = PLATFORM_FUNDING_ACCOUNT,
                                            amountCredits = amountCredits,
                                        )
                                    },
                                )
                            }
                            CreateIdentityFundingSource.ShieldedBalance -> {
                                // Type-20: spend a fixed-denomination note from
                                // the bound shielded pool. `amount` holds the
                                // chosen denomination (credits) from the picker.
                                // The fallback failure address is REQUIRED; it was
                                // resolved above, before any key was derived.
                                val fallbackAddress = shieldedFallbackAddress
                                    ?: error("Shielded fallback address was not prepared")
                                coordinator.startRegistration(
                                    walletId = wallet.walletId,
                                    identityIndex = identityIndex,
                                    fundingKind =
                                        IdentityRegistrationController.FundingKind.ShieldedPool,
                                    body = {
                                        mgr.shieldedIdentityCreateFromPool(
                                            walletId = wallet.walletId,
                                            identityIndex = identityIndex,
                                            keys = keys,
                                            denomination = amount
                                                ?: error("A shielded denomination is required"),
                                            fallbackAddress = fallbackAddress,
                                        )
                                    },
                                    // Ambiguous broadcast: the identity may
                                    // already be live — record Unconfirmed
                                    // (slot held) instead of retryable Failed.
                                    isUnconfirmed = {
                                        (it as? org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed)
                                            ?.identityId
                                    },
                                )
                            }
                            CreateIdentityFundingSource.AssetLockResume -> {
                                val lock = submission.recoveryLock
                                    ?: error("No resumable registration asset lock is selected")
                                coordinator.startRegistration(
                                    walletId = wallet.walletId,
                                    identityIndex = identityIndex,
                                    fundingKind = IdentityRegistrationController.FundingKind.AssetLock,
                                    // Names the lock this body resumes, so a slot whose
                                    // failure holds that lock may restart through it.
                                    resuming = resuming,
                                    body = {
                                        IdentityAssetLockRecovery.submitRegistrationResume(lock) {
                                            mgr.identityRegistration.resumeWithExistingAssetLock(
                                                walletHandle = wallet.handle,
                                                lock = it,
                                                identityIndex = it.registrationIndex,
                                                keys = keySet,
                                                signerHandle = mgr.signerHandle,
                                                coreSignerHandle = mgr.mnemonicResolverHandle,
                                            )
                                        }
                                    },
                                )
                            }
                        }
                        navController.navigate(
                            RegistrationProgress(wallet.walletId.toHexString(), identityIndex),
                        )
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        error = e.message ?: "Failed to prepare registration"
                    } finally {
                        isSubmitting = false
                    }
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/** The Platform payment account that funds a new identity. */
private const val PLATFORM_FUNDING_ACCOUNT = 0

/**
 * The funding sources `CreateIdentityView` offers. [CoreBalance] (ID-01,
 * `platform_wallet_register_identity_with_funding_signer`) and
 * [PlatformAddress] (ID-08,
 * `platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`)
 * both execute; [AssetLockResume] reuses the selected Rust-tracked outpoint
 * through `platform_wallet_resume_identity_with_existing_asset_lock_signer`.
 *
 * @property amountInCredits true when the amount field is denominated in
 *   credits (the Platform-address path spends existing Platform credits);
 *   false when it is duffs (the Core path locks Dash).
 */
enum class CreateIdentityFundingSource(
    val label: String,
    val amountInCredits: Boolean,
) {
    CoreBalance("Core balance", amountInCredits = false),
    PlatformAddress("Platform address", amountInCredits = true),
    ShieldedBalance("Shielded balance", amountInCredits = true),
    AssetLockResume("Resume from asset lock", amountInCredits = false);

    /**
     * Whether this funding path asks the wallet for the classical DashPay
     * ENCRYPTION/DECRYPTION pair after the new identity's own keys
     * (`IdentityRegistration.provisionNewIdentity`, which adds it only where
     * the network takes it). Every fresh-funding path does;
     * [AssetLockResume] does NOT: a resumed asset lock funds the key count
     * it was built for, so growing the transition it funds risks a resume
     * that fails after the DASH is already locked. Matches iOS, which
     * excludes DashPay provisioning from the resume path. A resumed identity
     * gets DashPay capability afterward via the Add Identity Key flow.
     */
    val includesDashPayKeys: Boolean
        get() = this != AssetLockResume
}

/**
 * Immutable control values captured synchronously when Submit is tapped.
 * [identityIndex] is the resumed [recoveryLock]'s slot, or null on a fresh
 * funding path, where the wallet picks the slot
 * (`IdentityRegistration.provisionNewIdentity`).
 */
internal data class CreateIdentitySubmissionSnapshot(
    val fundingSource: CreateIdentityFundingSource,
    val amount: Long?,
    val identityIndex: Int?,
    val recoveryLock: TrackedAssetLock?,
) {
    val includesDashPayKeys: Boolean = fundingSource.includesDashPayKeys
}

/**
 * Resolve every mutable form control into one submission value before the
 * first suspension. Resume locks are defensively copied, including the txid
 * bytes, so later UI/state updates cannot redirect the in-flight operation.
 */
internal fun createIdentitySubmissionSnapshot(
    fundingSource: CreateIdentityFundingSource,
    amountText: String,
    selectedRecoveryLock: TrackedAssetLock?,
): CreateIdentitySubmissionSnapshot? {
    val lock = if (fundingSource == CreateIdentityFundingSource.AssetLockResume) {
        selectedRecoveryLock?.copy(outpointTxid = selectedRecoveryLock.outpointTxid.copyOf())
            ?: return null
    } else {
        null
    }
    val amount = if (fundingSource == CreateIdentityFundingSource.AssetLockResume) {
        null
    } else {
        amountText.toLongOrNull() ?: return null
    }
    return CreateIdentitySubmissionSnapshot(
        fundingSource = fundingSource,
        amount = amount,
        identityIndex = lock?.registrationIndex,
        recoveryLock = lock,
    )
}

/**
 * The Core amount this screen prefills before the minimum is known to be
 * higher: 0.5 DASH, the default the screen has always offered. iOS prefills
 * 250,000 duffs (`CreateIdentityView.defaultCoreFundingDuffs`).
 */
internal const val DEFAULT_CORE_FUNDING_DUFFS = 50_000_000L

/** What Rust answered about a Core-funded registration's minimum. */
internal sealed interface CoreFundingMinimum {
    /** The network is being asked. */
    data object Loading : CoreFundingMinimum

    /**
     * Rust's minimum, in duffs (its credits rounded up) and in the credits it
     * gave; [includesDashPayKeys] when it covers the classical DashPay pair:
     * the Core path adds it and Rust said the network takes it.
     */
    data class Known(
        val duffs: Long,
        val credits: Long,
        val includesDashPayKeys: Boolean = false,
    ) : CoreFundingMinimum

    /** The network could not be asked; [message] says why. */
    data class Failed(val message: String) : CoreFundingMinimum
}

/**
 * [credits] in whole duffs, rounded up: the amount a lock must hold to carry
 * at least [credits], as Rust asks a host to convert its minimum (1 duff =
 * 1,000 credits).
 */
internal fun creditsToDuffsRoundingUp(credits: Long): Long {
    require(credits >= 0) { "credits must be non-negative, got $credits" }
    return credits / 1_000L + if (credits % 1_000L == 0L) 0L else 1L
}

/**
 * The Core amount to prefill, in duffs: the larger of
 * [DEFAULT_CORE_FUNDING_DUFFS] and Rust's minimum, or null while the minimum
 * is unknown (being asked, failed, no wallet), when nothing is prefilled.
 */
internal fun coreFundingPrefillDuffs(minimum: CoreFundingMinimum?): Long? =
    (minimum as? CoreFundingMinimum.Known)?.let { maxOf(DEFAULT_CORE_FUNDING_DUFFS, it.duffs) }

/**
 * The note under the Core amount: Rust's single minimum for the keys a new
 * identity registers at the network's protocol version, the DashPay pair
 * included when [includesDashPayKeys]. Mirrors the iOS `CreateIdentityView`
 * footer.
 */
internal fun coreFundingMinimumNote(minimumDuffs: Long, includesDashPayKeys: Boolean): String {
    val keys = if (includesDashPayKeys) {
        "the new identity's keys, DashPay keys included"
    } else {
        "the new identity's keys"
    }
    return "Minimum: ${formatDuffs(minimumDuffs)} ($minimumDuffs duffs) for $keys at the " +
        "network's protocol version. A smaller amount is refused before any funds move."
}

/**
 * The note under the Core amount when the network could not be asked for the
 * minimum ([message] says why): no figure is offered in its place.
 */
internal fun coreFundingMinimumFailureNote(message: String): String =
    "The minimum could not be read from the network (${message.trim().trimEnd('.')}). " +
        "Enter an amount: one below the minimum is refused before any funds move."

/**
 * Single submit/UI gate for the active funding source's amount semantics: a
 * positive amount. Whether it covers the new identity's keys is Rust's
 * check, made before any funds move; a Core amount below
 * [coreFundingMinimum] once Rust gave it (in credits, duffs times 1,000) is
 * refused here too, so no key is derived for that refusal. While the minimum
 * is unknown (null, loading, failed) Rust's refusal is the check.
 */
internal fun isCreateIdentityFundingAmountValid(
    source: CreateIdentityFundingSource,
    amount: Long?,
    coreFundingMinimum: CoreFundingMinimum? = null,
): Boolean = when (source) {
    CreateIdentityFundingSource.CoreBalance ->
        amount != null && amount > 0 &&
            (coreFundingMinimum !is CoreFundingMinimum.Known ||
                amount.toBigInteger() * 1_000L.toBigInteger() >= coreFundingMinimum.credits.toBigInteger())
    CreateIdentityFundingSource.PlatformAddress,
    CreateIdentityFundingSource.ShieldedBalance,
    -> amount != null && amount > 0
    CreateIdentityFundingSource.AssetLockResume -> true
}

/**
 * Protocol version at which the shielded exit-denomination set was revised:
 * 0.03 and 0.25 DASH added, 0.3 DASH retired.
 */
private const val SHIELDED_DENOMINATION_REVISION_VERSION = 13

/**
 * The fixed exit denominations (in CREDITS) a Type-20 shielded identity
 * create may spend from the pool, before protocol version 13 — 0.1 / 0.3 /
 * 0.5 / 1.0 DASH. Source of truth: `shielded_identity_create_denominations`
 * in DPP; a submitted denomination not in the on-chain set is rejected at
 * validation (← iOS `CreateIdentityView.shieldedDenominationsPreV13`).
 */
private val SHIELDED_IDENTITY_DENOMINATIONS_PRE_V13: List<Pair<Long, String>> = listOf(
    10_000_000_000L to "0.1 DASH",
    30_000_000_000L to "0.3 DASH",
    50_000_000_000L to "0.5 DASH",
    100_000_000_000L to "1.0 DASH",
)

/**
 * The revised set active from protocol version 13 — 0.03 / 0.1 / 0.25 /
 * 0.5 / 1.0 DASH (← iOS `CreateIdentityView.shieldedDenominationsV13`).
 */
private val SHIELDED_IDENTITY_DENOMINATIONS_V13: List<Pair<Long, String>> = listOf(
    3_000_000_000L to "0.03 DASH",
    10_000_000_000L to "0.1 DASH",
    25_000_000_000L to "0.25 DASH",
    50_000_000_000L to "0.5 DASH",
    100_000_000_000L to "1.0 DASH",
)

/**
 * The denomination set to offer, gated on the network's reported protocol
 * version ([org.dashfoundation.example.state.AppState.platformProtocolVersion]).
 * Until v13 activates the network only accepts the pre-v13 set, and after
 * activation 0.3 DASH is rejected — so the picker must track the live
 * version. An unknown version (refresh pending or failed) falls back to the
 * pre-v13 set, matching every currently deployed network.
 */
private fun shieldedIdentityDenominations(protocolVersion: Int?): List<Pair<Long, String>> =
    if (protocolVersion != null && protocolVersion >= SHIELDED_DENOMINATION_REVISION_VERSION) {
        SHIELDED_IDENTITY_DENOMINATIONS_V13
    } else {
        SHIELDED_IDENTITY_DENOMINATIONS_PRE_V13
    }

/**
 * Funding source + amount — the Swift `CreateIdentityView` funding/amount
 * sections, including an existing-lock picker sourced from Rust rather than
 * inferred from Room rows. [onAmountChange] is the user typing an amount;
 * [onDenominationChange] a shielded denomination picked, in credits. Under
 * the Core amount it shows [coreFundingMinimum], Rust's answer, or why the
 * network could not give it.
 */
@Composable
private fun FundingSection(
    platformFunds: PlatformAccountFunds?,
    source: CreateIdentityFundingSource,
    onSourceChange: (CreateIdentityFundingSource) -> Unit,
    amountText: String,
    onAmountChange: (String) -> Unit,
    onDenominationChange: (Long) -> Unit,
    coreFundingMinimum: CoreFundingMinimum?,
    recoveryLocks: List<TrackedAssetLock>,
    recoveryLoadError: String?,
    selectedRecoveryLock: TrackedAssetLock?,
    onRecoveryLockChange: (TrackedAssetLock) -> Unit,
    shieldedDenominations: List<Pair<Long, String>>,
) {
    FormSection(title = "Funding") {
        org.dashfoundation.example.ui.components.AccessiblePicker(
            label = "Funding source",
            options = CreateIdentityFundingSource.entries,
            selected = source,
            optionLabel = { it.label },
            testTag = "createIdentity.fundingSourcePicker",
            onSelected = onSourceChange,
        )
        if (source == CreateIdentityFundingSource.AssetLockResume) {
            if (recoveryLoadError != null) {
                Text(
                    recoveryLoadError,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("createIdentity.resume.error"),
                )
            } else if (recoveryLocks.isEmpty()) {
                Text(
                    "No Rust-tracked registration locks are currently resumable.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("createIdentity.resume.empty"),
                )
            } else {
                AccessiblePicker(
                    label = "Existing asset lock",
                    options = recoveryLocks,
                    selected = selectedRecoveryLock ?: recoveryLocks.first(),
                    optionLabel = IdentityAssetLockRecovery::label,
                    testTag = "createIdentity.resume.outpoint",
                    onSelected = onRecoveryLockChange,
                )
                Text(
                    "Resumes this exact outpoint. Built locks rebroadcast their existing " +
                        "transaction; no replacement funding transaction is created.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        } else if (source == CreateIdentityFundingSource.ShieldedBalance) {
            // Type-20 spends a FIXED exit denomination, not a free-form amount
            // (← iOS's denomination Picker). The picked value flows back through
            // [amountText] (in credits) so the submit path reads it uniformly.
            val selectedDenom = shieldedDenominations
                .firstOrNull { it.first.toString() == amountText }
                ?: shieldedDenominations.first()
            org.dashfoundation.example.ui.components.AccessiblePicker(
                label = "Denomination",
                options = shieldedDenominations,
                selected = selectedDenom,
                optionLabel = { it.second },
                testTag = "createIdentity.denominationPicker",
                onSelected = { onDenominationChange(it.first) },
            )
            Text(
                "Spends one fixed-denomination note from the shielded pool. " +
                    "Requires a synced pool with a note of this size.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 4.dp),
            )
        } else {
            OutlinedTextField(
                value = amountText,
                onValueChange = onAmountChange,
                label = {
                    Text(if (source.amountInCredits) "Amount (credits)" else "Amount (duffs)")
                },
                singleLine = true,
                keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                    keyboardType = KeyboardType.Number,
                ),
                modifier = Modifier.fillMaxWidth().testTag("createIdentity.amount"),
            )
            if (source == CreateIdentityFundingSource.PlatformAddress) {
                LabeledContent(
                    "Available on account $PLATFORM_FUNDING_ACCOUNT",
                    formatCreditsExact(platformFunds?.total ?: 0L),
                    modifier = Modifier.testTag("createIdentity.platformAvailable"),
                )
                PostQuantumPart(platformFunds, "createIdentity")
            }
            if (source == CreateIdentityFundingSource.CoreBalance) {
                when (coreFundingMinimum) {
                    null -> Unit
                    CoreFundingMinimum.Loading -> Text(
                        "Asking the network for the minimum…",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 4.dp).testTag("createIdentity.fundingMinimum"),
                    )
                    is CoreFundingMinimum.Known -> Text(
                        coreFundingMinimumNote(coreFundingMinimum.duffs, coreFundingMinimum.includesDashPayKeys),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 4.dp).testTag("createIdentity.fundingMinimum"),
                    )
                    is CoreFundingMinimum.Failed -> Text(
                        coreFundingMinimumFailureNote(coreFundingMinimum.message),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(top = 4.dp)
                            .testTag("createIdentity.fundingMinimum.error"),
                    )
                }
            }
        }
    }
}

/**
 * Identity-slot section, read only: the slot a resume registers at
 * ([resumedSlot], the tracked lock's), or a note that the wallet picks the
 * next free slot (`IdentityRegistration.provisionNewIdentity`), as Swift
 * `CreateIdentityView` shows the lock's slot on its resume path.
 */
@Composable
private fun KeysSection(resumedSlot: Int?) {
    FormSection(title = "Identity Slot") {
        Text(
            if (resumedSlot != null) {
                "Identity index #$resumedSlot: resuming uses the asset lock's original slot."
            } else {
                "The wallet picks the next free identity index when the identity is created."
            },
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.fillMaxWidth().testTag("createIdentity.identityIndex"),
        )
    }
}
