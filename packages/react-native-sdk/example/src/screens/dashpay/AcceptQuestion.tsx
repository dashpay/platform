/**
 * The question before every accept that is paid from the shielded balance,
 * whichever private kind the request is. ← the "Accept privately?" alert of both
 * reference apps.
 */
import React, { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Question } from './ContactRequestParts';
import { useContactRequestReads } from './contactRequestReads';
import { contactRequests } from './contactRequests';
import type { ContactPair } from './contactRequestRoutes';
import { contactNameInText } from './contactRequestRuns';

export function AcceptQuestion({
  testID,
  contactName,
  onAccept,
  onCancel,
}: {
  /** The prefix of the two answers, `.accept` and `.cancel`. */
  testID: string;
  contactName: string;
  onAccept: () => void;
  onCancel: () => void;
}) {
  return (
    <Question
      title="Accept privately?"
      text={`You answer ${contactName} with a private request. It is paid from this wallet's shielded balance.`}
      answers={[
        { testID: `${testID}.accept`, title: 'Accept', onPress: onAccept },
        { testID: `${testID}.cancel`, title: 'Cancel', onPress: onCancel },
      ]}
    />
  );
}

/** What a call shows that the user did not agree to. */
export const NOT_AGREED_MESSAGE =
  'You did not agree to pay for this accept. Nothing was sent, and nothing was paid.';

/** What a call shows that was given up before it was made. */
export const GIVEN_UP_MESSAGE =
  'The screen was left, or the button was pressed again, before this accept was made. Nothing ' +
  'was sent, and nothing was paid.';

/**
 * The same question for a button that makes one accept call. Await `ask` before
 * the call: it resolves to `true` once the user agreed, to `false` where `isPaid`
 * says that there is nothing to agree to, and rejects otherwise. Leaving the
 * screen, or another press, ends the one before, also while `isPaid` is looked up.
 * Show `question` beside the button.
 */
export function useAcceptQuestion(testID: string): {
  ask: (pair: ContactPair, isPaid: () => Promise<boolean>) => Promise<boolean>;
  question: ReactNode;
} {
  const reads = useContactRequestReads();
  const [shown, setShown] = useState<{
    contactName: string;
    agree: () => void;
    refuse: () => void;
  } | null>(null);
  /** Gives up the press that is looked up or asked about, null when there is none. */
  const giveUp = useRef<(() => void) | null>(null);
  /** The last press, null once the screen was left. */
  const lastPress = useRef<symbol | null>(null);
  useEffect(
    () => () => {
      lastPress.current = null;
      giveUp.current?.();
    },
    [],
  );

  const settle = (pair: ContactPair, isPaid: () => Promise<boolean>) =>
    new Promise<boolean>((resolve, reject) => {
      const end = (settled: () => void) => {
        if (giveUp.current === stop) {
          giveUp.current = null;
          setShown(null);
          settled();
        }
      };
      const stop = () => end(() => reject(new Error(GIVEN_UP_MESSAGE)));
      giveUp.current = stop;
      isPaid().then(
        paid => {
          if (giveUp.current !== stop) {
            return;
          }
          if (!paid) {
            end(() => resolve(false));
            return;
          }
          setShown({
            contactName: contactNameInText(reads, pair),
            agree: () => end(() => resolve(true)),
            refuse: () => end(() => reject(new Error(NOT_AGREED_MESSAGE))),
          });
        },
        error => end(() => reject(error)),
      );
    });

  return {
    ask: (pair, isPaid) => {
      // Also where this press is refused: the one before can be about another contact.
      giveUp.current?.();
      const press = Symbol(pair.contactId);
      lastPress.current = press;
      // Nobody is asked about an accept that would be refused. The wallet may be asked first.
      return contactRequests.unlessBusy(pair, () =>
        lastPress.current === press
          ? settle(pair, isPaid)
          : Promise.reject(new Error(GIVEN_UP_MESSAGE)),
      );
    },
    question:
      shown === null ? null : (
        <AcceptQuestion
          testID={testID}
          contactName={shown.contactName}
          onAccept={shown.agree}
          onCancel={shown.refuse}
        />
      ),
  };
}
