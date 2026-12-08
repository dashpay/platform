import { Platform } from '../../Platform';
import broadcastStateTransition from '../../broadcastStateTransition';
import { signStateTransition } from '../../signStateTransition';

/**
 * Update a contract on the platform
 *
 * Rebuild a contract built at another protocol version than the network's before sending it:
 * `dataContract.rebuildAt(await client.platform.getNetworkProtocolVersion())`. It may
 * otherwise hold document types the network builds otherwise, and then refuse proofs the
 * network gives, such as the sum of a summed property.
 * A network from protocol version 12 does not register a config whose `$formatVersion` is
 * `"0"`, and the transition is refused before signing with an error that names `rebuildAt`.
 *
 * @param {Platform} this - bound instance class
 * @param {DataContract} dataContract - contract
 * @param identity - identity
 * @return {DataContractUpdateTransition}
 */
export default async function update(
  this: Platform,
  dataContract: any,
  identity: any,
): Promise<any> {
  this.logger.debug(`[DataContract#update] Update data contract ${dataContract.getId()}`);
  // Built for the protocol version the network runs, whose contract format it takes
  const dpp = await this.getContractWriteDpp();

  // Clone contract
  const updatedDataContract = dataContract.clone();

  updatedDataContract.incrementVersion();

  const identityId = identity.getId();
  const dataContractId = dataContract.getId();

  const identityContractNonce = await this.nonceManager
    .bumpIdentityContractNonce(identityId, dataContractId);

  const dataContractUpdateTransition = dpp.dataContract
    .createDataContractUpdateTransition(updatedDataContract, identityContractNonce);

  this.logger.silly(`[DataContract#update] Created data contract update transition ${dataContract.getId()}`);

  await signStateTransition(this, dataContractUpdateTransition, identity, 2);
  // Broadcast state transition also wait for the result to be obtained
  await broadcastStateTransition(this, dataContractUpdateTransition);

  this.logger.silly(`[DataContract#update] Broadcasted data contract update transition ${dataContract.getId()}`);
  // Update app with updated data contract if available
  // eslint-disable-next-line
  for (const appName of this.client.getApps().getNames()) {
    const appDefinition = this.client.getApps().get(appName);
    if (appDefinition.contractId.equals(updatedDataContract.getId()) && appDefinition.contract) {
      appDefinition.contract = updatedDataContract;
    }
  }

  this.logger.debug(`[DataContract#updated] Update data contract ${dataContract.getId()}`);
  return dataContractUpdateTransition;
}
