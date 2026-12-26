package org.dashfoundation.example.ui.dashpay

import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeContactSyncResult
import org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeReadDisposition

/** What a read through key exchanges came to. The counts say nothing about [disposition]. */
internal fun keyExchangeRead(disposition: KeyExchangeReadDisposition, isLocked: Boolean = false, unsaved: Long = 0) =
    KeyExchangeContactSyncResult(
        newRequestCount = 0,
        entriesRead = 1,
        requestsOpened = 0,
        requestsRejected = 0,
        entriesNotYet = 0,
        entriesNotServed = 0,
        bucketsReadCount = 31,
        identitiesWaitingCount = 0,
        unpersistedIdentityCount = unsaved,
        identitiesReplacedCount = 0,
        wrappingKeyUnavailable = isLocked,
        disposition = disposition,
    )
