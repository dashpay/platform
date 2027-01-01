/**
 * Platform queries > Transition status checker (`TransitionStatusCheckView`,
 * `TransitionStatusCheckScreen.kt`): a transition's status from its hash,
 * proved by its block when the node says it is committed (protocol version
 * 15), with the outcome in words.
 */
import React, { useState } from 'react';
import { getStateTransitionStatusByHash } from '@dashevo/react-native-sdk';
import type { TransitionStatusByHash } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';
import { Fields, isoTime } from './parts';
import { TRANSITION_STATUS_PRIVACY } from './SystemQueriesScreen';

/** The outcome in words, as the reference apps' checker says it. */
export function statusHeadline(status: TransitionStatusByHash): string {
  switch (status.status) {
    case 'inBlock':
      return `In block ${status.blockHeight ?? ''}`;
    case 'committedNotProved':
      return `The node says it is in block ${
        status.height ?? ''
      }, but no proved block came back`;
    case 'committedRefuted':
      return `Refuted: the proved block ${
        status.height ?? ''
      } does not hold it`;
    case 'pending':
      return 'Pending: the node has it in its mempool';
    case 'unknown':
      return 'Unknown: the node knows nothing of it';
    default:
      return String(status.status);
  }
}

export function TransitionStatusScreen() {
  const { managerId } = useSession();
  const [transitionHash, setTransitionHash] = useState('');
  const [status, setStatus] = useState<TransitionStatusByHash | null>(null);

  return (
    <>
      <Action
        call="getStateTransitionStatusByHash"
        note={`Proved only when the block the node names holds the transition. ${TRANSITION_STATUS_PRIVACY}`}
        run={() => getStateTransitionStatusByHash(managerId, transitionHash)}
        onSuccess={value => setStatus(value ?? null)}
      >
        <TextField
          testID="getStateTransitionStatusByHash-transitionHash-input"
          label="transitionHash (64 hex characters)"
          value={transitionHash}
          onChangeText={setTransitionHash}
        />
      </Action>
      {status === null ? null : (
        <Fields
          title="Outcome"
          testID="transition-outcome"
          values={[
            ['headline', statusHeadline(status)],
            ['proved', status.proved],
            ['blockHeight', status.blockHeight],
            ['blockHash', status.blockHash],
            [
              'blockTime',
              status.blockTimeMs === null ? null : isoTime(status.blockTimeMs),
            ],
            [
              'transaction',
              status.transaction === null
                ? null
                : `${status.transaction.type}: ${
                    status.transaction.executed
                      ? 'executed'
                      : `failed, code ${status.transaction.code}`
                  }`,
            ],
            ['height', status.height],
            [
              'error',
              status.error === null
                ? null
                : `${status.error.code}: ${status.error.message}`,
            ],
            ['nodeHeight', status.nodeHeight],
          ]}
        />
      )}
    </>
  );
}
