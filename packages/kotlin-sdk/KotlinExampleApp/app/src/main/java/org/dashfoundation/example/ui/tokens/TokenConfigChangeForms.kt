package org.dashfoundation.example.ui.tokens

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.storeDataContract
import org.dashfoundation.dashsdk.tokens.TokenConfigChange
import org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome
import org.dashfoundation.dashsdk.tokens.TokenTradeMode
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.tokens.GroupActionRuleEvaluator.BannerState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.util.Base58

// The forms that change one item of a token's configuration (TOK-32): trade
// mode, mint destination, mint recipient choice, main control group,
// permissions and conventions. Port of `TokenConfigChangeForm.swift` and the
// `TokenUpdate…ActionView.swift` files in
// `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenActions`; the
// accessibility identifiers are reused verbatim as test tags.

/**
 * Store the contract a configuration update produced, so the token's screens
 * show the new configuration. Rust decides the outcome; a pending group action
 * changes nothing. Returns null when the stored contract is current, otherwise
 * why it still has the old configuration (the update itself is confirmed
 * either way). ← Swift `ContractDownloader.storeConfigUpdateOutcome`.
 */
internal suspend fun storeConfigUpdateOutcome(
    outcome: TokenConfigUpdateOutcome,
    database: DashDatabase,
    contractId: ByteArray,
    networkRaw: Int,
): String? = when (outcome) {
    TokenConfigUpdateOutcome.Pending -> null
    is TokenConfigUpdateOutcome.AppliedNotRefreshed -> outcome.reason
    is TokenConfigUpdateOutcome.Applied -> try {
        database.storeDataContract(contractId, outcome.contract, Network.fromFfiValue(networkRaw))
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        e.message ?: e.toString()
    }
}

/** What a form says when a confirmed update could not be stored here ([reason]). */
internal fun configNotStoredNotice(title: String, itemName: String, reason: String) = TokenActionNotice(
    title,
    "The update was confirmed, but the updated contract could not be saved on this device ($reason). " +
        "It keeps showing the old $itemName until the contract is downloaded again.",
    "tokenAction.configRefreshNotice",
)

/**
 * The shared body of a configuration form: the item's current value, the
 * caller's controls for the new one, and the submission of one [change]
 * (null while the controls do not hold one).
 *
 * Platform decides whether the change is accepted (the signing identity may
 * make it, and the identity or group it names exists); the form checks none of
 * that and shows Platform's refusal as it arrives. Single-signer only: the
 * update is sent without group information, and Platform refuses one that needs
 * more signatures. Test tags are `<idPrefix>.current`,
 * `<idPrefix>.singleSignerNote` and `<idPrefix>.submitButton`.
 */
@Composable
@Suppress("LongParameterList")
private fun TokenConfigChangeForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
    title: String,
    itemName: String,
    idPrefix: String,
    currentValueLabel: String,
    currentValue: String,
    explanation: String,
    newValueTitle: String,
    change: TokenConfigChange?,
    newValue: @Composable () -> Unit,
) {
    val container = LocalAppContainer.current
    val token = context.token
    var note by rememberSaveable { mutableStateOf("") }

    TokenActionScaffold(
        title = title,
        context = context,
        banner = BannerState.None,
        bannerActionLabel = itemName,
        submitLabel = title,
        canSubmit = change != null,
        viewModel = viewModel,
        navController = navController,
        // The update is paid once sent: stay until its outcome is stored or read.
        backBlocked = viewModel.isSubmitting,
        submitTestTag = "$idPrefix.submitButton",
        failedTitle = "Update failed",
        notConfirmedTitle = "Update not confirmed",
        tokenSummaryRows = {
            LabeledContent(currentValueLabel, currentValue, modifier = Modifier.testTag("$idPrefix.current"))
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val submitted = change ?: return@TokenActionScaffold
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                val outcome = wallet.tokens.updateConfig(
                    identityId = context.identity.identityId,
                    tokenContractId = token.contractId,
                    tokenPosition = token.position,
                    change = submitted,
                    publicNote = noteOrNull,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
                storeConfigUpdateOutcome(
                    outcome, container.database, token.contractId, context.identity.networkRaw,
                )?.let {
                    viewModel.showNoticeUntilDismissed(
                        configNotStoredNotice("Configuration updated", itemName, it),
                    )
                }
            }
        },
    ) {
        FormSection {
            Text(explanation, style = MaterialTheme.typography.bodyMedium)
            Text(
                "This form sends a single-signer update, and Platform decides whether this identity alone " +
                    "may make the change. If the change needs more signatures, Platform refuses it: this " +
                    "form does not open a group proposal.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 8.dp).testTag("$idPrefix.singleSignerNote"),
            )
        }
        FormSection(title = newValueTitle) { newValue() }
        PublicNoteField(note) { note = it }
    }
}

