/**
 * Where a screen scrolls to for an answer and the button it belongs to.
 *
 * @format
 */
import { offsetToShow } from '../src/navigation/ScreenView';

const HEIGHT = 100;
const at = (top: number, bottom: number) => ({ top, bottom });

describe('offsetToShow', () => {
  test.each([
    ['both are in view', 50, at(60, 80), at(80, 140), null],
    ['the button is below what is seen', 0, at(60, 90), at(90, 130), 30],
    ['both are above', 300, at(60, 90), at(90, 130), 60],
    ['the answer is below its button', 0, at(120, 150), at(80, 120), 50],
    ['there is no button', 0, at(150, 180), null, 80],
    [
      'they do not fit together: the answer, from below',
      0,
      at(120, 180),
      at(20, 60),
      80,
    ],
    [
      'they do not fit together: the answer, from above',
      200,
      at(120, 180),
      at(240, 260),
      120,
    ],
    [
      'they do not fit together and the answer is in view',
      110,
      at(120, 180),
      at(240, 260),
      null,
    ],
    [
      'the answer alone does not fit: its start',
      0,
      at(120, 300),
      at(300, 340),
      120,
    ],
    ['its start is where the screen is', 120, at(120, 300), null, null],
  ])('should be right where %s', (_name, offset, answer, button, expected) => {
    expect(offsetToShow(offset, HEIGHT, answer, button)).toBe(expected);
  });
});
