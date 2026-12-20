/**
 * Shielded pool: the shielded (Orchard) pool beyond the calls `core.ts`
 * already has: funding, unshielding, activity and recovery.
 *
 * This area's calls go here, over the native module `DashSdkShielded`
 * (`NativeDashSdkShielded.ts`), with its public types; `index.ts` re-exports this
 * file. See "Package layout" in the README for the checklist of a new call.
 */
export {};
