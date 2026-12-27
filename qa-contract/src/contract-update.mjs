// Only plain JSON crosses the boundary between the SDK and DPP WASM modules.
export function proposal(live, documentSchemas) {
  for (const type of Object.keys(live.documentSchemas)) {
    if (!Object.hasOwn(documentSchemas, type)) throw new Error(`Missing live document type: ${type}`);
  }
  return { ...live, version: live.version + 1, documentSchemas };
}

export function validateUpdate(dpp, live, next, pv) {
  try {
    const current = dpp.DataContract.fromJSON(live, true, pv);
    const candidate = dpp.DataContract.fromJSON(next, true, pv);
    const errors = current.validateUpdate(candidate, undefined, pv);
    return { errors, bytes: candidate.toBytes(pv).length };
  } catch (error) {
    if (!error.code) throw error;
    return { errors: [error] };
  }
}

export function describeUpdate(live, next) {
  const types = Object.keys(next.documentSchemas);
  const added = [];
  let indexes = 0;
  for (const type of types) {
    const schema = next.documentSchemas[type];
    indexes += schema.indices?.length ?? 0;
    const old = live.documentSchemas[type];
    if (!old) added.push(type);
    else for (const field of Object.keys(schema.properties)) {
      if (!Object.hasOwn(old.properties, field)) added.push(`${type}.${field}`);
    }
  }
  // Platform charges registration for the entire updated contract again.
  const fee = (10 + 2 * types.length + indexes) / 100;
  return { added, fee };
}
