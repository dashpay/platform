/**
 * DashPay > Ignored senders: the senders the session identity ignores, as
 * stored, and un-ignoring one (a row tap fills its id), as the reference
 * apps' Ignored lists do.
 */
import React, { useState } from 'react';
import {
  dashPayIgnoredSenders,
  unignoreContactSender,
} from '@dashevo/react-native-sdk';
import type { StoredIgnoredSender } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';
import { msTime, shortId } from './dashpayRows';
import { Rows } from './Rows';

export function IgnoredSendersScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [rows, setRows] = useState<StoredIgnoredSender[]>([]);
  const [senderId, setSenderId] = useState('');

  return (
    <>
      <Action
        call="dashPayIgnoredSenders"
        note="Uses managerId and identityId (ownerIdentityId). The stored rows. Tap one to fill unignoreContactSender."
        run={() => dashPayIgnoredSenders(managerId, identityId)}
        onSuccess={value => setRows(Array.isArray(value) ? value : [])}
      >
        <Rows
          testID="ignored"
          title="Ignored senders"
          rows={rows.map(row => ({
            key: row.ignoredSenderId,
            title: shortId(row.ignoredSenderId),
            detail: `${row.ignoredSenderId}\nignored at ${msTime(row.ignoredAtMs)}`,
          }))}
          empty="No ignored senders."
          onPress={index => setSenderId(rows[index].ignoredSenderId)}
        />
      </Action>

      <Action
        call="unignoreContactSender"
        note="Uses managerId, walletId and identityId (ourIdentityId). The next sync reads the sender's requests again."
        run={() => unignoreContactSender(managerId, walletId, identityId, senderId)}
      >
        <TextField
          testID="unignoreContactSender-contactIdentityId-input"
          label="contactIdentityId"
          value={senderId}
          onChangeText={setSenderId}
        />
      </Action>
    </>
  );
}