/** A labelled switch; the switch carries [testTag]. */
@Composable
private fun LabeledSwitch(
    label: String,
    checked: Boolean,
    testTag: String,
    onCheckedChange: (Boolean) -> Unit,
) {
    Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
        Switch(checked = checked, onCheckedChange = onCheckedChange, modifier = Modifier.testTag(testTag))
    }
}

@Composable
private fun ValueField(
    value: String,
    label: String,
    testTag: String,
    numeric: Boolean = false,
    onValueChange: (String) -> Unit,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(
            keyboardType = if (numeric) KeyboardType.Number else KeyboardType.Text,
            autoCorrectEnabled = false,
        ),
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp).testTag(testTag),
    )
}

/**
 * Changes the configuration that says whether the token may be traded through
 * Platform; it places no order. ← `TokenUpdateTradeModeActionView.swift`.
 */
@Composable
internal fun UpdateTradeModeForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val current = storedTradeMode(context.token)
    // Start on the mode the token does not have.
    var mode by rememberSaveable {
        mutableStateOf(
            if (current == TokenTradeMode.TRADEABLE) TokenTradeMode.NOT_TRADEABLE else TokenTradeMode.TRADEABLE,
        )
    }
    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Update Trade Mode",
        itemName = "trade mode",
        idPrefix = "tokenTradeMode",
        currentValueLabel = "Current trade mode",
        currentValue = current?.displayName ?: context.token.tradeMode,
        explanation = "The trade mode is the token's configuration for trading through Platform; changing it " +
            "places no order. Platform refuses making a token tradeable if the token is not transferable or " +
            "the network does not support token trading yet.",
        newValueTitle = "New trade mode",
        change = TokenConfigChange.MarketplaceTradeMode(mode),
    ) {
        SegmentedChoice(
            options = TokenTradeMode.entries,
            selected = mode,
            label = { it.displayName },
            testTag = "tokenTradeMode.picker",
            onSelect = { mode = it },
        )
    }
}

/** ← `TokenUpdateNewTokensDestinationActionView.swift`. */
@Composable
internal fun UpdateMintDestinationForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    var remove by rememberSaveable { mutableStateOf(false) }
    var identityText by rememberSaveable { mutableStateOf("") }
    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Update Mint Destination",
        itemName = "mint destination",
        idPrefix = "tokenMintDestination",
        currentValueLabel = "Current destination",
        currentValue = context.token.newTokensDestinationIdentity?.let(Base58::encode) ?: "None",
        explanation = "Newly minted tokens go to this identity when a mint names no recipient. Platform " +
            "refuses the change if the identity does not exist.",
        newValueTitle = "New destination",
        change = mintDestinationChange(remove, identityText),
    ) {
        LabeledSwitch("Remove destination", remove, "tokenMintDestination.removeToggle") { remove = it }
        if (!remove) {
            ValueField(identityText, "Identity ID (base58)", "tokenMintDestination.identityField") {
                identityText = it
            }
        }
    }
}

