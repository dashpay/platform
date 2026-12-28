/**
 * Keeps what a paid tap came to in view. A user who does not see that a request
 * was sent, or that nothing was, taps again, and that can pay again. So the
 * screen scrolls to the answer, together with the button it belongs to, when it
 * appears or changes.
 */
import React, {
  ReactNode,
  RefObject,
  useEffect,
  useRef,
  useState,
} from 'react';
import { Keyboard, View } from 'react-native';
import { useScreenShown, useShowInView } from '../navigation/ScreenView';

/** What the answers of one button share. */
export interface Answers {
  /** For the view around the button, `collapsable={false}`. */
  button: RefObject<View | null>;
  /** The taps so far: the same words after another tap are another answer. */
  taps: number;
  /** Whether what is said now answers a tap, and is no text that was there before. */
  isAnswer: boolean;
  /** What was tapped for runs. */
  isBusy: boolean;
  /** To be called by a tap that is answered. Closes the keyboard, which covers what is said. */
  tapped: () => void;
}

/**
 * The answers of a button. `scope` is what they are about: a tap for another one
 * is not answered any more. `isBusy`: what was tapped for runs, also when it was
 * tapped before this screen was opened; nothing is an answer until it ended.
 */
export function useAnswers(scope: string, isBusy: boolean): Answers {
  const button = useRef<View>(null);
  const [asked, setAsked] = useState({ scope, taps: 0, hasRun: isBusy });
  if (asked.scope !== scope) {
    setAsked({ scope, taps: 0, hasRun: isBusy });
  } else if (isBusy && !asked.hasRun) {
    setAsked({ ...asked, hasRun: true });
  }
  return {
    button,
    taps: asked.taps,
    isAnswer: !isBusy && (asked.taps > 0 || asked.hasRun),
    isBusy,
    tapped: () => {
      Keyboard.dismiss();
      setAsked(last => ({ ...last, taps: last.taps + 1 }));
    },
  };
}

/**
 * The ref of the view to put around `text` (`collapsable={false}`, or Android has
 * no view to measure), which is scrolled to when that is another one,
 * or the same after another of the `taps`, and is not `null`. On a screen that is
 * not shown, once it is.
 */
export function useInView(
  text: string | null,
  taps = 0,
  button?: RefObject<View | null>,
): RefObject<View | null> {
  const view = useRef<View>(null);
  const isShown = useScreenShown();
  const showInView = useShowInView();
  const isOwed = useRef(false);
  useEffect(() => {
    isOwed.current = text !== null;
  }, [text, taps]);
  useEffect(() => {
    if (!isShown || !isOwed.current) {
      return undefined;
    }
    // A frame later the change is laid out.
    const frame = requestAnimationFrame(() => {
      isOwed.current = false;
      showInView(view.current, button?.current ?? null);
    });
    return () => cancelAnimationFrame(frame);
  }, [text, taps, isShown, showInView, button]);
  return view;
}

/** Around what is said to a tap: `text` is all of it, `null` for nothing. */
export function AnswerInView({
  to,
  text,
  children,
}: {
  to: Answers;
  text: string | null;
  children: ReactNode;
}) {
  const view = useInView(to.isAnswer ? text : null, to.taps, to.button);
  return (
    <View ref={view} collapsable={false}>
      {children}
    </View>
  );
}
