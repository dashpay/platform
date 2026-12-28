/**
 * DashPay > Add contact: a first contact request to an identity by its id
 * (`FirstRequestForm`). ← KotlinExampleApp's `AddContactScreen`, SwiftExampleApp's
 * `AddContactView`.
 */
import React, { useState } from 'react';
import { TextField } from '../../components/fields';
import { optionalText } from '../../inputs';
import { useSession } from '../../session';
import { idAsHex } from '../contracts/model';
import { FirstRequestForm } from './FirstRequestForm';

export function AddContactScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [recipientId, setRecipientId] = useState('');
  const [accountLabel, setAccountLabel] = useState('');

  return (
    <FirstRequestForm
      testID="dashpay.addContact"
      title="Add contact"
      note="The session's identityId is the sender. Check finds out how the contact is reached; a name's identity id is on Identities > DPNS names (resolveName)."
      pair={{
        managerId,
        walletId,
        identityId,
        contactId: idAsHex(recipientId.trim()),
      }}
      accountLabel={optionalText(accountLabel.trim())}
    >
      <TextField
        testID="dashpay.addContact.idInput"
        label="recipientId (hex or base58)"
        value={recipientId}
        onChangeText={setRecipientId}
      />
      <TextField
        testID="dashpay.addContact.accountLabel"
        label="account label (optional)"
        value={accountLabel}
        onChangeText={setAccountLabel}
      />
    </FirstRequestForm>
  );
}
