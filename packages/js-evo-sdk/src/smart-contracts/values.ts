/**
 * Arguments that JavaScript has no type of their own for. The generated client of a contract
 * uses these; other arguments are written as they are.
 */
export const contractValues = {
  /** An identifier in base58, as a string alone is a text. */
  identifier: (identifier: string): { $identifier: string } => ({ $identifier: identifier }),

  /** A float, as a whole number alone is an integer. */
  float: (value: number): { $float: number } => ({ $float: value }),
};
