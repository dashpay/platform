export const AUTO_UPDATE_DEADLINE_EXCEEDED = 'AUTO_UPDATE_DEADLINE_EXCEEDED';

export function createDeadlineError() {
  return Object.assign(new Error('The automatic update ran out of time before stopping the node.'), {
    code: AUTO_UPDATE_DEADLINE_EXCEEDED,
  });
}

export function preStopBudget(deadline, cancellation, now = Date.now) {
  if (deadline === undefined) {
    return { signal: cancellation, dispose() {} };
  }
  const controller = new AbortController();
  const expire = () => controller.abort(createDeadlineError());
  const delay = deadline - now();
  let timer;
  if (delay <= 0) {
    expire();
  } else {
    timer = setTimeout(expire, delay);
    timer.unref();
  }
  return {
    signal: cancellation ? AbortSignal.any([cancellation, controller.signal]) : controller.signal,
    dispose: () => clearTimeout(timer),
  };
}
