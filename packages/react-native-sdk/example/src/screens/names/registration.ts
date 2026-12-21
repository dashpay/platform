/**
 * The Register name screen's guard, app logic as the reference apps have it
 * (SwiftExampleApp `RegisterNameView`, KotlinExampleApp `canRegisterName`):
 * registering pays for a preorder before Platform judges the name, so the
 * screen registers only a name the last check found available, and on iOS
 * only once the fund to join its contest is read for it, which is then the
 * most it pays.
 */
import type { DpnsAvailability } from '@dashevo/react-native-sdk';

/** A result, with the name it was read for. */
export interface ReadFor<T> {
  name: string;
  value: T;
}

/**
 * Why the screen refuses to register `name` now, or `undefined` when it may.
 * `readsFund` is whether the screen waits for the fund to join (iOS, as
 * SwiftExampleApp); on Android it does not, as in KotlinExampleApp, which
 * registers without reading it.
 */
export function registerRefusal(
  name: string,
  availability: ReadFor<DpnsAvailability> | undefined,
  fund: ReadFor<string | null> | undefined,
  readsFund: boolean,
): string | undefined {
  if (name.trim() === '') {
    return 'enter a name first';
  }
  if (availability === undefined || availability.name !== name) {
    return 'check this name first';
  }
  if (!availability.value.available) {
    return 'the last check found this name not available';
  }
  if (readsFund && (fund === undefined || fund.name !== name)) {
    return 'read the fund to join first';
  }
  return undefined;
}

/**
 * The contest-fund cap the screen registers with: the fund read for the name
 * so it pays no more than the figure shown, or none (a name that joins no
 * contest, or a fund not read, which Android allows).
 */
export function registerCap(name: string, fund: ReadFor<string | null> | undefined): string | undefined {
  return fund !== undefined && fund.name === name ? fund.value ?? undefined : undefined;
}
