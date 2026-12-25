/**
 * Offers to add the keys an identity lacks for contact requests, as the
 * reference apps' cards on the DashPay tab do (`DashPayKeysCard.swift`,
 * `MissingDashPayKeysCard.kt`): the classical DashPay keys and the keys for
 * key exchanges, each on a card of its own that shows once Rust said the
 * identity lacks them. Neither needs the other.
 *
 * `Check` asks Rust for both answers, as this app makes no call by itself.
 * `Add keys` prepares the keys of one kind and adds them with one identity
 * update. One update runs at a time for an identity: Rust gives both kinds
 * the same next key ids until one update has landed, so while one runs every
 * `Add keys` is off (`identitiesStore.trackUpdate`, also after the screen was
 * left and opened again).
 *
 * testIDs: `missingKeys-list`, the flow `missingKeys-check`, and per kind
 * `<kind>-card` with the flow `<kind>-add` (`classicalKeys`,
 * `keyExchangeKeys`).
 */
import React from 'react';
import {
  identityNeedsClassicalDashPayKeys,
  identityNeedsKeyExchangeKeys,
  prepareClassicalDashPayKeys,
  prepareKeyExchangeKeys,
  updateIdentity,
} from '@dashevo/react-native-sdk';
import type { IdentityKey } from '@dashevo/react-native-sdk';
import { Section } from '../../components/fields';
import { useScoped } from '../../scoped';
import { Flow, Line } from '../wallet/parts';
import { identitiesStore, isUpdating, useIdentitiesState } from './state';

type KeysCall<T> = (
  managerId: string,
  walletId: string,
  identityId: string,
) => Promise<T>;

interface MissingKeys {
  /** The prefix of the card's testIDs. */
  kind: 'classicalKeys' | 'keyExchangeKeys';
  name: string;
  title: string;
  text: string;
  needs: KeysCall<boolean>;
  prepare: KeysCall<IdentityKey[]>;
}

const KINDS: readonly MissingKeys[] = [
  {
    kind: 'classicalKeys',
    name: 'classical DashPay keys',
    title: 'Turn on contact requests',
    text: "This identity lacks keys it needs to send and receive contact requests. Adding them is paid from the identity's credits.",
    needs: identityNeedsClassicalDashPayKeys,
    prepare: prepareClassicalDashPayKeys,
  },
  {
    kind: 'keyExchangeKeys',
    name: 'keys for key exchanges',
    title: 'Get ready for private key exchanges',
    text: "This identity needs new keys to receive contact requests through a key exchange. Adding them is paid from the identity's credits.",
    needs: identityNeedsKeyExchangeKeys,
    prepare: prepareKeyExchangeKeys,
  },
];

/** What Rust last answered, by kind: whether the identity lacks those keys. */
type Answers = Partial<Record<MissingKeys['kind'], boolean>>;

/** The kinds that are missing; `none` only once Rust answered for every kind, `-` until then. */
function listed(answers: Answers | null): string {
  const names = KINDS.filter(({ kind }) => answers?.[kind] === true).map(({ name }) => name);
  if (names.length > 0) {
    return names.join(', ');
  }
  return KINDS.every(({ kind }) => answers?.[kind] === false) ? 'none' : '-';
}

export function MissingKeysCards({
  managerId,
  walletId,
  identityId,
}: {
  managerId: string;
  walletId: string;
  identityId: string;
}) {
  const { runningUpdates } = useIdentitiesState();
  const [answers, setAnswers] = useScoped<Answers>(
    `${managerId}\n${walletId}\n${identityId}`,
  );
  const updating = isUpdating(runningUpdates, identityId);
  const missing = KINDS.filter(({ kind }) => answers?.[kind] === true);

  const check = async (known: Answers | null) => {
    const results = await Promise.allSettled(
      KINDS.map(({ needs }) => needs(managerId, walletId, identityId)),
    );
    // A question that failed leaves its last answer.
    const next: Answers = { ...known };
    results.forEach((result, index) => {
      if (result.status === 'fulfilled') {
        next[KINDS[index].kind] = result.value;
      }
    });
    setAnswers(next);
    const failed = results.find(result => result.status === 'rejected');
    if (failed !== undefined) {
      throw failed.reason;
    }
    return next;
  };

  const add = async ({ kind, prepare }: MissingKeys) => {
    if (identitiesStore.isUpdating(identityId)) {
      throw new Error(
        'Another update of this identity is still running. Add these keys once it has ended.',
      );
    }
    const rows = await identitiesStore.trackUpdate(
      identityId,
      (async () => {
        const prepared = await prepare(managerId, walletId, identityId);
        // No row means none is needed any more, so there is nothing to update.
        if (prepared.length > 0) {
          await updateIdentity(managerId, walletId, identityId, {
            addPublicKeys: prepared,
            disablePublicKeyIds: [],
          });
        }
        return prepared;
      })(),
    );
    const added: Answers = { ...answers, [kind]: false };
    setAnswers(added);
    // As the reference apps do: the other kind is still offered if missing.
    // The keys were added, so a question that fails now is no failure.
    await check(added).catch(() => undefined);
    return rows;
  };

  return (
    <>
      <Section
        title="Keys for contact requests"
        note="Of updateIdentity's identityId below. Asks the SDK which keys the identity lacks; a card below then adds each kind with one identity update."
        testID="missingKeys"
      >
        <Line
          testID="missingKeys-list"
          label="missing"
          value={listed(answers)}
        />
        <Flow name="missingKeys-check" title="Check" run={() => check(answers)} />
      </Section>
      {missing.map(entry => (
        <Section
          key={entry.kind}
          testID={`${entry.kind}-card`}
          title={entry.title}
          note={entry.text}
        >
          <Flow
            name={`${entry.kind}-add`}
            title="Add keys"
            disabled={updating}
            run={() => add(entry)}
          />
        </Section>
      ))}
    </>
  );
}
