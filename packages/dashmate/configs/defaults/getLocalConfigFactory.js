import lodash from 'lodash';

import {
  DEFAULT_INITIAL_PROTOCOL_VERSION, NETWORK_LOCAL, SSL_PROVIDERS,
} from '../../src/constants.js';
import Config from '../../src/config/Config.js';

const { merge: lodashMerge } = lodash;
/**
 * @param {getBaseConfig} getBaseConfig
 * @returns {getLocalConfig}
 */
export default function getLocalConfigFactory(getBaseConfig) {
  /**
   * @typedef {function} getLocalConfig
   * @returns {Config}
   */
  function getLocalConfig() {
    const options = {
      description: 'template for local configs',
      docker: {
        network: {
          subnet: '172.24.24.0/24',
        },
      },
      core: {
        insight: {
          port: 23001,
        },
        p2p: {
          port: 20001,
        },
        rpc: {
          port: 20002,
        },
        zmq: {
          port: 49998,
        },
        // Mirrors the `core.compactFilters: true` set on the base
        // config; restated explicitly here because the local
        // preset is the canonical surface where dev BIP157 SPV
        // clients (e.g. the swift-sdk iOS example app pointed at
        // `local_seed`) need cfilter sync to work, and we want
        // that requirement to survive any future flip of the base
        // default.
        compactFilters: true,
      },
      dashmate: {
        helper: {
          api: {
            port: 29100,
          },
        },
      },
      platform: {
        quorumList: {
          api: {
            port: 22444,
          },
          // Platform signs with a new quorum seconds after Core mines it. With the
          // base 60 s reload, SDKs that take keys from this service (the test suite
          // among them) fail to verify every proof signed in between. Releases of
          // the service before 0.7.0 read Core on every request.
          cacheTtlSeconds: 1,
        },
        gateway: {
          ssl: {
            provider: SSL_PROVIDERS.SELF_SIGNED,
          },
          metrics: {
            port: 29090,
          },
          admin: {
            port: 29901,
          },
          listeners: {
            dapiAndDrive: {
              port: 2443,
            },
          },
          rateLimiter: {
            enabled: false,
            metrics: {
              port: 29102,
            },
          },
        },
        dapi: {
          rsDapi: {
            metrics: {
              port: 29091,
            },
          },
        },
        drive: {
          tenderdash: {
            initialProtocolVersion: DEFAULT_INITIAL_PROTOCOL_VERSION,
            p2p: {
              port: 46656,
              flushThrottleTimeout: '10ms',
              maxPacketMsgPayloadSize: 1024,
              sendRate: 20000000,
              recvRate: 20000000,
            },
            rpc: {
              port: 46657,
            },
            pprof: {
              port: 46060,
            },
            metrics: {
              port: 46660,
            },
            // A local network genesis starts every node from scratch at the
            // same time, so there is no populated peer to state sync from.
            stateSync: {
              enabled: false,
            },
          },
          abci: {
            tokioConsole: {
              port: 26669,
            },
            metrics: {
              port: 49090,
            },
            grovedbVisualizer: {
              port: 28083,
            },
            epochTime: 1200,
            validatorSet: {
              quorum: {
                llmqType: 106,
                dkgInterval: 24,
                activeSigners: 2,
                rotation: false,
              },
            },
            chainLock: {
              quorum: {
                llmqType: 100,
                dkgInterval: 24,
                activeSigners: 2,
                rotation: false,
              },
            },
            instantLock: {
              quorum: {
                llmqType: 104,
                dkgInterval: 24,
                activeSigners: 2,
                rotation: false,
              },
            },
            stateSync: {
              snapshots: {
                enabled: false,
              },
            },
          },
        },
      },
      environment: 'development',
      network: NETWORK_LOCAL,
    };

    return new Config('local', lodashMerge({}, getBaseConfig()
      .getStoredOptions(), options));
  }

  return getLocalConfig;
}
