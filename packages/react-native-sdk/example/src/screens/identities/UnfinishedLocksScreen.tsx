/**
 * The asset locks for an identity's registration or top-up that the wallet has
 * not finished. While one is open, Rust refuses a new registration or top-up
 * for the same purpose (wallet code 132, whose `unfinishedAssetLocks` names
 * the locks), also after a restart. Tap a lock to choose it, then resume it
 * with the screen Rust's `action` asks for, or agree to pay beside it. As
 * SwiftExampleApp's `UnfinishedAssetLocksList` and `UnfinishedLockWarningView`.
 */
import React from 'react';
import {
  acknowledgeUnfinishedAssetLock,
  refreshUnfinishedAssetLocks,
  unfinishedAssetLocks,
} from '@dashevo/react-native-sdk';
import type { UnfinishedAssetLock } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenParams } from '../../navigation/types';
import { useScoped, useScopedRead } from '../../scoped';
import { useSession } from '../../session';
import { unfinishedLockLabel, unfinishedLockStep } from './format';
import { Link, RowList } from './rows';

/** The screen that takes the lock further, `null` when none does. */
function nextScreen(lock: UnfinishedAssetLock): { screen: string; params: ScreenParams } | null {
  const outPoint = { outPointTxid: lock.outPointTxid, outPointVout: String(lock.outPointVout) };
  switch (lock.action.kind) {
    case 'registerIdentity':
      return { screen: 'identity-create', params: { ...outPoint, identityIndex: String(lock.action.identityIndex) } };
    case 'topUpIdentity':
      return { screen: 'identity-top-up', params: { ...outPoint, identityId: lock.action.identityId ?? '' } };
    case 'assignRecipient':
      // It starts with no identity, never the session's.
      return { screen: 'identity-top-up', params: { ...outPoint, identityId: '' } };
    case 'loadIdentity':
      // Its `discoverIdentities` loads the identity into the wallet.
      return { screen: 'wallet', params: {} };
    default:
      return null;
  }
}

const lockKey = (lock: UnfinishedAssetLock) => `${lock.outPointTxid}:${lock.outPointVout}`;

export function UnfinishedLocksScreen() {
  const { managerId, walletId } = useSession();
  // One wallet's locks say nothing about another's.
  const handles = `${managerId}\n${walletId}`;
  const [locks, startRead] = useScopedRead<readonly UnfinishedAssetLock[]>(handles);
  const [chosenKey, setChosenKey] = useScoped<string>(handles);
  const [typedTxid, setTxid] = useScoped<string>(handles);
  const [typedVout, setVout] = useScoped<string>(handles);
  const txid = typedTxid ?? '';
  const vout = typedVout ?? '';
  // Looked up in the list shown now, so a lock that left it is never offered.
  const chosen = locks?.find(lock => lockKey(lock) === chosenKey) ?? null;
  const next = chosen === null ? null : nextScreen(chosen);

  return (
    <>
      <Action
        call="refreshUnfinishedAssetLocks"
        note="Uses managerId and walletId. Asks Platform which locks were used. It clears the list below, which may show a used one: read it again. Sends nothing that costs."
        run={() =>
          refreshUnfinishedAssetLocks(managerId, walletId).then(refresh => {
            // A read of its own, so one still running cannot bring back a lock
            // that was used up.
            startRead()(null);
            return refresh;
          })
        }
      />

      <Action
        call="unfinishedAssetLocks"
        note="Uses managerId and walletId. Tap a lock below to choose it."
        run={() => {
          const setLocks = startRead();
          return unfinishedAssetLocks(managerId, walletId).then(rows => {
            setLocks(Array.isArray(rows) ? rows : []);
            return rows;
          });
        }}
      />
      <RowList
        list="unfinishedLocks"
        title="Unfinished asset locks"
        empty={locks === null ? 'None read yet.' : 'None.'}
        rows={(locks ?? []).map(lock => ({
          title: unfinishedLockLabel(lock),
          detail: unfinishedLockStep(lock),
          onPress: () => {
            setChosenKey(lockKey(lock));
            setTxid(lock.outPointTxid);
            setVout(String(lock.outPointVout));
          },
        }))}
      />

      {chosen === null || next === null ? null : (
        <Section title="Finish the chosen lock" note={unfinishedLockStep(chosen)}>
          <Link
            testID="unfinishedLocks-next"
            title="Open the screen for it"
            screen={next.screen}
            params={{ ...next.params, managerId, walletId }}
          />
        </Section>
      )}

      <Action
        call="acknowledgeUnfinishedAssetLock"
        note="Uses managerId, walletId and the outpoint. Agrees to pay with a new lock although this one is unfinished: it may still go through, and then both pay. Only for a lock a refusal (code 132) has named, until the wallet is loaded again. Code 23: nothing to agree to, go on. Code 24: the lock was used, so look at your identities before you pay again."
        run={() =>
          acknowledgeUnfinishedAssetLock(managerId, walletId, {
            txid,
            vout: requiredNumberArg(vout),
          })
        }
      >
        <TextField
          testID="acknowledgeUnfinishedAssetLock-txid-input"
          label="txid"
          value={txid}
          onChangeText={setTxid}
        />
        <TextField
          testID="acknowledgeUnfinishedAssetLock-vout-input"
          label="vout"
          value={vout}
          onChangeText={setVout}
        />
      </Action>
    </>
  );
}
