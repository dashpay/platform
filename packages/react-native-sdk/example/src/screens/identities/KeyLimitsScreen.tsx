/**
 * Raise a key's limits, as the reference apps' key limits screens: preview
 * the update Rust would make (the new budget and expiry, and the key that
 * signs), then send exactly that preview.
 */
import React, { useState } from 'react';
import {
  previewIdentityKeyLimitsUpdate,
  updateIdentityKeyLimitsAsReviewed,
  updateIdentityKeyLimitsAsReviewedWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  KeyLimitsUpdatePreview,
  PreviewKeyLimitsUpdateArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { jsonArg, optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';

export function KeyLimitsScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const [keyId, setKeyId] = useState(params.keyId ?? '');
  const [addBudget, setAddBudget] = useState('');
  const [expiresAt, setExpiresAt] = useState('');
  const [reviewed, setReviewed] = useState('');

  return (
    <>
      <Action
        call="previewIdentityKeyLimitsUpdate"
        note="Uses managerId and walletId. Empty limits are left out. The preview fills the reviewed update below."
        run={() =>
          previewIdentityKeyLimitsUpdate(
            managerId,
            walletId,
            withoutOmitted<PreviewKeyLimitsUpdateArgs>({
              identityId,
              keyId: requiredNumberArg(keyId),
              addBudget: optionalText(addBudget),
              expiresAt: optionalText(expiresAt),
            }),
          )
        }
        onSuccess={preview => {
          if (preview !== null && typeof preview === 'object') {
            setReviewed(JSON.stringify(preview));
          }
        }}
      >
        <TextField testID="previewIdentityKeyLimitsUpdate-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
        <TextField testID="previewIdentityKeyLimitsUpdate-keyId-input" label="keyId" value={keyId} onChangeText={setKeyId} />
        <TextField
          testID="previewIdentityKeyLimitsUpdate-addBudget-input"
          label="addBudget (credits)"
          value={addBudget}
          onChangeText={setAddBudget}
        />
        <TextField
          testID="previewIdentityKeyLimitsUpdate-expiresAt-input"
          label="expiresAt (block time, ms)"
          value={expiresAt}
          onChangeText={setExpiresAt}
        />
      </Action>

      <Action
        call="updateIdentityKeyLimitsAsReviewed"
        note="Uses managerId and walletId. Sends the reviewed preview as it is."
        run={() => updateIdentityKeyLimitsAsReviewed(managerId, walletId, jsonArg(reviewed) as KeyLimitsUpdatePreview)}
      >
        <TextField
          testID="updateIdentityKeyLimitsAsReviewed-preview-input"
          label="preview (JSON)"
          value={reviewed}
          onChangeText={setReviewed}
        />
      </Action>

      <Action
        call="updateIdentityKeyLimitsAsReviewedWithWaitResult"
        note="The same update with the preview above, returning the evidence of its wait (one step, identity_key_limits_update). It is an update of its own: press one of the two."
        run={() =>
          updateIdentityKeyLimitsAsReviewedWithWaitResult(managerId, walletId, jsonArg(reviewed) as KeyLimitsUpdatePreview)
        }
      />
    </>
  );
}
