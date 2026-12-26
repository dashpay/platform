/**
 * A layout for a test, which React Native's mocks have none of: every text and
 * field of the shown screen is one row high, one below the other in the order
 * they are rendered, and an element reaches from the first row in it to the
 * last. So what is out of view, and where a screen scrolls to, can be read.
 */
import { DeviceEventEmitter, ScrollView, View } from 'react-native';
import type { ReactTestInstance } from 'react-test-renderer';
import { allByTestId, appRoot, isShown, screen, settle } from './harness';

export const ROW = 20;

interface Range {
  top: number;
  bottom: number;
}

const measureLayout = (
  View as unknown as { prototype: { measureLayout: jest.Mock } }
).prototype.measureLayout;
const measureInWindow = (
  ScrollView as unknown as { prototype: { measureInWindow: jest.Mock } }
).prototype.measureInWindow;
const scrollTo = (
  ScrollView as unknown as { prototype: { scrollTo: jest.Mock } }
).prototype.scrollTo;

const isRow = (node: ReactTestInstance) =>
  (node.type as unknown) === 'Text' || (node.type as unknown) === 'TextInput';

/** The native scroll view of the screen `key`. */
const scrollViewOf = (key: string) =>
  screen(key).find(node => (node.type as unknown) === 'RCTScrollView');

/** The rows of the screen `key`, texts inside a text left out. */
const rowsOf = (key: string) =>
  screen(key).findAll(node => isRow(node), { deep: false });

function rangeOf(key: string, node: ReactTestInstance): Range {
  const rows = rowsOf(key);
  const within = node.findAll(isRow, { deep: false });
  const first = rows.indexOf(within[0]);
  if (first < 0) {
    throw new Error('nothing of it is on the screen');
  }
  return { top: first * ROW, bottom: (first + within.length) * ROW };
}

const windowBox =
  (height: number) =>
  (onSuccess: (x: number, y: number, width: number, tall: number) => void) =>
    onSuccess(0, 0, 300, height);

/** The screen `key`, `rows` rows high and scrolled to its start. */
export async function layOut(key: string, rows: number) {
  const height = rows * ROW;
  let offset = 0;
  const scrolls: number[] = [];
  const scrolled = (y: number) => {
    offset = y;
    scrollViewOf(key).props.onScroll({
      nativeEvent: { contentOffset: { x: 0, y } },
    });
  };
  measureLayout.mockImplementation(function measure(
    this: unknown,
    _content: unknown,
    onSuccess: (x: number, y: number, width: number, height: number) => void,
  ) {
    const { top, bottom } = rangeOf(
      key,
      appRoot().find(node => node.instance === this),
    );
    onSuccess(0, top, 300, bottom - top);
  });
  scrollTo.mockImplementation(({ y }: { y: number }) => {
    scrolls.push(y);
    scrolled(y);
  });
  await settle(() =>
    scrollViewOf(key).props.onLayout({ nativeEvent: { layout: { height } } }),
  );
  const find = (testID: string) => {
    const node = allByTestId(testID, screen(key)).find(isShown);
    if (node === undefined) {
      throw new Error(`${testID} is not on the screen`);
    }
    return node;
  };
  return {
    /** Where the screen scrolled itself to, in order. */
    scrolls,
    /** Gives the scroll view, which starts at the top of the window, another height. */
    resize: (to: number) =>
      settle(() => {
        measureInWindow.mockImplementation(windowBox(to));
        scrollViewOf(key).props.onLayout({
          nativeEvent: { layout: { height: to } },
        });
      }),
    /** Scrolls as a user does. */
    scroll: (y: number) => settle(() => scrolled(y)),
    /** Scrolls until `testID` is the last thing in view. */
    scrollToEndAt: (testID: string) =>
      settle(() => scrolled(rangeOf(key, find(testID)).bottom - height)),
    /**
     * Whether all of `testID` is in the first `visible` rows in view, once the
     * frame a scroll waits for has passed.
     */
    sees: async (testID: string, visible = rows) => {
      await frame();
      const { top, bottom } = rangeOf(key, find(testID));
      return top >= offset && bottom <= offset + visible * ROW;
    },
  };
}

/**
 * Opens the keyboard over all below `top`, or closes it (`null`), on a screen
 * whose scroll view starts at the top of the window and is `height` high.
 */
export async function keyboard(top: number | null, height: number) {
  measureInWindow.mockImplementation(windowBox(height));
  await settle(() =>
    DeviceEventEmitter.emit(
      top === null ? 'keyboardDidHide' : 'keyboardDidShow',
      {
        duration: 0,
        easing: 'keyboard',
        endCoordinates: {
          screenX: 0,
          screenY: top ?? height,
          width: 300,
          height: height - (top ?? height),
        },
      },
    ),
  );
}

/** Lets the next frame pass. */
export const frame = () =>
  settle(() => new Promise<void>(resolve => setTimeout(() => resolve(), 1)));

export function resetLayout(): void {
  measureLayout.mockReset();
  measureInWindow.mockReset();
  scrollTo.mockReset();
}
