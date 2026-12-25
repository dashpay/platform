/**
 * Settings > Platform queries > Live events: one event subscription at a
 * time (`subscribeToEvents`, protocol version 16), as the reference apps'
 * Live Events screens show it (`LiveEventsView.swift`,
 * `LiveEventsScreen.kt`). Pick a filter, a contract's documents (an
 * optional document type) or platform addresses, and press
 * `subscribeToEvents`: its events arrive in the list, newest first, with
 * the subscription's resume height. Stop ends it. The resume height is saved
 * per filter at every checkpoint and when the run ends, and
 * `liveEvents-resume-button` fills `fromBlockHeight` with the one saved for
 * the filter shown, to continue from it.
 *
 * Pressing `subscribeToEvents` while a run is open stops that run first, as
 * the reference apps do. Leaving the screen stops the run. What is
 * delivered, and when, is the SDK's: the screen only shows it.
 *
 * testIDs: the call's (`subscribeToEvents-button`, `-status`, `-output`, its
 * fields `subscribeToEvents-<field>-input` and choice
 * `subscribeToEvents-filter-<documents|walletAddresses>`),
 * `liveEvents-walletAddresses-button` and `liveEvents-walletAddresses`,
 * `liveEvents-stop-button`, `liveEvents-resume-button`, `liveEvents-status`,
 * `liveEvents-resumeHeight`, `liveEvents-saved`, `liveEvents-error`,
 * `liveEvents-count`, and the rows `liveEvents-row-<n>` (`-title`,
 * `-subtitle`), `<n>` counting from 1 in the order they arrived.
 */
