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
    const stat = fs.lstatSync(target, { throwIfNoEntry: false });
    if (stat && !stat.isFile()) {
      throw new Error(`Docker mount requires a regular file at ${target}.`);
    }
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const {
      O_CREAT, O_RDWR, O_NOFOLLOW, O_NONBLOCK,
    } = fs.constants;
    // eslint-disable-next-line no-bitwise
    const fd = fs.openSync(target, O_CREAT | O_RDWR | O_NOFOLLOW | O_NONBLOCK);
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
