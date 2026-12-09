import { Platform } from '../../Platform';

/**
 * Create and prepare contracts for the platform
 *
 * The contract is created for the client's protocol version: its `driveProtocolVersion`
 * option, or the latest version the bundled DPP knows, whose config types integers by size
 * (`sizedIntegerTypes`). To publish to a network before protocol version 9, which cannot hold
 * that, set a trusted `driveProtocolVersion` when creating the client, before creating the
 * contract: `publish` refuses a contract the network's format would change.
 *
 * @param {Platform} this - bound instance class
 * @param contractDefinitions - contract definitions
 * @param identity - identity
 * @returns created contracts
 */
export async function create(
  this: Platform,
  contractDefinitions: any,
  identity: any,
): Promise<any> {
  this.logger.debug('[Contracts#create] create data contract');

  await this.initialize();

  const identityNonce = await this.nonceManager.bumpIdentityNonce(identity.getId());
  const dataContract = this.dpp.dataContract.create(
    identity.getId(),
    BigInt(identityNonce),
    contractDefinitions,
  );

  this.logger.debug(`[Contracts#create] created data contract "${dataContract.getId()}"`);

  return dataContract;
}

export default create;