import React, { useEffect, useRef, useState } from 'react';
import {
  platformAddresses,
  postQuantumAddresses,
  subscribeToEvents,
} from '@dashevo/react-native-sdk';
import type {
  EventSubscription,
  StateTransitionFilter,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { IdText } from '../../components/identified';
import { errorToJson, toJsonText } from '../../format';
import { optionalText, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';
import { StatusRow } from '../sync/syncShared';
import { Rows } from './parts';
import {
  addressList,
  DPNS_CONTRACT_ID,
  filterKey,
  LiveFilterKind,
  LiveRow,
  MAX_ROWS,
  postQuantumFound,
  rowOf,
  saveHeight,
  useSavedHeight,
} from './liveEvents';

const FILTER_KINDS: readonly LiveFilterKind[] = [
  'documents',
  'walletAddresses',
];

/** What the status row says once a run has ended, by how it ended. */
const ENDED = {
  removed: 'Stopped',
  managerClosed: 'Ended: its manager closed',
  failed: 'Ended with an error',
} as const;

export function LiveEventsScreen() {
  const { managerId, walletId, managerStoreNames } = useSession();
  const network = managerStoreNames[managerId] ?? 'unknown network';
  const [kind, setKind] = useState<LiveFilterKind>('documents');
  const [contractId, setContractId] = useState(DPNS_CONTRACT_ID);
  const [documentType, setDocumentType] = useState('');
  const [addresses, setAddresses] = useState('');
  const [walletAddressesNote, setWalletAddressesNote] = useState('');
  const [fromBlockHeight, setFromBlockHeight] = useState('');
  const [status, setStatus] = useState('Not started');
  const [resumeHeight, setResumeHeight] = useState<string | null>(null);
  const [error, setError] = useState('');
  const [rows, setRows] = useState<readonly LiveRow[]>([]);
  const [received, setReceived] = useState(0);

  /** The run open now, if any. */
  const running = useRef<EventSubscription | null>(null);
  /** Set while a run's open waits. */
  const opening = useRef(false);
  /** Bumped by each start, so a run that ends late writes nothing over a newer one. */
  const generation = useRef(0);
  const rowIds = useRef(0);

  const key = filterKey(network, kind, contractId, documentType, addressList(addresses));
  const saved = useSavedHeight(key);

  // Leaving the screen ends the run.
  useEffect(
    () => () => {
      generation.current += 1;
      running.current?.remove();
    },
    [],
  );

  const start = async (): Promise<string> => {
    running.current?.remove();
    running.current = null;
    generation.current += 1;
    const run = generation.current;
    const runKey = key;
    const from = optionalText(fromBlockHeight);
    const filters: StateTransitionFilter[] =
      kind === 'documents'
        ? [
            withoutOmitted({
              type: 'documents' as const,
              dataContractId: contractId,
              documentTypeName: optionalText(documentType),
            }),
          ]
        : [{ type: 'addresses', addresses: addressList(addresses) }];
    setRows([]);
    setReceived(0);
    setError('');
    setResumeHeight(null);
    setStatus(
      from === undefined ? 'Opening live' : `Opening from height ${from}`,
    );

    let subscription: EventSubscription;
    opening.current = true;
    try {
      subscription = await subscribeToEvents(
        managerId,
        filters,
        withoutOmitted({ fromBlockHeight: from }),
        event => {
          if (generation.current !== run) {
            return;
          }
          rowIds.current += 1;
          const row = rowOf(event, rowIds.current);
          setRows(current => [row, ...current].slice(0, MAX_ROWS));
          setReceived(count => count + 1);
          // The listener is never called before the open resolved.
          setResumeHeight(subscription.resumeHeight);
          if (event.type === 'checkpoint') {
            saveHeight(runKey, subscription.resumeHeight);
          } else if (event.type === 'interrupted') {
            setStatus(
              'Interrupted: no source can stream; read another way until resumed',
            );
          } else if (event.type === 'resumed') {
            setStatus('Streaming');
          }
        },
      );
    } catch (failure) {
      if (generation.current === run) {
        opening.current = false;
        setStatus('Could not open');
        setError(toJsonText(errorToJson(failure)));
      }
      throw failure;
    }

    if (generation.current !== run) {
      // Stopped, replaced or left while it opened.
      subscription.remove();
      return subscription.resumeHeight;
    }
    opening.current = false;
    running.current = subscription;
    setStatus('Streaming');
    setResumeHeight(subscription.resumeHeight);
    subscription.ended.then(end => {
      saveHeight(runKey, end.resumeHeight);
      if (generation.current !== run) {
        return;
      }
      running.current = null;
      setResumeHeight(end.resumeHeight);
      setStatus(ENDED[end.kind]);
      if (end.kind === 'failed') {
        setError(toJsonText(errorToJson(end.error)));
      }
    });
    return subscription.resumeHeight;
  };

  const stop = () => {
    if (running.current !== null) {
      setStatus('Stopping');
      running.current.remove();
    } else if (opening.current) {
      // The open still waits: drop its run, and remove it once it opens.
      opening.current = false;
      generation.current += 1;
      setStatus('Stopped');
    }
  };

  const fillWalletAddresses = () => {
    setWalletAddressesNote('Reading…');
    // Both kinds: from protocol version 16 only a post-quantum address can be
    // credited. Read apart, as the stored rows are there also for a wallet
    // the manager has not loaded, which the post-quantum call refuses.
    Promise.allSettled([
      platformAddresses(managerId, walletId),
      postQuantumAddresses(managerId, walletId),
    ]).then(([stored, postQuantum]) => {
      const found: string[] = [];
      const notes: string[] = [];
      if (stored.status === 'fulfilled') {
        found.push(...stored.value.map(row => row.address));
        notes.push(`${stored.value.length} P2PKH platform addresses`);
      } else {
        notes.push(`P2PKH: ${toJsonText(errorToJson(stored.reason))}`);
      }
      if (postQuantum.status === 'fulfilled') {
        found.push(...postQuantum.value.map(record => record.address.bech32m));
        notes.push(postQuantumFound(postQuantum.value.length));
      } else {
        notes.push(
          `Post-quantum: ${toJsonText(errorToJson(postQuantum.reason))}`,
        );
      }
      if (found.length > 0) {
        setAddresses(found.join('\n'));
      }
      setWalletAddressesNote(notes.join('\n'));
    });
  };

  return (
    <>
      <Section
        title="Live events"
        testID="liveEvents-state"
        note="Committed state transitions that match the filter, as they happen (protocol version 16). A checkpoint at height h means every match through h was delivered; a transition can arrive twice; a failed one never arrives. Matched filters are the node's word, not proved."
      >
        <StatusRow testID="liveEvents-status" label="Status" value={status} />
        <StatusRow
          testID="liveEvents-resumeHeight"
          label="Resume height"
          value={resumeHeight ?? '-'}
        />
        <StatusRow
          testID="liveEvents-saved"
          label="Saved for filter"
          value={saved ?? '(none saved)'}
        />
        <StatusRow
          testID="liveEvents-count"
          label="Received"
          value={String(received)}
        />
        {error === '' ? null : (
          <IdText testID="liveEvents-error">{error}</IdText>
        )}
        <Button testID="liveEvents-stop-button" title="Stop" onPress={stop} />
      </Section>

      <Action
        call="subscribeToEvents"
        note="Uses managerId. Opens the subscription and resolves its first resume height; the events go to the list below. A run already open is stopped first."
        run={start}
      >
        <ChoiceField
          testID="subscribeToEvents-filter"
          label="filter"
          options={FILTER_KINDS}
          value={kind}
          onChange={setKind}
        />
        {kind === 'documents' ? (
          <>
            <TextField
              testID="subscribeToEvents-contractId-input"
              label="dataContractId (base58)"
              value={contractId}
              onChangeText={setContractId}
            />
            <TextField
              testID="subscribeToEvents-documentType-input"
              label="documentTypeName (empty: every type)"
              value={documentType}
              onChangeText={setDocumentType}
            />
          </>
        ) : (
          <>
            <TextField
              testID="subscribeToEvents-addresses-input"
              label="addresses (bech32m, one per line)"
              value={addresses}
              onChangeText={setAddresses}
            />
            <Button
              testID="liveEvents-walletAddresses-button"
              title="Use the session wallet's platform addresses"
              onPress={fillWalletAddresses}
            />
            {walletAddressesNote === '' ? null : (
              <IdText testID="liveEvents-walletAddresses">
                {walletAddressesNote}
              </IdText>
            )}
          </>
        )}
        <TextField
          testID="subscribeToEvents-fromBlockHeight-input"
          label="fromBlockHeight (empty: a live start)"
          value={fromBlockHeight}
          onChangeText={setFromBlockHeight}
        />
        <Button
          testID="liveEvents-resume-button"
          title={
            saved === undefined
              ? 'Resume from saved height (none saved)'
              : `Resume from saved height ${saved}`
          }
          onPress={() => {
            if (saved !== undefined) {
              setFromBlockHeight(saved);
            }
          }}
        />
      </Action>

      <Rows
        title={`Events (newest first, at most ${MAX_ROWS})`}
        testID="liveEvents-rows"
        empty="No event yet."
        rows={rows.map(row => ({
          testID: `liveEvents-row-${row.id}`,
          title: row.title,
          subtitle: row.subtitle,
        }))}
      />
    </>
  );
}
