/**
 * Settings > Diagnostics > Run all platform queries (`DiagnosticsView`,
 * `DiagnosticsScreen.kt`; the reference apps' "run all queries"). Runs
 * the reads of every area's query screens one after another with the
 * reference apps' testnet inputs (`diagnosticQueries.ts`) and lists which
 * passed.
 *
 * testIDs: `runAllQueries-button`, `runAllQueries-status` (`idle`,
 * `running <n>/<total>`, then `passed <n>/<total>`) and one row per query,
 * `runAllQueries-result-<name>`.
 */
import React, { useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { Button, Section } from '../../components/fields';
import { errorToJson, toJsonText } from '../../format';
import { monospace, usePalette } from '../../theme';
import { useSession } from '../../session';
import { diagnosticQueries } from './diagnosticQueries';
import { Rows } from './parts';
import { IdText } from '../../components/identified';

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
        note="Runs the queries of every area with the reference apps' testnet inputs, one after another. Open a testnet manager first."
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
