package org.dashfoundation.example.ui.tokens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.dashfoundation.example.ui.components.FormSection

// The Set Price form's tier list (TOK-30). Port of `TokenPriceTierInput.swift`
// and the tiers section of
// `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenActions/TokenSetPriceActionView.swift`.

/** How the Set Price form prices the token. */
internal enum class TokenPricingMode(val title: String) {
    FLAT("Flat price"),
    TIERS("Tiers"),
}

/** One row of the tier list, as the user typed it. */
internal data class TokenPriceTierInput(val amountText: String = "", val priceText: String = "")

/** Keeps the typed rows across a rotation. */
internal val TokenPriceTierInputsSaver = listSaver<List<TokenPriceTierInput>, String>(
    save = { rows -> rows.flatMap { listOf(it.amountText, it.priceText) } },
    restore = { saved -> saved.chunked(2).map { (amount, price) -> TokenPriceTierInput(amount, price) } },
)

/**
 * The tiers the rows spell, in the order shown, or null while any field is not
 * a whole number that fits a u64. This only reads the text: whether the
 * schedule is acceptable is Platform's call, and two rows with the same amount
 * are refused by the wallet.
 */
internal fun priceTiers(rows: List<TokenPriceTierInput>): List<TokenPriceTier>? = rows.map { row ->
    TokenPriceTier(
        minimumAmount = row.amountText.trim().toULongOrNull() ?: return null,
        pricePerToken = row.priceText.trim().toULongOrNull() ?: return null,
    )
}

@Composable
internal fun PriceTiersSection(rows: List<TokenPriceTierInput>, onRowsChange: (List<TokenPriceTierInput>) -> Unit) {
    fun edit(index: Int, row: TokenPriceTierInput) = onRowsChange(rows.mapIndexed { i, old -> if (i == index) row else old })
    FormSection(title = "Price tiers") {
        rows.forEachIndexed { index, row ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = row.amountText,
                    onValueChange = { edit(index, row.copy(amountText = it)) },
                    label = { Text("From amount") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.weight(1f).testTag("tokenSetPrice.tier.$index.amountField"),
                )
                OutlinedTextField(
                    value = row.priceText,
                    onValueChange = { edit(index, row.copy(priceText = it)) },
                    label = { Text("Credits per token") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.weight(1f).testTag("tokenSetPrice.tier.$index.priceField"),
                )
                if (rows.size > 1) {
                    IconButton(
                        onClick = { onRowsChange(rows.filterIndexed { i, _ -> i != index }) },
                        modifier = Modifier.testTag("tokenSetPrice.tier.$index.removeButton"),
                    ) { Icon(Icons.Default.Delete, contentDescription = "Remove tier") }
                }
            }
        }
        TextButton(
            onClick = { onRowsChange(rows + TokenPriceTierInput()) },
            modifier = Modifier.testTag("tokenSetPrice.addTierButton"),
        ) { Text("Add tier") }
        Text(
            "Each tier sets the price per token for purchases of at least its amount (raw token units). The " +
                "smallest amount is the minimum purchase. A price of 0 is sent as zero credits per token; it " +
                "does not disable direct purchase.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
