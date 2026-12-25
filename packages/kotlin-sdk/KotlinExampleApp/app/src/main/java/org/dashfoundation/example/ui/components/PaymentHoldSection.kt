package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import org.dashfoundation.example.util.PaymentFailure

/**
 * A form's held payment [failure]: what it says ([message]) and, when it has
 * no lock to resume, its confirmed release ([ReleasePaymentHoldButton]), next
 * to the submit button it keeps off. ← the "… on hold" sections of Swift
 * `TopUpIdentityView` and `CreateIdentityView`.
 */
@Composable
fun PaymentHoldSection(
    title: String,
    failure: PaymentFailure,
    testTagPrefix: String,
    message: String = failure.message,
    onRelease: () -> Unit,
) {
    FormSection(title = title) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(failure.title, style = MaterialTheme.typography.titleSmall)
            Text(
                message,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("$testTagPrefix.hold"),
            )
            ReleasePaymentHoldButton(failure, testTagPrefix, onRelease = onRelease)
        }
    }
}
