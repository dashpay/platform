package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way

/**
 * Keeps the public requests of which it is not known how they ended
 * ([ContactRequestCoordinator.State.publicInDoubt]) in what Android saves of the app, for
 * the app that comes back after the system closed it to say so
 * ([ContactRequestEnd.Interrupted]). It is a text and turns nothing off.
 *
 * Only the public ones: the wallet holds a contact again after a restart for a payment of
 * either private kind that may still land, and then its answer says so ([ContactStanding]).
 * For a public one it does so in memory only. Another send is safe all the same: it reads
 * the public requests first, and Platform takes one request of a pair for each account
 * reference.
 *
 * For the root of the app, not for a screen: the user may have left the one that sent it.
 */
@Composable
internal fun KeepPublicRequests(coordinator: ContactRequestCoordinator) {
    // Restored while this is composed, so before a screen shows.
    rememberSaveable(saver = publicRequestsSaver(coordinator)) { coordinator }
}

private fun publicRequestsSaver(coordinator: ContactRequestCoordinator) = Saver<ContactRequestCoordinator, Any>(
    save = {
        val requests = coordinator.state.value.publicInDoubt.flatMap { (key, request) ->
            listOf(
                key.identityIdHex,
                key.contactIdHex,
                request.kind.name,
                request.contactName,
                request.isAgain.toString(),
            )
        }
        ArrayList(listOf(coordinator.id) + requests)
    },
    restore = { saved ->
        val values = (saved as List<*>).map { it as String }
        // The one that saved them still knows them, and how they ended since.
        if (values.first() != coordinator.id) {
            values.drop(1).chunked(5) { (identity, contact, kind, name, isAgain) ->
                coordinator.interrupted(
                    Key(identity, contact),
                    Request(Kind.valueOf(kind), name, Way.PUBLIC, isAgain = isAgain.toBoolean()),
                )
            }
        }
        coordinator
    },
)
