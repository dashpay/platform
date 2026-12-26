import path from 'path';

import defaultCoreImage from './coreImage.js';
import Config from '../../src/config/Config.js';
import {
  NETWORK_MAINNET,
  PACKAGE_ROOT_DIR,
  LETSENCRYPT_ACME_DIRECTORY_URL,
} from '../../src/constants.js';

/**
 * @returns {getBaseConfig}
 */
export default function getBaseConfigFactory() {
  /**
   * @typedef {function} getBaseConfig
   * @returns {Config}
   */
  function getBaseConfig() {
    const options = {
      description: 'base config for use as template',
      group: null,
      docker: {
        network: {
          subnet: '0.0.0.0/0',
        },
        baseImage: {
          build: {
            enabled: false,
            context: path.join(PACKAGE_ROOT_DIR, '..', '..'),
            dockerFile: path.join(PACKAGE_ROOT_DIR, '..', '..', 'Dockerfile'),
            target: '',
          },
        },
      },
      core: {
        insight: {
          enabled: false,
          ui: {
            enabled: false,
            docker: {
              image: 'dashpay/insight:4.0.11',
            },
          },
          docker: {
            image: 'dashpay/insight-api:4.0.10',
          },
          port: 3001,
        },
        docker: {
          image: defaultCoreImage,
          commandArgs: [],
        },
        p2p: {
          host: '0.0.0.0',
          port: 9999,
          seeds: [],
        },
        rpc: {
          host: '127.0.0.1',
          port: 9998,
          users: {
            dashmate: {
              password: 'rpcpassword',
              whitelist: null,
              lowPriority: false,
            },
            quorum_list: {
              password: 'rpcpassword',
              whitelist: [
                'quorum', 'masternode', 'getblockcount',
              ],
              lowPriority: true,
            },
            dapi: {
              password: 'rpcpassword',
              whitelist: [
                'getbestblockhash', 'getblockhash', 'sendrawtransaction', 'getrawtransaction',
                'getblockstats', 'getmerkleblocks', 'getrawtransactionmulti', 'getrawmempool',
                'getblockcount', 'getbestchainlock', 'getblock', 'getblockheader', 'getblockheaders',
                'protxdiff', 'getnetworkinfo', 'getblockchaininfo', 'mnsyncstatus', 'masternodestatus',
              ],
              lowPriority: true,
            },
            drive_consensus: {
              password: 'rpcpassword',
              whitelist: [
                'getbestchainlock', 'getblockchaininfo', 'getrawtransaction', 'submitchainlock',
                'verifychainlock', 'protxlistdiff', 'quorumlistextended', 'quoruminfo',
                'getassetunlockstatuses', 'sendrawtransaction', 'mnsyncstatus', 'getblockheader', 'getblockhash',
                'getspecialtxes', 'getdeploymentinfo', 'protxinfo',
              ],
              lowPriority: false,
            },
            drive_check_tx: {
              password: 'rpcpassword',
              whitelist: ['getrawtransaction'],
              lowPriority: true,
            },
            tenderdash: {
              password: 'rpcpassword',
              whitelist: [
                'quoruminfo', 'quorumverify', 'quorumplatformsign', 'masternodestatus', 'masternodelist',
                'ping', 'getnetworkinfo',
              ],
              lowPriority: false,
            },
          },
          allowIps: ['127.0.0.1', '172.16.0.0/12', '192.168.0.0/16'],
        },
        zmq: {
          host: '127.0.0.1',
          port: 29998,
        },
        // Tor sidecar. On by default: it adds an onion service and onion
        // peers on top of the node's IPv4 identity, it does not replace it.
        // The masternode ProTx address stays IPv4; see docs/config/core.md.
        tor: {
          enabled: true,
          docker: {
            // Pinned to the multi-arch index digest: the tag is a third
            // party's and can be re-pushed. Bumping Tor means updating both.
            image: 'osminogin/tor-simple:0.4.9.11@sha256:7aef2e7d957e2236d5fac7fca8e67c15fe65e6349eb90099da1cdc26bc4caa69',
          },
          control: {
            password: 'torpassword',
          },
        },
        spork: {
          address: null,
          privateKey: null,
        },
        masternode: {
          enable: true,
          operator: {
            privateKey: null,
          },
        },
        miner: {
          enable: false,
          interval: '2.5m',
          address: null,
        },
        devnet: {
          name: null,
          minimumDifficultyBlocks: 0,
          powTargetSpacing: 150,
          llmq: {
            chainLocks: 'llmq_devnet',
            instantSend: 'llmq_devnet_dip0024',
            platform: 'llmq_devnet_platform',
            mnhf: 'llmq_devnet',
          },
        },
        log: {
          filePath: null,
          debug: {
            enabled: false,
            ips: false,
            sourceLocations: false,
            threadNames: false,
            timeMicros: false,
            includeOnly: [],
            exclude: [],
          },
        },
        indexes: [],
        // BIP158 cfilter index + NODE_COMPACT_FILTERS service bit.
        // Default-on across every preset so dashmate-managed nodes
        // are BIP157 SPV-friendly out of the box. Operators who
        // can't spare the cfilter index disk overhead (~10% of
        // chain size on mainnet) can flip this off via
        // `dashmate config set core.compactFilters false`.
        compactFilters: true,
      },
      platform: {
        quorumList: {
          enabled: false,
          docker: {
            image: 'dashpay/quorum-list-server:0.8.0',
          },
          api: {
            host: '127.0.0.1',
            port: 2444,
          },
          previousBlocksOffset: 8,
          // How often the service reloads the quorum lists from Core. It answers
          // requests from that copy only, so a quorum formed since the last reload
          // is missing from its answers until the next one.
          cacheTtlSeconds: 60,
          versionCheckHost: '',
          addressHostOverride: '',
        },
        gateway: {
          docker: {
            image: 'dashpay/envoy:1.39.0-impr.1',
          },
          maxConnections: 1000,
          maxHeapSizeInBytes: 125000000, // 1 Gb
          upstreams: {
            driveGrpc: {
              maxRequests: 100,
            },
            rsDapi: {
              maxRequests: 100,
            },
            dapiJsonRpc: {
              maxRequests: 100,
            },
          },
          metrics: {
            enabled: false,
            host: '127.0.0.1',
            port: 9090,
          },
          admin: {
            enabled: false,
            host: '127.0.0.1',
            port: 9901,
          },
          listeners: {
            dapiAndDrive: {
              http2: {
                maxConcurrentStreams: 10,
              },
              waitForStResultTimeout: '125s',
              host: '0.0.0.0',
              port: 443,
            },
          },
          log: {
            level: 'info',
            accessLogs: [
              {
                type: 'stdout',
                format: 'text',
                template: null,
              },
            ],
          },
          rateLimiter: {
            docker: {
              image: 'envoyproxy/ratelimit:3fcc3609',
            },
            metrics: {
              enabled: false,
              docker: {
                image: 'prom/statsd-exporter:v0.26.1',
              },
              host: '127.0.0.1',
              port: 9102,
            },
            unit: 'minute',
            requestsPerUnit: 150,
            blacklist: [],
            whitelist: [],
            enabled: true,
            responseHeaders: {
              enabled: true,
            },
          },
          ssl: {
            enabled: false,
            provider: 'zerossl',
            providerConfigs: {
              zerossl: {
                apiKey: null,
                id: null,
              },
              letsencrypt: {
                email: null,
                acmeDirectoryUrl: LETSENCRYPT_ACME_DIRECTORY_URL,
              },
            },
          },
        },
        dapi: {
          rsDapi: {
            docker: {
              image: null,
              deploy: {
                replicas: 1,
              },
              build: {
                enabled: false,
                context: path.join(PACKAGE_ROOT_DIR, '..', '..'),
                dockerFile: path.join(PACKAGE_ROOT_DIR, '..', '..', 'Dockerfile'),
                target: 'rs-dapi',
                buildArgs: {},
              },
            },
            metrics: {
              enabled: false,
              host: '127.0.0.1',
              port: 9091,
            },
            logs: {
              level: 'debug',
              jsonFormat: false,
              accessLogPath: null,
              accessLogFormat: 'combined',
            },
            waitForStResultTimeout: 120000,
          },
        },
        drive: {
          abci: {
            docker: {
              image: null,
              build: {
                enabled: false,
                context: path.join(PACKAGE_ROOT_DIR, '..', '..'),
                dockerFile: path.join(PACKAGE_ROOT_DIR, '..', '..', 'Dockerfile'),
                target: 'drive-abci',
                // Extra Docker build args — see the `buildArgs` field on
                // `dockerBuild` in the config schema.
                buildArgs: {},
              },
            },
            logs: {
              stdout: {
                destination: 'stdout',
                level: 'info',
                format: 'compact',
                color: true,
              },
            },
            tokioConsole: {
              enabled: false,
              host: '127.0.0.1',
              port: 6669,
              retention: 60 * 3,
            },
            validatorSet: {
              quorum: {
                llmqType: 4,
                dkgInterval: 24,
                activeSigners: 24,
                rotation: false,
              },
            },
            chainLock: {
              quorum: {
                llmqType: 2,
                dkgInterval: 288,
                activeSigners: 4,
                rotation: false,
              },
            },
            instantLock: {
              quorum: {
                llmqType: 5,
                dkgInterval: 288,
                activeSigners: 32,
                rotation: true,
              },
            },
            metrics: {
              enabled: false,
              host: '127.0.0.1',
              port: 29090,
            },
            grovedbVisualizer: {
              enabled: false,
              host: '127.0.0.1',
              port: 8083,
            },
            proposer: {
              txProcessingTimeLimit: null,
            },
            epochTime: 788400,
            stateSync: {
              snapshots: {
                enabled: true,
                frequencySeconds: 600,
                maxCount: 6,
              },
            },
          },
          tenderdash: {
            mode: 'full',
            docker: {
              image: 'dashpay/tenderdash:3.0.0-dev.1',
            },
            storage: {
              sidecarPruning: false,
              sidecarRetention: 0,
            },
            witnessTrustAnchor: null,
            p2p: {
              host: '0.0.0.0',
              port: 26656,
              persistentPeers: [],
              witnessArchivePeers: [],
              seeds: [],
              allowlistOnly: false,
              flushThrottleTimeout: '100ms',
              maxPacketMsgPayloadSize: 10240,
              sendRate: 5120000,
              recvRate: 5120000,
              maxConnections: 64,
              maxOutgoingConnections: 30,
            },
            rpc: {
              host: '127.0.0.1',
              port: 26657,
              maxOpenConnections: 900,
              timeoutBroadcastTx: 0,
            },
            pprof: {
              enabled: false,
              port: 6060,
            },
            metrics: {
              enabled: false,
              host: '127.0.0.1',
              port: 26660,
            },
            mempool: {
              cacheSize: 15000,
              size: 5000,
              // 100 MiB, the bytes of 50 full blocks. See `max-txs-bytes` in the
              // Tenderdash config template for what this budget is sized against.
              maxTxsBytes: 104857600,
              timeoutCheckTx: '1s',
              txEnqueueTimeout: '10ms',
              txSendRateLimit: 10,
              txRecvRateLimit: 12,
              maxConcurrentCheckTx: 250,
              ttlDuration: '0s',
              ttlNumBlocks: 0,
            },
            consensus: {
              createEmptyBlocks: true,
              createEmptyBlocksInterval: '3m',
              peer: {
                gossipSleepDuration: '100ms',
                queryMaj23SleepDuration: '2s',
              },
              unsafeOverride: {
                propose: {
                  timeout: null,
                  delta: null,
                },
                vote: {
                  timeout: null,
                  delta: null,
                },
              },
            },
            log: {
              level: 'info',
              format: 'plain',
              path: null,
            },
            node: {
              id: null,
              key: null,
            },
            genesis: {
              consensus_params: {
                block: {
                  max_bytes: '2097152',
                  max_gas: '57631392000',
                  time_iota_ms: '5000',
                },
                evidence: {
                  max_age: '100000',
                  max_age_num_blocks: '100000',
                  max_age_duration: '172800000000000',
                },
                validator: {
                  pub_key_types: ['bls12381'],
                },
                timeout: {
                  propose: '50000000000',
                  propose_delta: '5000000000',
                  vote: '10000000000',
                  vote_delta: '1000000000',
                },
                synchrony: {
                  message_delay: '70000000000',
                  precision: '1000000000',
                },
                abci: {
                  recheck_tx: true,
                },
              },
            },
            moniker: null,
            // Serving snapshots to peers is always on in Tenderdash; `enabled`
            // only makes a fresh node bootstrap from a snapshot, and Tenderdash
            // ignores it once the node has local state, so it is safe on by
            // default for existing nodes.
            stateSync: {
              enabled: true,
              retries: 3,
              chunkRequestTimeout: '15s',
              fetchersCount: 4,
            },
          },
        },
        sourcePath: null,
        enable: true,
      },
      dashmate: {
        autoUpdate: { mode: 'off' },
        helper: {
          docker: {
            build: {
              enabled: false,
              context: path.join(PACKAGE_ROOT_DIR, '..', '..'),
              dockerFile: path.join(PACKAGE_ROOT_DIR, '..', '..', 'Dockerfile'),
              target: 'dashmate-helper',
            },
          },
          api: {
            enable: false,
            port: 9100,
          },
        },
      },
      externalIp: null,
      network: NETWORK_MAINNET,
      environment: 'production',
    };

    return new Config('base', options);
  }

  return getBaseConfig;
}
