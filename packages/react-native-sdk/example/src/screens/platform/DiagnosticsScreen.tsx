/**
 * Settings > Diagnostics > Run all platform queries (`DiagnosticsView`,
 * `DiagnosticsScreen.kt`; the reference apps' "run all queries"). Runs this
 * area's reads one after another with the reference apps' testnet inputs
 * and lists which passed. A query one SDK
 * lacks runs only on the platform whose SDK has it, as each reference app
 * runs only its own.
 *
 * testIDs: `runAllQueries-button`, `runAllQueries-status` (`idle`,
 * `running <n>/<total>`, then `passed <n>/<total>`) and one row per query,
 * `runAllQueries-result-<name>`.
 */
import React, { useRef, useState } from 'react';
import { Platform, StyleSheet, View } from 'react-native';
import {
  getCurrentEpoch,
  getCurrentQuorumsInfo,
  getEpochsInfo,
  getEvonodesProposedEpochBlocksByIds,
  getEvonodesProposedEpochBlocksByRange,
  getFinalizedEpochInfos,
  getPrefundedSpecializedBalance,
  getProtocolVersionUpgradeState,
  getProtocolVersionUpgradeVoteStatus,
  getSdkStatus,
  getStatus,
  getTotalCreditsInPlatform,
  hasShielded,
  protocolVersionInfo,
  sdkVersion,
} from '@dashevo/react-native-sdk';
import { Button, Section } from '../../components/fields';
import { errorToJson, toJsonText } from '../../format';
import { monospace, usePalette } from '../../theme';
import { useSession } from '../../session';
import { Rows } from './parts';
import { IdText } from '../../components/identified';

/** The testnet inputs of `DiagnosticsView.swift`'s `TestData`. */
export const TEST_DATA = {
  evonodeId: '78adfbe419a528bb0f17e9a31b4ecc4f6b73ad1c97cdcef90f96bb6f0c432c87',
  rangeStartAfter:
    '85F15A31D3838293A9C1D72A1A0FA21E66110CE20878BD4C1024C4AE1D5BE824',
  prefundedSpecializedBalanceId: 'AzaU7zqCT7X1kxh8yWxkT9PxAgNqWDu4Gz13emwcRyAT',
};

interface Query {
  name: string;
  category: 'Environment' | 'Protocol' | 'Epoch' | 'System';
  run: (managerId: string) => Promise<unknown>;
}

const IOS = Platform.OS === 'ios';

/** This area's reads, each with the inputs the reference apps run it with. */
export function diagnosticQueries(): Query[] {
  const queries: (Query | null)[] = [
    IOS
      ? { name: 'getSdkStatus', category: 'Environment', run: getSdkStatus }
      : { name: 'sdkVersion', category: 'Environment', run: () => sdkVersion() },
    IOS
      ? {
          name: 'protocolVersionInfo',
          category: 'Environment',
          run: protocolVersionInfo,
        }
      : {
          name: 'hasShielded',
          category: 'Environment',
          run: () => hasShielded(),
        },
    {
      name: 'getProtocolVersionUpgradeState',
      category: 'Protocol',
      run: getProtocolVersionUpgradeState,
    },
    {
      name: 'getProtocolVersionUpgradeVoteStatus',
      category: 'Protocol',
      run: managerId =>
        getProtocolVersionUpgradeVoteStatus(managerId, null, 5),
    },
    {
      name: 'getEpochsInfo',
      category: 'Epoch',
      run: managerId => getEpochsInfo(managerId, { count: 1, ascending: true }),
    },
    { name: 'getCurrentEpoch', category: 'Epoch', run: getCurrentEpoch },
    IOS
      ? {
          name: 'getFinalizedEpochInfos',
          category: 'Epoch',
          run: managerId =>
            getFinalizedEpochInfos(managerId, { count: 1, ascending: true }),
        }
      : null,
    {
      name: 'getEvonodesProposedEpochBlocksByIds',
      category: 'Epoch',
      run: managerId =>
        getEvonodesProposedEpochBlocksByIds(managerId, 5, [
          TEST_DATA.evonodeId,
        ]),
    },
    {
      name: 'getEvonodesProposedEpochBlocksByRange',
      category: 'Epoch',
      run: managerId =>
        getEvonodesProposedEpochBlocksByRange(
          managerId,
          IOS
            ? {
                epoch: 100,
                limit: 5,
                startAfter: TEST_DATA.rangeStartAfter,
                orderAscending: true,
              }
            : { epoch: 100, limit: 5, startAfter: TEST_DATA.rangeStartAfter },
        ),
    },
    IOS ? { name: 'getStatus', category: 'System', run: getStatus } : null,
    {
      name: 'getTotalCreditsInPlatform',
      category: 'System',
      run: getTotalCreditsInPlatform,
    },
    {
      name: 'getCurrentQuorumsInfo',
      category: 'System',
      run: getCurrentQuorumsInfo,
    },
    {
      name: 'getPrefundedSpecializedBalance',
      category: 'System',
      run: managerId =>
        getPrefundedSpecializedBalance(
          managerId,
          TEST_DATA.prefundedSpecializedBalanceId,
        ),
    },
  ];
  return queries.filter((query): query is Query => query !== null);
}

interface Outcome {
  name: string;
  category: string;
  ok: boolean;
  milliseconds: number;
  text: string;
}

export function DiagnosticsScreen() {
  const palette = usePalette();
  const { managerId } = useSession();
  const running = useRef(false);
  const [status, setStatus] = useState('idle');
  const [outcomes, setOutcomes] = useState<Outcome[]>([]);

  const runAll = async () => {
    if (running.current) {
      return;
    }
    running.current = true;
    const queries = diagnosticQueries();
    const done: Outcome[] = [];
    setOutcomes([]);
    for (const [index, query] of queries.entries()) {
      setStatus(`running ${index + 1}/${queries.length}`);
      const started = Date.now();
      try {
        const value = await query.run(managerId);
        done.push({
          name: query.name,
          category: query.category,
          ok: true,
          milliseconds: Date.now() - started,
          // JSON text results are shown as the text itself.
          text: (typeof value === 'string'
            ? value
            : toJsonText(value ?? null)
          ).slice(0, 200),
        });
      } catch (error) {
        done.push({
          name: query.name,
          category: query.category,
          ok: false,
          milliseconds: Date.now() - started,
          text: toJsonText(errorToJson(error)),
        });
      }
      setOutcomes([...done]);
    }
    const passed = done.filter(outcome => outcome.ok).length;
    setStatus(`passed ${passed}/${done.length}`);
    running.current = false;
  };

  return (
    <>
      <Section
        title="Run all queries"
        note="Runs every query of this area with the reference apps' testnet inputs, one after another. Open a testnet manager first."
      >
        <View style={styles.row}>
          <Button
            testID="runAllQueries-button"
            title="run all"
            onPress={() => {
              runAll().catch(() => undefined);
            }}
          />
          <IdText
            testID="runAllQueries-status"
            style={[styles.status, { color: palette.muted }]}
          >
            {status}
          </IdText>
        </View>
      </Section>
      <Rows
        title="Results"
        testID="runAllQueries-results"
        empty="Not run yet."
        rows={outcomes.map(outcome => ({
          testID: `runAllQueries-result-${outcome.name}`,
          title: `${outcome.ok ? 'ok' : 'failed'}: ${outcome.name} (${
            outcome.category
          }, ${outcome.milliseconds} ms)`,
          subtitle: outcome.text,
        }))}
      />
    </>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 8,
  },
  status: {
    fontFamily: monospace,
    marginLeft: 12,
  },
});
