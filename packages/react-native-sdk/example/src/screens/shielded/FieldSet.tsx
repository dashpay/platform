/**
 * A call's text fields from one list, for the calls whose fields are many
 * and alike (the token pool calls). Each field is a `TextField` with the
 * usual testID `<call>-<field>-input`; its value is passed as typed (see
 * `inputs.ts`).
 */
import React, { useState } from 'react';
import { TextField } from '../../components/fields';

export interface FieldSpec {
  name: string;
  label: string;
  initial?: string;
}

/** The values of `specs`, by name, and a setter of one of them. */
export function useFieldValues(
  specs: readonly FieldSpec[],
): [Record<string, string>, (name: string, value: string) => void] {
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(specs.map(spec => [spec.name, spec.initial ?? ''])),
  );
  const set = (name: string, value: string) =>
    setValues(current => ({ ...current, [name]: value }));
  return [values, set];
}

export function FieldSet({
  call,
  specs,
  values,
  set,
}: {
  call: string;
  specs: readonly FieldSpec[];
  values: Record<string, string>;
  set: (name: string, value: string) => void;
}) {
  return (
    <>
      {specs.map(spec => (
        <TextField
          key={spec.name}
          testID={`${call}-${spec.name}-input`}
          label={spec.label}
          value={values[spec.name] ?? ''}
          onChangeText={value => set(spec.name, value)}
        />
      ))}
    </>
  );
}