/** ← `TokenUpdateMintingDestinationChoiceActionView.swift`. */
@Composable
internal fun UpdateMintRecipientChoiceForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val current = context.token.mintingAllowChoosingDestination
    // Start on the setting the token does not have.
    var allow by rememberSaveable { mutableStateOf(!current) }
    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Update Mint Recipient Choice",
        itemName = "mint recipient choice",
        idPrefix = "tokenMintRecipientChoice",
        currentValueLabel = "Mint may name a recipient",
        currentValue = if (current) "Yes" else "No",
        explanation = "When allowed, whoever mints the token may send the new tokens to an identity of their " +
            "choice. When not, new tokens go to the token's mint destination.",
        newValueTitle = "New setting",
        change = TokenConfigChange.MintingAllowChoosingDestination(allow),
    ) {
        LabeledSwitch("Mint may name a recipient", allow, "tokenMintRecipientChoice.toggle") { allow = it }
    }
}

/** ← `TokenUpdateMainControlGroupActionView.swift`. */
@Composable
internal fun UpdateMainControlGroupForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    var remove by rememberSaveable { mutableStateOf(false) }
    var positionText by rememberSaveable { mutableStateOf("") }
    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Update Main Control Group",
        itemName = "main control group",
        idPrefix = "tokenMainControlGroup",
        currentValueLabel = "Current main control group",
        currentValue = context.token.mainControlGroupPosition?.let { "Group $it" } ?: "None",
        explanation = "Rules that name the main group refer to this contract group. Platform refuses the " +
            "change if the contract has no group at the position.",
        newValueTitle = "New main control group",
        change = mainControlGroupChange(remove, positionText),
    ) {
        LabeledSwitch("Remove main control group", remove, "tokenMainControlGroup.removeToggle") { remove = it }
        if (!remove) {
            ValueField(positionText, "Group position", "tokenMainControlGroup.positionField", numeric = true) {
                positionText = it
            }
        }
    }
}

/**
 * Changes one side of one of the token's rules: who may perform or change a
 * setting, or who may change that rule. ← `TokenUpdateActionTakersActionView.swift`.
 */
@Composable
internal fun UpdatePermissionsForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    var setting by rememberSaveable { mutableStateOf(TokenRuleSetting.MANUAL_MINTING) }
    var side by rememberSaveable { mutableStateOf(TokenRuleSide.PERFORMERS) }
    var kind by rememberSaveable { mutableStateOf(TokenActionTakersKind.CONTRACT_OWNER) }
    var identityText by rememberSaveable { mutableStateOf("") }
    var groupText by rememberSaveable { mutableStateOf("") }
    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Change Permissions",
        itemName = "rule",
        idPrefix = "tokenPermissions",
        currentValueLabel = "Current: ${setting.title}, ${side.title.lowercase()}",
        currentValue = setting.storedValue(side, context.token),
        explanation = "Each setting has a rule with two sides: who may do it, and who may change the rule. " +
            "Platform refuses the change if this identity does not administer the rule, if the rule may not " +
            "be set to no one, or if the identity or group named does not exist. For the trade mode and " +
            "perpetual distribution rules it does not look an identity up, so check the identity yourself there.",
        newValueTitle = "Rule to change",
        change = actionTakersChange(setting, side, kind, identityText, groupText),
    ) {
        val pickerModifier = Modifier.padding(vertical = 4.dp)
        AccessiblePicker(
            label = "Setting",
            options = TokenRuleSetting.entries,
            selected = setting,
            optionLabel = { it.title },
            modifier = pickerModifier,
            testTag = "tokenPermissions.settingPicker",
            optionTestTag = { "tokenPermissions.setting.${it.name}" },
        ) { setting = it }
        AccessiblePicker(
            label = "Side",
            options = TokenRuleSide.entries,
            selected = side,
            optionLabel = { it.title },
            modifier = pickerModifier,
            testTag = "tokenPermissions.sidePicker",
            optionTestTag = { "tokenPermissions.side.${it.name}" },
        ) { side = it }
        AccessiblePicker(
            label = "Set to",
            options = TokenActionTakersKind.entries,
            selected = kind,
            optionLabel = { it.title },
            modifier = pickerModifier,
            testTag = "tokenPermissions.takersPicker",
            optionTestTag = { "tokenPermissions.takers.${it.name}" },
        ) { kind = it }
        when (kind) {
            TokenActionTakersKind.IDENTITY ->
                ValueField(identityText, "Identity ID (base58)", "tokenPermissions.identityField") {
                    identityText = it
                }
            TokenActionTakersKind.GROUP ->
                ValueField(groupText, "Group position", "tokenPermissions.groupField", numeric = true) {
                    groupText = it
                }
            TokenActionTakersKind.NO_ONE, TokenActionTakersKind.CONTRACT_OWNER,
            TokenActionTakersKind.MAIN_GROUP,
            -> Unit
        }
    }
}

