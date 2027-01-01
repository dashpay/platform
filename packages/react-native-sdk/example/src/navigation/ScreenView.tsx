/**
 * The scroll view of a pushed screen. What is said under a button can be out of
 * view, so a screen can have it scrolled to (`useShowInView`, used through
 * `components/answers.tsx`).
 *
 * The keyboard lies over the page: always on iOS, and on Android from 15 on,
 * where an app of this target SDK draws behind the system's bars. The page can
 * then be scrolled further by what is covered, so that a button below a field is
 * in reach. An older Android makes the page smaller instead.
 */
import React, {
  createContext,
  ReactNode,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from 'react';
import {
  Keyboard,
  Platform,
  ScrollView,
  StyleProp,
  View,
  ViewStyle,
} from 'react-native';

export const ShownContext = createContext(true);

/**
 * Whether the screen this is called from is the one shown: the top of the
 * shown tab's stack. A screen stays mounted while another is pushed over it
 * or another tab is shown; one that holds a secret in a field uses this to
 * drop it when it is no longer shown, and to read again when it is back.
 */
export function useScreenShown(): boolean {
  return useContext(ShownContext);
}

/** Where something stands on its screen, from the start of the screen's content. */
export interface Box {
  top: number;
  bottom: number;
}

/**
 * Where a screen that shows `height` from `offset` on has to scroll to, so that
 * `answer` is in view with its `button`: no further than that takes, and `null`
 * where it is. Where the two do not fit together the answer comes first, from
 * its start where it does not fit either.
 */
export function offsetToShow(
  offset: number,
  height: number,
  answer: Box,
  button: Box | null,
): number | null {
  const both = {
    top: Math.min(answer.top, button?.top ?? answer.top),
    bottom: Math.max(answer.bottom, button?.bottom ?? answer.bottom),
  };
  const { top, bottom } = both.bottom - both.top <= height ? both : answer;
  let next = offset;
  if (top < offset || bottom - top > height) {
    next = top;
  } else if (bottom > offset + height) {
    next = bottom - height;
  }
  return next === offset ? null : next;
}

type ShowInView = (answer: View | null, button: View | null) => void;

const ShowInViewContext = createContext<ShowInView>(() => undefined);

/** Scrolls the screen this is called from as `offsetToShow` says. For the screen that is shown. */
export function useShowInView(): ShowInView {
  return useContext(ShowInViewContext);
}

export function ScreenView({
  testID,
  isShown,
  style,
  contentStyle,
  children,
}: {
  testID: string;
  isShown: boolean;
  style: StyleProp<ViewStyle>;
  contentStyle: StyleProp<ViewStyle>;
  children: ReactNode;
}) {
  const scrollView = useRef<ScrollView>(null);
  const content = useRef<View>(null);
  const offset = useRef(0);
  const height = useRef(0);
  // How much of the scroll view the keyboard lies over, from its lower edge on.
  const covered = useRef(0);
  const [roomBelow, setRoomBelow] = useState(0);

  const measureCovered = useCallback(() => {
    const cover = (points: number) => {
      covered.current = points;
      setRoomBelow(points);
    };
    const keyboard = Keyboard.metrics();
    if (keyboard === undefined || keyboard.height === 0) {
      cover(0);
      return;
    }
    // The ref is the native view with the scroll methods added, which its type leaves out.
    (scrollView.current as unknown as View | null)?.measureInWindow(
      (_x, y, _width, tall) => cover(Math.max(0, y + tall - keyboard.screenY)),
    );
  }, []);
  useEffect(() => {
    if (!isShown) {
      return undefined;
    }
    measureCovered();
    const listeners = [
      Keyboard.addListener('keyboardDidShow', measureCovered),
      Keyboard.addListener('keyboardDidHide', measureCovered),
    ];
    return () => listeners.forEach(listener => listener.remove());
  }, [isShown, measureCovered]);

  const showInView = useCallback<ShowInView>((answer, button) => {
    const page = content.current;
    if (page === null || answer === null || height.current === 0) {
      return;
    }
    const boxOf = (
      view: View,
      onBox: (box: Box) => void,
      onFail?: () => void,
    ) =>
      view.measureLayout(
        page,
        (_x, y, _width, tall) => onBox({ top: y, bottom: y + tall }),
        onFail,
      );
    boxOf(answer, answerBox => {
      const scroll = (buttonBox: Box | null) => {
        const next = offsetToShow(
          offset.current,
          height.current - covered.current,
          answerBox,
          buttonBox,
        );
        if (next !== null) {
          // At once: the next answer is then measured from where the screen stands.
          offset.current = next;
          scrollView.current?.scrollTo({ y: next, animated: false });
        }
      };
      if (button === null) {
        scroll(null);
      } else {
        boxOf(button, scroll, () => scroll(null));
      }
    });
  }, []);

  return (
    <ScrollView
      ref={scrollView}
      testID={testID}
      style={style}
      keyboardShouldPersistTaps="handled"
      scrollEventThrottle={16}
      onScroll={event => {
        offset.current = event.nativeEvent.contentOffset.y;
      }}
      onLayout={event => {
        // A hidden screen has no height; the last one counts when it is back.
        height.current = event.nativeEvent.layout.height || height.current;
        measureCovered();
      }}
      // Not on a hidden screen, which has no size: it could lose its place.
      automaticallyAdjustKeyboardInsets={isShown}
      contentContainerStyle={
        Platform.OS === 'android' ? { paddingBottom: roomBelow } : null
      }
    >
      <View ref={content} collapsable={false} style={contentStyle}>
        <ShownContext.Provider value={isShown}>
          <ShowInViewContext.Provider value={showInView}>
            {children}
          </ShowInViewContext.Provider>
        </ShownContext.Provider>
      </View>
    </ScrollView>
  );
}
