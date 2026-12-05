import fs from 'fs';
import path from 'path';

/**
 * @return {ensureFileMountExists}
 */

export default function ensureFileMountExistsFactory() {
  /**
   * @typedef {ensureFileMountExists}
   * @param {string} filePath
   * @param {string|number} [mode] - https://nodejs.org/api/fs.html#fschmodpath-mode-callback
   * @return {void}
   */
  function ensureFileMountExists(filePath, mode = undefined) {
    const target = path.resolve(filePath);
    const root = (process.geteuid?.() ?? process.getuid?.()) === 0;
    const {
      O_CREAT, O_EXCL, O_WRONLY, O_RDONLY, O_NOFOLLOW, O_NONBLOCK,
    } = fs.constants;
    /* eslint-disable no-bitwise */
    const openExisting = () => fs.openSync(target, O_RDONLY | O_NONBLOCK | (root ? O_NOFOLLOW : 0));
    let fd;
    try {
      fd = openExisting();
    } catch (error) {
      if (error.code !== 'ENOENT') {
        throw error;
      }
      fs.mkdirSync(path.dirname(target), { recursive: true });
      try {
        fd = fs.openSync(target, O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW);
      } catch (createError) {
        if (createError.code !== 'EEXIST') {
          throw createError;
        }
        fd = openExisting();
      }
    }
    /* eslint-enable no-bitwise */
    try {
      if (!fs.fstatSync(fd).isFile()) {
        throw new Error(`Docker mount requires a regular file at ${filePath}.`);
      }
      if (mode !== undefined) {
        fs.fchmodSync(fd, mode);
      }
    } finally {
      fs.closeSync(fd);
    }
  }

  return ensureFileMountExists;
}