/**
 * Changes the token's names by language code and its decimals. The update
 * replaces all of them at once, so the form starts from the conventions the
 * stored contract holds. It refuses only what it cannot send (decimals that
 * are not a number from 0 to 255, the same language code twice).
 * ← `TokenUpdateConventionsActionView.swift`.
 */
@Composable
internal fun UpdateConventionsForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val contract = context.contract
    val current = remember(contract?.lastUpdated, contract == null) {
        contract?.let { storedConventions(it, context.token.position) }
    }
    // Filled from the stored contract once, when its row has loaded, so a later
    // change of the row or a rotation keeps the edits.
    var didLoad by rememberSaveable { mutableStateOf(false) }
    var rows by rememberSaveable(stateSaver = TokenLocalizationRowsSaver) {
        mutableStateOf(emptyList<TokenLocalizationRow>())
    }
    var decimalsText by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(contract == null) {
        if (contract != null && !didLoad) {
            rows = localizationRows(current)
            decimalsText = current?.decimals?.toString().orEmpty()
            didLoad = true
        }
    }
    fun edit(index: Int, change: (TokenLocalizationRow) -> TokenLocalizationRow) {
        rows = rows.mapIndexed { i, row -> if (i == index) change(row) else row }
    }

    TokenConfigChangeForm(
        context, viewModel, navController,
        title = "Update Conventions",
        itemName = "conventions",
        idPrefix = "tokenConventions",
        currentValueLabel = "Current conventions",
        currentValue = conventionsSummary(current),
        explanation = "The update replaces all of the token's names and its decimals with what this form holds. " +
            "Platform decides whether this identity may change the conventions. From protocol version 16 it " +
            "refuses names, language codes and decimals that a new token may not have. Earlier versions apply " +
            "the change without checking them, so check them yourself.",
        newValueTitle = "New conventions",
        change = if (didLoad) conventionsChange(rows, decimalsText) else null,
    ) {
        if (didLoad && current == null) {
            Text(
                "The stored contract holds no conventions this form can read, so it starts empty. Whatever is " +
                    "submitted replaces the token's names and decimals.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("tokenConventions.notLoadedNote"),
            )
        }
        ValueField(decimalsText, "Decimals (0 to 255)", "tokenConventions.decimalsField", numeric = true) {
            decimalsText = it
        }
        rows.forEachIndexed { index, row ->
            Column(modifier = Modifier.fillMaxWidth()) {
                val tag = "tokenConventions.row$index"
                HorizontalDivider(modifier = Modifier.padding(vertical = 8.dp))
                ValueField(row.languageCode, "Language code, e.g. en", "$tag.languageField") { text ->
                    edit(index) { it.copy(languageCode = text) }
                }
                ValueField(row.singularForm, "Singular name", "$tag.singularField") { text ->
                    edit(index) { it.copy(singularForm = text) }
                }
                ValueField(row.pluralForm, "Plural name", "$tag.pluralField") { text ->
                    edit(index) { it.copy(pluralForm = text) }
                }
                LabeledSwitch("Capitalize the name", row.shouldCapitalize, "$tag.capitalizeToggle") { checked ->
                    edit(index) { it.copy(shouldCapitalize = checked) }
                }
                TextButton(
                    onClick = { rows = rows.filterIndexed { i, _ -> i != index } },
                    modifier = Modifier.testTag("$tag.removeButton"),
                ) { Text("Remove this localization", color = MaterialTheme.colorScheme.error) }
            }
        }
        TextButton(
            onClick = { rows = rows + TokenLocalizationRow() },
            modifier = Modifier.testTag("tokenConventions.addLocalizationButton"),
        ) { Text("Add localization") }
    }
}
