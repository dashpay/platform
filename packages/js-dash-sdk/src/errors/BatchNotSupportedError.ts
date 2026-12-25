export class BatchNotSupportedError extends Error {
  constructor() {
    super('For multiple documents use js-evo-sdk (@dashevo/evo-sdk) BatchBuilder to submit one atomic batch.');
    this.name = 'BatchNotSupportedError';
    Object.setPrototypeOf(this, BatchNotSupportedError.prototype);
  }
}
