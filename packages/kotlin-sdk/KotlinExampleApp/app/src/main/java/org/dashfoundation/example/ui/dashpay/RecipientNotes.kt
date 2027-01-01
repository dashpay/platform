package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag

/**
 * The sync that a text about an earlier request asks for ([settleContactRequests]).
 * ← Swift `ContactRequestSyncButton`.
 */
@Composable
internal fun ContactRequestSyncButton(
    sync: ContactRequestSync,
    testTagPrefix: String,
    isSyncing: Boolean,
    onSync: () -> Unit,
) {
    TextButton(
        onClick = onSync,
        enabled = !isSyncing,
        modifier = Modifier.testTag("$testTagPrefix.${sync.tag}"),
    ) { Text(if (isSyncing) sync.runningTitle else sync.title) }
}

/**
 * What Add Contact says of its recipient above **Send Request**. What they wait for comes first,
 * and how the last attempt for them ended below it. The page shows both at once. Only then how
 * the recipient is reached ([route], null for the identity itself), as a read that failed is
 * easily taken for the fate of a request the user just paid for.
 * ← Swift `AddContactNoteSections`.
 */
@Composable
internal fun RecipientNotes(
    notes: AddContactNotes,
    isSyncing: Boolean,
    onSync: () -> Unit,
    route: ContactRequestRouteState?,
    onRetryRoute: () -> Unit,
) {
    AddContactNoteTexts(notes, testTagPrefix = "dashpay.addContact", isSyncing, onSync)
    if (route != null) {
        ContactRequestRouteNote(route, testTagPrefix = "dashpay.addContact.route", onRetry = onRetryRoute)
    }
}

/** The texts of [notes], each with the sync it asks for. The page scrolls to what changes. */
@Composable
internal fun AddContactNoteTexts(
    notes: AddContactNotes,
    testTagPrefix: String,
    isSyncing: Boolean,
    onSync: () -> Unit,
) {
    val error = MaterialTheme.colorScheme.error
    notes.wait?.let { wait ->
        Column(rememberAnswerInView(wait.text.takeIf { wait.isForARequest })) {
            // As on a Requests row and on the contact's page.
            NoteText(wait.text, error, "$testTagPrefix.pending")
            wait.control?.let { ContactRequestSyncButton(it, testTagPrefix, isSyncing, onSync) }
        }
    }
    notes.answer?.let { answer ->
        // That the contact has a request answers no tap.
        Column(rememberAnswerInView(answer.text.takeIf { answer != AddContactNotes.hasOurRequest })) {
            NoteText(
                answer.text,
                if (answer.isError) error else Color.Unspecified,
                if (answer.isError) "$testTagPrefix.error" else "$testTagPrefix.arrived",
            )
            notes.syncOfAnswer?.let { ContactRequestSyncButton(it, testTagPrefix, isSyncing, onSync) }
        }
    }
    notes.error?.let {
        Column(rememberAnswerInView(it)) { NoteText(it, error, "$testTagPrefix.error") }
    }
}

@Composable
private fun NoteText(text: String, color: Color, testTag: String) {
    Text(text, style = MaterialTheme.typography.bodySmall, color = color, modifier = Modifier.testTag(testTag))
}
