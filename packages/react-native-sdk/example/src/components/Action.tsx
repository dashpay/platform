/**
 * One SDK call: its fields, a button that makes the call once per press, a
 * status and the raw result or error as JSON (see `format.ts`).
 *
 * testIDs, with `call` the SDK function name:
 *
 * - `<call>-button`: makes the call.
 * - `<call>-status`: `idle` before the first press, `running` while any press
 *   of it is in flight, then `ok` or `error` for the last call that ended.
 * - `<call>-output`: the JSON of the last call that ended, empty before, with a
 *   `note` where the value alone could be misread (`noteOf`).
 *
 * The button is off only where the screen says so (`disabled`), for a call the
 * wallet itself said that it refuses. Else every press makes a call, also while an
 * earlier one runs, so concurrent calls can be tried. The output carries the
 * press number (`call`) to tell them apart. Each press is also listed as
 * `<call> #<press>` in the bar's in-flight list until it settles
 * (`inflight.tsx`).
 *
 * A call whose result is a secret (a mnemonic, a private key) sets `secret`:
 * a result it resolved with is masked until `<call>-reveal-button` is
 * pressed, and masked again when the next call ends. Errors are not masked.
 * A screen drops a shown result for good by changing `clearKey`: the output
 * empties and the status returns to `idle`, and a press still in flight then
 * is dropped when it ends (no output, no `onSuccess`), so a late result
 * cannot bring a cleared secret back. `clearKey` takes effect when the
 * Action renders again; a screen that clears from a promise callback also
 * passes `clearEpoch`, a ref it bumps in that same callback, so a press that
 * settles before that render is dropped too.
 *
 * A call that another press pays for again sets `pays`: a press closes the
 * keyboard, and the screen scrolls to what the call came to.
 */
import React, { ReactNode, useEffect, useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { failureText, successText } from '../format';
import { useInFlightTracker } from '../inflight';
import { monospace, usePalette } from '../theme';
import { AnswerInView, useAnswers } from './answers';
import { Button, Section } from './fields';
import { IdText } from './identified';

export type ActionStatus = 'idle' | 'running' | 'ok' | 'error';

export function Action<T>({
  call,
  note,
  run,
  noteOf,
  onSuccess,
  secret = false,
  pays = false,
  disabled = false,
  clearKey,
  clearEpoch,
  children,
}: {
  /** The SDK function this section calls; the prefix of its testIDs. */
  call: string;
  note?: string;
  /** Masks the output until revealed: the result is a secret. */
  secret?: boolean;
  /** Keeps what the call came to in view. */
  pays?: boolean;
  /** Turns the button off; a press in flight goes on. */
  disabled?: boolean;
  /** Makes the one SDK call. */
  run: () => Promise<T>;
  /**
   * Words for the output (`note`) beside a value that could be misread alone, as
   * the `ok` beside the button only says that the call returned.
   */
  noteOf?: (value: T) => string | null;
  /** Called with the value of a call that resolved, after it is shown. */
  onSuccess?: (value: T) => void;
  /** Each change clears the last result and hides it again. */
  clearKey?: number;
  /**
   * Read when a press starts and when it settles: a press during which it
   * changed is dropped. The screen bumps it at the moment it clears.
   */
  clearEpoch?: { readonly current: number };
  children?: ReactNode;
}) {
  const palette = usePalette();
  const track = useInFlightTracker();
  const presses = useRef(0);
  const [inFlight, setInFlight] = useState(0);
  const [last, setLast] = useState<{
    outcome: 'ok' | 'error';
    text: string;
  } | null>(null);
  const [revealed, setRevealed] = useState(false);
  const answers = useAnswers(call, pays && inFlight > 0);

  // Counts clears; a press made before the latest one is dropped when it ends.
  const clears = useRef(0);
  const firstClearKey = useRef(clearKey);
  useEffect(() => {
    if (clearKey === firstClearKey.current) {
      return;
    }
    firstClearKey.current = clearKey;
    clears.current += 1;
    setRevealed(false);
    setLast(null);
  }, [clearKey]);

  const press = () => {
    if (pays) {
      answers.tapped();
    }
    presses.current += 1;
    const number = presses.current;
    setInFlight(count => count + 1);
    const settled = track(`${call} #${number}`);
    const clearsAtPress = clears.current;
    const epochAtPress = clearEpoch?.current;
    const cleared = () =>
      clears.current !== clearsAtPress || clearEpoch?.current !== epochAtPress;
    let promise: Promise<T>;
    try {
      promise = run();
    } catch (error) {
      promise = Promise.reject(error);
    }
    promise
      .then(
        value => {
          if (cleared()) {
            return;
          }
          setRevealed(false);
          setLast({
            outcome: 'ok',
            text: successText(number, value, noteOf?.(value)),
          });
          onSuccess?.(value);
        },
        error => {
          if (cleared()) {
            return;
          }
          setRevealed(false);
          setLast({ outcome: 'error', text: failureText(number, error) });
        },
      )
      .finally(() => {
        setInFlight(count => count - 1);
        settled();
      });
  };

  const masked = secret && !revealed && last?.outcome === 'ok';
  const status: ActionStatus =
    inFlight > 0 ? 'running' : last?.outcome ?? 'idle';
  const statusColor = {
    idle: palette.idle,
    running: palette.running,
    ok: palette.ok,
    error: palette.error,
  }[status];

  return (
    <Section title={call} note={note} testID={`${call}-section`}>
      {children}
      <View ref={answers.button} collapsable={false} style={styles.row}>
        <Button
          testID={`${call}-button`}
          title={call}
          onPress={press}
          disabled={disabled}
        />
        <View style={[styles.dot, { backgroundColor: statusColor }]} />
        <IdText
          testID={`${call}-status`}
          style={[styles.status, { color: statusColor }]}
        >
          {status}
        </IdText>
        {secret && last?.outcome === 'ok' ? (
          <Pressable
            testID={`${call}-reveal-button`}
            accessibilityRole="button"
            onPress={() => setRevealed(shown => !shown)}
            style={styles.reveal}
          >
            <Text style={{ color: palette.accent }}>
              {revealed ? 'hide' : 'reveal'}
            </Text>
          </Pressable>
        ) : null}
      </View>
      <AnswerInView to={answers} text={pays ? last?.text ?? null : null}>
        <IdText
          testID={`${call}-output`}
          selectable
          style={[
            styles.output,
            { color: palette.text, backgroundColor: palette.code },
            last === null ? styles.outputEmpty : null,
          ]}
        >
          {masked ? '(secret: press reveal to show)' : last?.text ?? ''}
        </IdText>
      </AnswerInView>
    </Section>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 10,
  },
  dot: {
    width: 10,
    height: 10,
    borderRadius: 5,
    marginLeft: 12,
    marginRight: 6,
  },
  status: {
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
  reveal: {
    marginLeft: 'auto',
    paddingHorizontal: 8,
    paddingVertical: 4,
  },
});
