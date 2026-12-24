export const servicePaths = Object.freeze({
  core: 'core',
  core_tor: 'core.tor',
  core_insight: 'core.insight',
  core_insight_ui: 'core.insight.ui',
  drive_abci: 'platform.drive.abci',
  drive_tenderdash: 'platform.drive.tenderdash',
  rs_dapi: 'platform.dapi.rsDapi',
  gateway: 'platform.gateway',
  gateway_rate_limiter: 'platform.gateway.rateLimiter',
  gateway_rate_limiter_metrics: 'platform.gateway.rateLimiter.metrics',
  quorum_list: 'platform.quorumList',
});

export const imageEnvs = Object.freeze({
  dashmate_helper: 'DASHMATE_HELPER_DOCKER_IMAGE',
  core: 'CORE_DOCKER_IMAGE',
  core_tor: 'CORE_TOR_DOCKER_IMAGE',
  core_insight: 'CORE_INSIGHT_DOCKER_IMAGE',
  core_insight_ui: 'CORE_INSIGHT_UI_DOCKER_IMAGE',
  drive_abci: 'PLATFORM_DRIVE_ABCI_DOCKER_IMAGE',
  drive_tenderdash: 'PLATFORM_DRIVE_TENDERDASH_DOCKER_IMAGE',
  rs_dapi: 'PLATFORM_DAPI_RS_DAPI_DOCKER_IMAGE',
  gateway: 'PLATFORM_GATEWAY_DOCKER_IMAGE',
  gateway_rate_limiter: 'PLATFORM_GATEWAY_RATE_LIMITER_DOCKER_IMAGE',
  gateway_rate_limiter_metrics: 'PLATFORM_GATEWAY_RATE_LIMITER_METRICS_DOCKER_IMAGE',
  quorum_list: 'PLATFORM_QUORUM_LIST_DOCKER_IMAGE',
  gateway_rate_limiter_redis: 'PLATFORM_GATEWAY_RATE_LIMITER_REDIS_DOCKER_IMAGE',
});

export function serviceKey(name, config) {
  return name === 'core_insight' && config.get('core.insight.ui.enabled') ? 'core_insight_ui' : name;
}
