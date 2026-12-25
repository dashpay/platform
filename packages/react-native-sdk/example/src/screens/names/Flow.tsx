/**
 * A button that runs a step of the reference apps' flow rather than one SDK
 * call, for a step the screen may refuse (the guarded Register). testIDs, with
 * `name` its prefix: `<name>-button`, `<name>-status` (`idle`, `running`,
 * `ok`, `error`) and `<name>-output`, the JSON of its last result or error as
 * `Action` shows it. Each SDK call it makes still has its own one-call button
 * on some screen (`Action`).
 */
import React, { ReactNode, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { Button, Section } from '../../components/fields';
import { failureText, successText } from '../../format';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

export function Flow<T>({
  name,
  title,
  note,
  run,
  onSuccess,
  children,
}: {
  name: string;
  title: string;
  note?: string;
  run: () => Promise<T>;
  onSuccess?: (value: T) => void;
  children?: ReactNode;
}) {
  const palette = usePalette();
  const [presses, setPresses] = useState(0);
  const [running, setRunning] = useState(0);
  const [last, setLast] = useState<{ outcome: 'ok' | 'error'; text: string } | null>(null);

  const press = () => {
    const number = presses + 1;
    setPresses(number);
    setRunning(count => count + 1);
    let promise: Promise<T>;
    try {
      promise = run();
    } catch (error) {
      promise = Promise.reject(error);
    }
    promise
      .then(
        value => {
          setLast({ outcome: 'ok', text: successText(number, value) });
          onSuccess?.(value);
        },
        error => setLast({ outcome: 'error', text: failureText(number, error) }),
      )
      .finally(() => setRunning(count => count - 1));
  };

  const status = running > 0 ? 'running' : last?.outcome ?? 'idle';
  return (
    <Section title={title} note={note} testID={`${name}-section`}>
      {children}
      <View style={styles.row}>
        <Button testID={`${name}-button`} title={title} onPress={press} />
        <IdText testID={`${name}-status`} style={[styles.status, { color: palette.muted }]}>
          {status}
        </IdText>
      </View>
      <IdText
        testID={`${name}-output`}
        selectable
        style={[
          styles.output,
          { color: palette.text, backgroundColor: palette.code },
          last === null ? styles.outputEmpty : null,
        ]}
      >
        {last?.text ?? ''}
      </IdText>
    </Section>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 10,
  },
  status: {
    marginLeft: 12,
    fontFamily: monospace,
    fontSize: 13,
  },
  output: {
    marginTop: 8,
    padding: 8,
    borderRadius: 6,
    fontFamily: monospace,
    fontSize: 12,
  },
  outputEmpty: {
    padding: 0,
  },
});
