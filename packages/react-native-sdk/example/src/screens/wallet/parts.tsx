/**
 * Pieces the wallet screens share: a tappable row of a list, a line of
 * text, and the status and output of a flow that chains several calls (the
 * app logic the reference apps keep in their own code), which the shared
 * `Action` does not cover since an Action is exactly one call.
 *
 * testIDs of a flow `name`: `<name>-button`, `<name>-status` (`idle`,
 * `running`, `ok` or `error`) and `<name>-output` (JSON of the last run). One
 * that pays sets `pays`, as an `Action` does.
 */
import React, { ReactNode, useEffect, useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { failureText, successText } from '../../format';
import { monospace, usePalette } from '../../theme';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button } from '../../components/fields';
import { IdText } from '../../components/identified';

/** A row of a list; tapping it opens its detail. */
export function Row({
  testID,
  title,
  detail,
  onPress,
}: {
  testID: string;
  title: string;
  detail?: string;
  onPress?: () => void;
}) {
  const palette = usePalette();
  return (
    <Pressable
      testID={testID}
      accessibilityRole={onPress === undefined ? undefined : 'button'}
      onPress={onPress}
      style={[styles.row, { borderColor: palette.border }]}
    >
      <Text style={[styles.rowTitle, { color: palette.text }]} selectable>
        {title}
      </Text>
      {detail === undefined ? null : (
        <Text style={[styles.rowDetail, { color: palette.muted }]} selectable>
          {detail}
        </Text>
      )}
    </Pressable>
  );
}

/** A labelled value. */
export function Line({
  testID,
  label,
  value,
}: {
  testID?: string;
  label: string;
  value: string;
}) {
  const palette = usePalette();
  return (
    <View style={styles.line}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <IdText
        testID={testID}
        selectable
        style={[styles.value, { color: palette.text }]}
      >
        {value}
      </IdText>
    </View>
  );
}

/**
 * A button running a flow of several calls, with its status and output.
 * Each change of `clearKey` empties the output and returns the status to
 * `idle`; a run still in flight then shows its own outcome when it ends, so
 * the flow itself must refuse a result that is no longer wanted.
 */
export function Flow({
  name,
  title,
  run,
  clearKey,
  disabled,
  pays = false,
  noteOfError,
  children,
}: {
  name: string;
  title: string;
  run: () => Promise<unknown>;
  clearKey?: number;
  /** Turns the button off; a run in flight goes on. */
  disabled?: boolean;
  /** Keeps what the run came to in view. */
  pays?: boolean;
  /** Words beside an error that could be misread alone. */
  noteOfError?: (error: unknown) => string | null;
  children?: ReactNode;
}) {
  const palette = usePalette();
  const [status, setStatus] = useState<'idle' | 'running' | 'ok' | 'error'>(
    'idle',
  );
  const [text, setText] = useState('');
  const answers = useAnswers(name, pays && status === 'running');
  const firstClearKey = useRef(clearKey);
  useEffect(() => {
    if (clearKey === firstClearKey.current) {
      return;
    }
    firstClearKey.current = clearKey;
    setStatus('idle');
    setText('');
  }, [clearKey]);
  const press = () => {
    if (pays) {
      answers.tapped();
    }
    setStatus('running');
    let promise: Promise<unknown>;
    try {
      promise = run();
    } catch (error) {
      promise = Promise.reject(error);
    }
    promise.then(
      value => {
        setStatus('ok');
        setText(successText(1, value));
      },
      error => {
        setStatus('error');
        setText(failureText(1, error, noteOfError?.(error)));
      },
    );
  };
  return (
    <View style={styles.flow}>
      {children}
      <View ref={answers.button} collapsable={false} style={styles.flowRow}>
        <Button testID={`${name}-button`} title={title} onPress={press} disabled={disabled} />
        <IdText
          testID={`${name}-status`}
          style={[
            styles.status,
            { color: status === 'error' ? palette.error : palette.muted },
          ]}
        >
          {status}
        </IdText>
      </View>
      {text === '' ? null : (
        <AnswerInView to={answers} text={pays ? text : null}>
          <IdText
            testID={`${name}-output`}
            selectable
            style={[
              styles.output,
              { color: palette.text, backgroundColor: palette.code },
            ]}
          >
            {text}
          </IdText>
        </AnswerInView>
      )}
    </View>
  );
}

/** A list result, or an empty list for anything else (the test mock resolves `null`). */
export function rowsOf<T>(value: unknown): T[] {
  return Array.isArray(value) ? (value as T[]) : [];
}

/** The first and last characters of a long hex or address, for a row title. */
export function short(text: string, keep = 10): string {
  return text.length <= keep * 2 + 3
    ? text
    : `${text.slice(0, keep)}...${text.slice(-keep)}`;
}

const styles = StyleSheet.create({
  row: {
    borderBottomWidth: StyleSheet.hairlineWidth,
    paddingVertical: 8,
  },
  rowTitle: {
    fontFamily: monospace,
    fontSize: 13,
  },
  rowDetail: {
    fontSize: 12,
    marginTop: 2,
  },
  line: {
    marginTop: 4,
  },
  label: {
    fontSize: 12,
  },
  value: {
    fontFamily: monospace,
    fontSize: 13,
  },
  flow: {
    marginTop: 8,
  },
  flowRow: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 8,
  },
  status: {
    fontFamily: monospace,
    fontSize: 13,
    marginLeft: 12,
  },
  output: {
    marginTop: 8,
    padding: 8,
    borderRadius: 6,
    fontFamily: monospace,
    fontSize: 12,
  },
});
