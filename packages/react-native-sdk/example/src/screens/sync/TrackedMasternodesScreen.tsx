/**
 * Find a masternode no wallet here owns, follow it, and list the ones
 * already followed: the reference apps' Tracked Masternodes screen
 * (`TrackedMasternodesView.swift`, `TrackedMasternodesScreen.kt`). The SDK
 * reads the search text, does the lookup and keeps the set
 * (`locateMasternode`, `trackMasternode`, `trackedMasternodes`); this screen
 * shows what it answers. A tracked row opens the masternode's screen.
 *
 * Unlike the app's call screens, this one follows the reference apps'
 * screen: it reads the tracked list by itself each time it is shown, its
 * buttons run flows of several calls, and its testIDs are the reference
 * apps' identifiers. The same calls, one press each with the raw result,
 * are on Tracked masternode calls.
 *
 * Everything here belongs to the session's manager and its network. When
 * either changes, the screen starts over and an answer to a call made
 * before the change is dropped. With no manager in the session it calls
 * nothing.
 *
 * The search text may be a private key. The field is masked, and the text
 * is kept in this component's state only: never in navigation params, a
 * store, a log or the clipboard. It is cleared once a search returned a
 * result, when the manager or network changes, and when the screen is no
 * longer the one shown; it stays after a refused search, to be corrected.
 */
