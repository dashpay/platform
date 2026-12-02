import sanitizeRemoteText from '../util/sanitizeRemoteText.js';

export default class ReindexConfigRestoreError extends AggregateError {
  constructor(startError, restoreError, configPath) {
    super(
      [startError, restoreError],
      `${sanitizeRemoteText(startError.message)}; failed to restore ${configPath}: ${sanitizeRemoteText(restoreError.message)}`,
    );
  }
}
