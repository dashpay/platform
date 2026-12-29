/**
 * Said where a private payment can be missing because the wallet cannot name the
 * contact whose address it was paid to, with the read of the contact requests that
 * can tell: the one the lists of requests offer too.
 *
 * testIDs: `<name>.note` and the flow `<name>.readRequests`, which is not there
 * while the requests are read or once they were read to the end.
 */
import React from 'react';
import { useSession } from '../../session';
import { UNKNOWN_CONTACT_NOTE } from '../shielded/receivedPayments';
import { Flow } from '../wallet/parts';
import { Message } from './ContactRequestParts';
import {
  contactRequestReads,
  readStateControl,
  readStateOf,
  useContactRequestReads,
} from './contactRequestReads';

export function UnnamedPayments({
  name,
  onRead,
}: {
  name: string;
  /** After the requests were read, to the end or not. */
  onRead: () => Promise<unknown>;
}) {
  const { managerId, walletId, identityId } = useSession();
  const control = readStateControl(
    readStateOf(useContactRequestReads(), managerId, walletId, identityId),
    true,
  );
  return (
    <>
      <Message testID={`${name}.note`} tone="waiting">
        {UNKNOWN_CONTACT_NOTE}
      </Message>
      {control === null ? null : (
        <Flow
          name={`${name}.readRequests`}
          title={control}
          run={async () => {
            const read = await contactRequestReads.refresh(
              managerId,
              walletId,
              identityId,
            );
            await onRead();
            return read;
          }}
        />
      )}
    </>
  );
}
