/**
 * DashPay > Add contact from a QR link: send a contact request to the owner
 * of an "Add me" link, who accepts it automatically. The link is pasted, as
 * in SwiftExampleApp's "Add via QR" sheet; KotlinExampleApp scans it with
 * the camera, which this app leaves out (no camera dependency).
 */
import React, { useState } from 'react';
import { sendContactRequestFromQr } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useSession } from '../../session';

export function AddFromQrScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [uri, setUri] = useState('');

  return (
    <>
      <Section
        title="Add via QR link"
        note="The session's identityId sends the request. Paste the dash:?du=...&dapk=... link the contact shows."
      />
      <Action
        call="sendContactRequestFromQr"
        note="Uses managerId, walletId and identityId (senderIdentityId). Public request; it is listed under Contacts and requests once the DashPay sync stores it."
        run={() => sendContactRequestFromQr(managerId, walletId, identityId, uri)}
      >
        <TextField
          testID="sendContactRequestFromQr-uri-input"
          label="uri"
          value={uri}
          onChangeText={setUri}
        />
      </Action>
    </>
  );
}
