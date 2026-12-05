export default async function withAbort(signal, run) {
  if (!signal) {
    return run();
  }
  signal.throwIfAborted();
  let abort;
  try {
    return await Promise.race([
      new Promise((resolve, reject) => {
        abort = () => reject(signal.reason);
        signal.addEventListener('abort', abort, { once: true });
      }),
      run(),
    ]);
  } finally {
    signal.removeEventListener('abort', abort);
  }
}
