import { DashSdkError } from '../errors';

/**
 * Runs one native call and turns its rejection into a {@link DashSdkError}
 * when it carries the module's error fields. Any other error is rethrown as
 * it came. Every exported function of every module goes through it.
 */
export async function call<T>(invoke: () => Promise<T>): Promise<T> {
  try {
    return await invoke();
  } catch (error) {
    throw DashSdkError.fromNative(error) ?? error;
  }
}
