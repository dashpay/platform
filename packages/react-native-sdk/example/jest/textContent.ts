/**
 * The text a rendered element shows, for tests that read a text by its
 * testID. On iOS the id of a text is on a view around it
 * (`src/components/identified.tsx`), so the text is read from every element
 * inside the one carrying the id, not from its own children alone.
 */
import type { ReactTestInstance } from 'react-test-renderer';

/** The strings under `node`, in order: its own and those of every element inside it. */
export function textContent(node: ReactTestInstance): string {
  return node.children
    .map(child => (typeof child === 'string' ? child : textContent(child)))
    .join('');
}
