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

/**
 * The same question for a button that makes one accept call. Await `ask` before
 * the call: it resolves once the user agreed, or where `isPaid` says that there is
 * nothing to agree to, and rejects otherwise. Leaving the screen, or another press,
 * is no agreement. Show `question` beside the button.
 */
export function useAcceptQuestion(testID: string): {
  ask: (pair: ContactPair, isPaid: () => Promise<boolean>) => Promise<void>;
  question: ReactNode;
} {
  const reads = useContactRequestReads();
  const [shown, setShown] = useState<{
    contactName: string;
    answer: (hasAgreed: boolean) => void;
  } | null>(null);
  const open = useRef<((hasAgreed: boolean) => void) | null>(null);
  useEffect(() => () => open.current?.(false), []);

  const agree = (contactName: string) =>
    new Promise<void>((resolve, reject) => {
      open.current?.(false);
      const answer = (hasAgreed: boolean) => {
        if (open.current === answer) {
          open.current = null;
          setShown(null);
        }
        if (hasAgreed) {
          resolve();
        } else {
          reject(new Error(NOT_AGREED_MESSAGE));
        }
      };
      open.current = answer;
      setShown({ contactName, answer });
    });

  return {
    // Nobody is asked about an accept that would be refused.
    ask: (pair, isPaid) =>
      contactRequests.unlessBusy(pair, async () => {
        if (await isPaid()) {
          await agree(contactNameInText(reads, pair));
        }
      }),
    question:
      shown === null ? null : (
        <AcceptQuestion
          testID={testID}
          contactName={shown.contactName}
          onAccept={() => shown.answer(true)}
          onCancel={() => shown.answer(false)}
        />
      ),
  };
}
