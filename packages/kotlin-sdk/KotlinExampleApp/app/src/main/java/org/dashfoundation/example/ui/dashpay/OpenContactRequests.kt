package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way

/**
 * Keeps the requests of which it is not known how they ended
 * ([ContactRequestCoordinator.State.open]) in what Android saves of the app. A request
 * runs outside the screens, and an app that the system closes takes along all that
 * [coordinator] knew of it. The app that comes back then sends nothing to that contact
 * until all requests were read ([ContactRequestCoordinator.State.unseen]). For the root
 * of the app, not for a screen: the user may have left the one that sent it.
 */
@Composable
internal fun KeepOpenRequests(coordinator: ContactRequestCoordinator) {
    // Restored while this is composed, so before a screen can offer anything.
    rememberSaveable(saver = openRequestsSaver(coordinator)) { coordinator }
}

private fun openRequestsSaver(coordinator: ContactRequestCoordinator) = Saver<ContactRequestCoordinator, Any>(
    save = {
        val requests = coordinator.state.value.open.flatMap { (key, request) ->
            listOf(key.identityIdHex, key.contactIdHex, request.kind.name, request.contactName, request.way.name)
        }
        ArrayList(listOf(coordinator.id) + requests)
    },
    restore = { saved ->
        val values = (saved as List<*>).map { it as String }
        // The one that saved them still knows them, and how they ended since.
        if (values.first() != coordinator.id) {
            values.drop(1).chunked(5) { (identity, contact, kind, name, way) ->
                coordinator.mayHaveSent(Key(identity, contact), Request(Kind.valueOf(kind), name, Way.valueOf(way)))
            }
        }
        coordinator
    },
)