import React, { useEffect, useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import {
  locateMasternode,
  trackedMasternodes,
  trackedMasternodesAreDurable,
  trackMasternode,
} from '@dashevo/react-native-sdk';
import type {
  Masternode,
  MasternodeLocateMatch,
  MasternodeLocateResult,
} from '@dashevo/react-native-sdk';
import { Section, TextField } from '../../components/fields';
import { IdText } from '../../components/identified';
import { useNavigation, useScreenShown } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { monospace, usePalette } from '../../theme';
import { rowsOf } from '../wallet/parts';
import { masternodeStatus } from './MasternodesScreen';
import {
  describeError,
  managerScope,
  proTxHashShort,
  roleName,
  typeName,
} from './trackedMasternodeLogic';
import { ErrorText, FlowButton, Note, Toggle } from './trackedMasternodeParts';

export function TrackedMasternodesScreen() {
  const { managerId, managerStoreNames } = useSession();
  // A new manager or network gives a new instance: nothing typed, found or
  // listed for the earlier one is kept, the search text included.
  return (
    <TrackedMasternodes
      key={managerScope(managerId, managerStoreNames)}
      managerId={managerId}
    />
  );
}

function TrackedMasternodes({ managerId }: { managerId: string }) {
  const { push } = useNavigation();
  const shown = useScreenShown();
  const hasManager = managerId !== '';

  const [records, setRecords] = useState<Masternode[]>([]);
  const [listError, setListError] = useState<string | null>(null);
  const [durable, setDurable] = useState(true);

  const [searchText, setSearchText] = useState('');
  // Off by default: the Platform lookup shows the key's hash to a node.
  const [searchPlatform, setSearchPlatform] = useState(false);
  const [searching, setSearching] = useState(false);
  const [result, setResult] = useState<MasternodeLocateResult | null>(null);
  const [searchError, setSearchError] = useState<string | null>(null);

  const [labelText, setLabelText] = useState('');
  const [tracking, setTracking] = useState(false);
  const [trackError, setTrackError] = useState<string | null>(null);

  // False once this instance is gone (the manager or network changed, or
  // the screen was closed): an answer that arrives then is dropped.
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  // Counts the list reads: an answer is shown only while its read is still
  // the latest one started, so an earlier read that returns late never puts
  // an older list (or its error) over a newer one.
  const listReads = useRef(0);
  const readList = async () => {
    listReads.current += 1;
    const started = listReads.current;
    const latest = () => alive.current && started === listReads.current;
    try {
      const read = rowsOf<Masternode>(await trackedMasternodes(managerId));
      if (latest()) {
        setRecords(read);
        setListError(null);
      }
    } catch (error) {
      // The list shown stays the one read before.
      if (latest()) {
        setListError(describeError(error));
      }
    }
  };

  // Each time the screen is shown: the list is read again, as a masternode
  // may have been renamed or untracked on its own screen. Leaving drops the
  // search text.
  useEffect(() => {
    if (!shown) {
      setSearchText('');
      return;
    }
    if (!hasManager) {
      return;
    }
    readList();
    trackedMasternodesAreDurable(managerId).then(
      value => {
        if (alive.current) {
          // Anything but a clear "no" shows no warning.
          setDurable(value !== false);
        }
      },
      () => undefined,
    );
    // `readList` reads the manager of this instance, which never changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown, hasManager, managerId]);

  const search = async () => {
    if (!hasManager || searching || searchText === '') {
      return;
    }
    const query = searchText;
    setSearching(true);
    setResult(null);
    setSearchError(null);
    setTrackError(null);
    try {
      const found = await locateMasternode(managerId, query, searchPlatform);
      if (!alive.current) {
        return;
      }
      setResult(found ?? null);
      // Once a search returned a result, the text is not needed again.
      setSearchText('');
    } catch (error) {
      if (!alive.current) {
        return;
      }
      setSearchError(describeError(error));
    } finally {
      if (alive.current) {
        setSearching(false);
      }
    }
    await readList();
  };

  /**
   * Whether `match` is tracked now. Read from the current list: the match's
   * own flag is from the time of the search, and a masternode can be
   * tracked or untracked while its match is still on screen.
   */
  const isTracked = (match: MasternodeLocateMatch) =>
    records.some(record => record.proTxHash === match.proTxHash);

  const track = async (match: MasternodeLocateMatch) => {
    if (!hasManager || tracking) {
      return;
    }
    const label = labelText;
    setTracking(true);
    try {
      await trackMasternode(managerId, match.proTxHash, label);
      if (!alive.current) {
        return;
      }
      setLabelText('');
      setTrackError(null);
    } catch (error) {
      if (!alive.current) {
        return;
      }
      setTrackError(describeError(error));
    } finally {
      if (alive.current) {
        setTracking(false);
      }
    }
    await readList();
  };

  const matches = result?.matches ?? [];

  return (
    <>
      <Section
        title="Find a Masternode"
        note="The text is hidden because it can be a private key. A key is used for this search only and is never stored. The Platform lookup shows the key's hash to a node."
      >
        <TextField
          testID="trackedMasternodes.searchField"
          label="proTxHash, service address or key"
          value={searchText}
          // Not while a search runs: its answer clears the field.
          onChangeText={text => {
            if (!searching) {
              setSearchText(text);
            }
          }}
          secret
        />
        <Toggle
          testID="trackedMasternodes.searchPlatformToggle"
          label="Look up owner and payout keys on Platform"
          value={searchPlatform}
          onChange={setSearchPlatform}
          disabled={searching}
        />
        <FlowButton
          testID="trackedMasternodes.searchButton"
          title="Find"
          busy={searching}
          disabled={!hasManager || searchText === ''}
          onPress={search}
        />
        {searchError === null ? null : (
          <ErrorText
            testID="trackedMasternodes.searchError"
            text={searchError}
          />
        )}
        {hasManager ? null : (
          <Note
            testID="trackedMasternodes.noManager"
            text="Open a manager first (Wallets > Manager and wallets)."
          />
        )}
      </Section>

      {result === null ? null : (
        <Section title="Matches">
          {matches.length === 0 ? (
            <>
              <Note
                testID="trackedMasternodes.noMatches"
                text="No masternode on the current list matches."
              />
              {result.platformLookup === 'notRequested' ? (
                <Note text="Owner and payout keys are found only with the Platform lookup on." />
              ) : null}
            </>
          ) : null}
          {result.platformLookup === 'unavailable' ? (
            <ErrorText
              testID="trackedMasternodes.platformLookupError"
              text={`The Platform lookup failed, so owner and payout keys were not checked. ${
                result.platformError ?? ''
              }`}
            />
          ) : null}
          {matches.some(
            match => match.inWalletId === null && !isTracked(match),
          ) ? (
            <TextField
              testID="trackedMasternodes.labelField"
              label="Label (optional)"
              value={labelText}
              onChangeText={setLabelText}
            />
          ) : null}
          {matches.map(match => (
            <MatchRow
              key={match.proTxHash}
              match={match}
              tracked={isTracked(match)}
              trackEnabled={!tracking}
              onTrack={() => track(match)}
            />
          ))}
          {trackError === null ? null : (
            <ErrorText
              testID="trackedMasternodes.trackError"
              text={trackError}
            />
          )}
        </Section>
      )}

      <Section
        title="Tracked"
        note="The stored set is read back by loadWallets: run it on a newly opened manager before tracking anything."
      >
        {listError === null ? null : (
          <ErrorText testID="trackedMasternodes.listError" text={listError} />
        )}
        {records.length === 0 ? (
          <Note
            testID="trackedMasternodes.empty"
            text="No tracked masternodes. Find one above to follow it."
          />
        ) : null}
        {records.map(record => (
          <TrackedRow
            key={record.proTxHash}
            record={record}
            // Only the proTxHash goes to the masternode's screen.
            onPress={() =>
              push('trackedMasternodeDetail', { proTxHash: record.proTxHash })
            }
          />
        ))}
        {hasManager && !durable ? (
          <Note text="Tracked masternodes are forgotten when the app closes." />
        ) : null}
      </Section>
    </>
  );
}

function MatchRow({
  match,
  tracked,
  trackEnabled,
  onTrack,
}: {
  match: MasternodeLocateMatch;
  tracked: boolean;
  trackEnabled: boolean;
  onTrack: () => void;
}) {
  const palette = usePalette();
  const short = proTxHashShort(match.proTxHash);
  const matchedKeys = match.matchedKeys ?? [];
  return (
    <View style={[styles.row, { borderColor: palette.border }]}>
      <View style={styles.heading}>
        <Text style={[styles.title, { color: palette.text }]}>
          {typeName(match.isEvonode)}
        </Text>
        {match.inWalletId !== null ? (
          <Note
            testID={`trackedMasternodes.matchNote.${short}`}
            text="Already in a wallet"
          />
        ) : tracked ? (
          <Note
            testID={`trackedMasternodes.matchNote.${short}`}
            text="Already tracked"
          />
        ) : (
          <FlowButton
            testID={`trackedMasternodes.track.${short}`}
            title="Track"
            disabled={!trackEnabled}
            onPress={onTrack}
          />
        )}
      </View>
      <Text style={[styles.detail, { color: palette.muted }]}>
        {match.serviceAddress ?? 'No service address'}
      </Text>
      <Text style={[styles.detail, { color: palette.muted }]}>
        {/* A match is on the current list, so it is active or PoSe-banned. */}
        {`${short} · ${masternodeStatus(match.isValid ? 0 : 1)}`}
      </Text>
      {matchedKeys.length === 0 ? null : (
        <Note
          testID={`trackedMasternodes.matchKeyRoles.${short}`}
          text={`Key role: ${matchedKeys.map(roleName).join(', ')}`}
        />
      )}
    </View>
  );
}

function TrackedRow({
  record,
  onPress,
}: {
  record: Masternode;
  onPress: () => void;
}) {
  const palette = usePalette();
  const short = proTxHashShort(record.proTxHash);
  return (
    <Pressable
      testID={`trackedMasternodes.row.${short}`}
      accessibilityRole="button"
      onPress={onPress}
      style={[styles.row, { borderColor: palette.border }]}
    >
      <View style={styles.heading}>
        <IdText
          style={[
            styles.title,
            { color: record.label === null ? palette.muted : palette.text },
          ]}
        >
          {record.label ?? 'No label'}
        </IdText>
        <Text style={{ color: palette.accent }}>
          {typeName(record.isEvonode)}
        </Text>
      </View>
      <Text style={[styles.detail, { color: palette.muted }]}>
        {record.serviceAddress ?? 'No service address'}
      </Text>
      <Text style={[styles.detail, { color: palette.muted }]}>
        {`${short} · ${masternodeStatus(record.status)}`}
      </Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  row: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingVertical: 8,
    marginTop: 8,
  },
  heading: {
    flexDirection: 'row',
    alignItems: 'center',
  },
  title: {
    flex: 1,
    fontWeight: '600',
  },
  detail: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 2,
  },
});
