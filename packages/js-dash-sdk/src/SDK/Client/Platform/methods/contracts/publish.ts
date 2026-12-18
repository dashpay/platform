import { Identity, DataContract, DataContractCreateTransition } from '@dashevo/wasm-dpp';
import { Platform } from '../../Platform';
import broadcastStateTransition from '../../broadcastStateTransition';
import { signStateTransition } from '../../signStateTransition';

/**
 * Publish contract onto the platform
 *
 * Without a `driveProtocolVersion` option the transition is built for the protocol version the
 * network reports, and is refused before signing when that version's contract format cannot
 * hold the whole contract (a network before protocol version 9 holds no tokens, groups,
 * keywords, description or `sizedIntegerTypes`). A contract from `contracts.create` takes
 * `sizedIntegerTypes` from the client's latest version, so to publish to such a network set a
 * trusted `driveProtocolVersion` when creating the client, before creating the contract.
 *
 * Rebuild a contract built at another protocol version than the network's before sending it:
 * `dataContract.rebuildAt(await client.platform.getNetworkProtocolVersion())`. It may
 * otherwise hold document types the network builds otherwise, and then refuse proofs the
 * network gives, such as the sum of a summed property.
 * A network from protocol version 12 does not register a config whose `$formatVersion` is
 * `"0"`, which `new DataContract` gives, and the transition is refused before signing with an
 * error that names `rebuildAt`.
 *
 * @param {Platform} this - bound instance class
 * @param dataContract - contract
 * @param identity - identity
 * @return {DataContractCreateTransition}
 */
export default async function publish(
  this: Platform,
  dataContract: DataContract,
  identity: Identity,
): Promise<DataContractCreateTransition> {
  this.logger.debug(`[Contracts#publish] publish data contract ${dataContract.getId()}`);
  // Built for the protocol version the network runs, whose contract format it takes
  const dpp = await this.getContractWriteDpp();

  const dataContractCreateTransition = dpp.dataContract
    .createDataContractCreateTransition(dataContract);

  this.logger.silly(`[Contracts#publish] created data contract create transition ${dataContract.getId()}`);

  await signStateTransition(this, dataContractCreateTransition, identity, 2);
  await broadcastStateTransition(this, dataContractCreateTransition);

  // Acknowledge identifier to handle retry attempts to mitigate
  // state transition propagation lag
  this.fetcher.acknowledgeIdentifier(dataContract.getId());

  this.logger.debug(`[Contracts#publish] publish data contract ${dataContract.getId()}`);

  return dataContractCreateTransition;
}
