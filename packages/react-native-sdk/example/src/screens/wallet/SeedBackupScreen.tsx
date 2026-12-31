/**
 * Create a wallet with a seed backup, as the reference apps do: generate a
 * phrase, show it (masked until revealed) for the user to write down,
 * confirm it with KotlinExampleApp's quiz (tap the words in order; a wrong
 * tap starts over), then create the wallet from it. Only the quiz is app
 * logic (`walletLogic.ts`); the phrase comes from `generateMnemonic` and the
 * wallet from `createWallet`, whose own buttons are on the "Manager and
 * wallets" screen.
 *
 * No word is rendered unless the user asked for it: the phrase only while
 * revealed, the quiz's word chips only while the quiz is shown (showing one
 * hides the other, so the quiz is answered from what was written down), and
 * the confirmed words never (the progress counts them). A generate that
 * ends after a later generate or a create is dropped, so a late phrase
 * cannot come back after the screen let go of it.
 *
 * testIDs: `seedBackup-wordCount-<n>`, the flows `seedBackup-generate` and
 * `seedBackup-create`, `seedBackup-reveal-button`, `seedBackup-words`,
 * `seedBackup-quiz-button`, `seedBackup-chip-<position>` (the shuffled
 * chips), `seedBackup-progress` and `seedBackup-mistake`.
 */
import React, { useMemo, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { createWallet, generateMnemonic } from '@dashevo/react-native-sdk';
import {
  Section,
  Button,
  ChoiceField,
  TextField,
} from '../../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { monospace, usePalette } from '../../theme';
import { Flow } from './parts';
import { quizTap, shuffledIndexes } from './walletLogic';
import { IdText } from '../../components/identified';

const WORD_COUNTS = ['12', '15', '18', '21', '24'] as const;

export function SeedBackupScreen() {
  const palette = usePalette();
  const { managerId, setWalletId } = useSession();
  const [wordCount, setWordCount] =
    useState<(typeof WORD_COUNTS)[number]>('12');
  const [phrase, setPhrase] = useState('');
  const [revealed, setRevealed] = useState(false);
  const [quizShown, setQuizShown] = useState(false);
  const [confirmed, setConfirmed] = useState(0);
  const [mistake, setMistake] = useState(false);
  const [name, setName] = useState('');
  const [birthHeight, setBirthHeight] = useState('');

  const words = useMemo(
    () => (phrase === '' ? [] : phrase.split(' ')),
    [phrase],
  );
  const order = useMemo(() => shuffledIndexes(words.length), [words]);
  const done = words.length > 0 && confirmed === words.length;
  // Bumped by each generate and by a create: a generate that ends after a
  // later bump is dropped.
  const phraseEpoch = useRef(0);

  return (
    <>
      <Section
        title="1. Generate"
        note="The phrase is the wallet's secret: it is masked until revealed and never logged."
      >
        <ChoiceField
          testID="seedBackup-wordCount"
          label="wordCount"
          options={WORD_COUNTS}
          value={wordCount}
          onChange={setWordCount}
        />
        <Flow
          name="seedBackup-generate"
          title="Generate phrase"
          run={async () => {
            phraseEpoch.current += 1;
            const epoch = phraseEpoch.current;
            const generated = await generateMnemonic(Number(wordCount));
            if (epoch !== phraseEpoch.current) {
              return { dropped: 'a later generate or a create replaced it' };
            }
            setPhrase(generated);
            setRevealed(false);
            setQuizShown(false);
            setConfirmed(0);
            setMistake(false);
            return { words: generated.split(' ').length };
          }}
        />
      </Section>

      <Section title="2. Write it down">
        <Button
          testID="seedBackup-reveal-button"
          title={revealed ? 'Hide phrase' : 'Reveal phrase'}
          onPress={() => {
            setQuizShown(false);
            setRevealed(value => !value);
          }}
        />
        <IdText
          testID="seedBackup-words"
          selectable={revealed}
          style={[styles.words, { color: palette.text }]}
        >
          {words.length === 0
            ? ''
            : revealed
            ? words.map((word, index) => `${index + 1}. ${word}`).join('   ')
            : words.map((_, index) => `${index + 1}. ••••`).join('   ')}
        </IdText>
      </Section>

      <Section
        title="3. Confirm"
        note="Show the quiz (it hides the phrase), then tap the words in the order of the phrase. A wrong tap starts over."
      >
        <Button
          testID="seedBackup-quiz-button"
          title={quizShown ? 'Hide quiz words' : 'Show quiz words'}
          onPress={() => {
            setRevealed(false);
            setQuizShown(value => !value);
          }}
        />
        <IdText testID="seedBackup-progress" style={{ color: palette.muted }}>
          {`${confirmed} of ${words.length} words`}
        </IdText>
        {mistake ? (
          <IdText testID="seedBackup-mistake" style={{ color: palette.error }}>
            That was not the next word: starting over.
          </IdText>
        ) : null}
        {quizShown && !done ? (
          <View style={styles.chips}>
            {order.map(index => (
              <View key={index} style={styles.chip}>
                <Button
                  testID={`seedBackup-chip-${index}`}
                  title={words[index]}
                  onPress={() => {
                    const next = quizTap(words, confirmed, words[index]);
                    setConfirmed(next.confirmed);
                    setMistake(next.mistake);
                  }}
                />
              </View>
            ))}
          </View>
        ) : null}
      </Section>

      <Section
        title="4. Create"
        note={done ? 'Confirmed.' : 'Confirm the phrase first.'}
      >
        <TextField
          testID="seedBackup-name-input"
          label="name"
          value={name}
          onChangeText={setName}
        />
        <TextField
          testID="seedBackup-birthHeight-input"
          label="birthHeight"
          value={birthHeight}
          onChangeText={setBirthHeight}
        />
        <Flow
          name="seedBackup-create"
          title="Create wallet"
          run={async () => {
            if (!done) {
              throw new Error('confirm the phrase first');
            }
            const walletId = await createWallet(
              managerId,
              withoutOmitted({
                mnemonic: phrase,
                name: optionalText(name),
                birthHeight: numberArg(birthHeight),
              }),
            );
            setWalletId(walletId);
            postQuantumSearches.searchAgain(managerId, walletId);
            phraseEpoch.current += 1;
            setPhrase('');
            setRevealed(false);
            setQuizShown(false);
            setConfirmed(0);
            setMistake(false);
            return walletId;
          }}
        />
      </Section>
    </>
  );
}

const styles = StyleSheet.create({
  words: {
    fontFamily: monospace,
    fontSize: 13,
    marginTop: 8,
  },
  chips: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    marginTop: 8,
  },
  chip: {
    marginRight: 6,
    marginBottom: 6,
  },
});
