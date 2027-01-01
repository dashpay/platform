package org.dashfoundation.example.ui.dashpay

/**
 * What the DashPay tab says while work waits for the wallet's recovery phrase, null when none
 * does. The SDK counts operations, not contacts, and does not say of which kind they are:
 * accounts of contacts to build, and requests made with a contact code to check (one whose code
 * ran out waits too). The text names both and no number. Saved names and notes are not in the
 * count, but the same Unlock reads them.
 */
internal fun dashPayWaitingText(pendingOperations: Int): String? =
    if (pendingOperations <= 0) {
        null
    } else {
        "DashPay setup is waiting: contact accounts to build, or requests from your contact code " +
            "to check. Unlock finishes it and reads the saved names and notes of contacts."
    }
