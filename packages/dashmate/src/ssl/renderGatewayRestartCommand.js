import renderConfigFlag from '../util/renderConfigFlag.js';
import { NODE_STATE } from './readNodeState.js';

/**
 * The command that restarts the gateway, so that it mounts its certificate
 * files again
 *
 * `restart --platform` stops Platform by its Compose profiles. With the
 * quorum list enabled that stops Core too, without the DKG check a masternode
 * gets before Core stops, and starting Platform alone then fails, so the
 * whole node is restarted instead.
 *
 * @param {Config} config
 * @return {string}
 */
export default function renderGatewayRestartCommand(config) {
  const flag = renderConfigFlag(config.getName());

  return config.get('platform.quorumList.enabled')
    ? `dashmate restart ${flag}`
    : `dashmate restart ${flag} --platform`;
}

/**
 * The command that starts a gateway that is stopped while Core runs, or null
 * in any other state.
 *
 * `dashmate start` refuses while any service runs. With nothing of Platform
 * running, `restart --platform` refuses too - its stop finds nothing to stop -
 * so Platform is started alone; with other Platform services up, it is
 * restarted the way any gateway is. With the quorum list enabled, Platform
 * cannot be started alone - the quorum list depends on Core, which a Platform
 * selection leaves out, and Compose refuses that project - so the whole node is
 * restarted instead.
 *
 * @param {Config} config
 * @param {string|null} nodeState - one of NODE_STATE
 * @return {string|null}
 */
export function renderGatewayStartCommand(config, nodeState) {
  if (nodeState === NODE_STATE.PLATFORM_STOPPED) {
    return config.get('platform.quorumList.enabled')
      ? renderGatewayRestartCommand(config)
      : `dashmate start ${renderConfigFlag(config.getName())} --platform`;
  }

  if (nodeState === NODE_STATE.GATEWAY_STOPPED) {
    return renderGatewayRestartCommand(config);
  }

  return null;
}
