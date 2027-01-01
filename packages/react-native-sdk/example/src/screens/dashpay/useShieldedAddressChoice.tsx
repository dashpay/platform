/**
 * The choice whether an older contact request or reply gives the contact a shielded
 * address: "Don't allow shielded payments" of the other two example apps.
 */
import React, { useState } from 'react';
import type { ShieldedAddressChoice } from '@dashevo/react-native-sdk';
import { ChoiceField } from '../../components/fields';

/** The field for `call`, and what to pass: nothing where the SDK's default is chosen. */
export function useShieldedAddressChoice(call: string) {
  const [choice, setChoice] = useState<ShieldedAddressChoice>('give');
  return {
    arg: choice === 'give' ? undefined : choice,
    field: (
      <ChoiceField
        testID={`${call}-shieldedAddress`}
        label="shieldedAddress (give: left out)"
        options={['give', 'leaveOut'] as const}
        value={choice}
        onChange={setChoice}
      />
    ),
  };
}
