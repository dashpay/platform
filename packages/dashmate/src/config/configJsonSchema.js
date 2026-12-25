import { AUTO_UPDATE_MODES } from '../update/autoUpdatePolicy.js';
import { NETWORKS } from '../constants.js';

export default {
  $schema: 'http://json-schema.org/draft-07/schema#',
  type: 'object',
  definitions: {
    docker: {
      type: 'object',
      properties: {
        allowUnverified: { type: 'boolean' },
        image: {
          type: 'string',
          minLength: 1,
        },
      },
      required: ['image'],
      additionalProperties: false,
    },
    dockerBuild: {
      type: 'object',
      properties: {
        enabled: {
          type: 'boolean',
        },
        context: {
          type: ['string', 'null'],
          minLength: 1,
        },
        dockerFile: {
          type: ['string', 'null'],
          minLength: 1,
        },
        target: {
          type: ['string', 'null'],
        },
        // Extra build args forwarded to `docker compose build` for this
        // image. Each key/value pair becomes a `build.args` entry rendered
        // into the per-config `dynamic-compose.yml` and picked up by compose
        // at build time. Image-specific keys live here:
        // - CARGO_BUILD_PROFILE: "dev" | "release" — Rust profile for
        //   drive-abci / rs-dapi. Release is required for SDK_TEST_DATA
        //   shielded seeding at N > a few thousand.
        // - SDK_TEST_DATA: "true" — enable the SDK test-data cfg flag in
        //   the binary at compile time.
        buildArgs: {
          type: 'object',
          propertyNames: { type: 'string', pattern: '^[A-Za-z_][A-Za-z0-9_]*$' },
          additionalProperties: { type: 'string' },
        },
      },
      required: ['enabled', 'context', 'dockerFile', 'target'],
      additionalProperties: false,
    },
    dockerWithBuild: {
      type: 'object',
      properties: {
        allowUnverified: { type: 'boolean' },
        image: {
          // null means "use the image line this dashmate build ships"; an
          // explicit string is an operator override. See config/derivedDefaults.js
          type: ['string', 'null'],
          minLength: 1,
        },
        build: {
          $ref: '#/definitions/dockerBuild',
        },
      },
      required: ['image', 'build'],
      additionalProperties: false,
    },
    host: {
      type: 'string',
      minLength: 1,
      format: 'ipv4',
    },
    port: {
      type: 'integer',
      minimum: 0,
    },
    tenderdashNodeAddress: {
      type: 'object',
      properties: {
        id: {
          type: 'string',
          minLength: 1,
        },
        host: {
          type: 'string',
          minLength: 1,
        },
        port: {
          $ref: '#/definitions/port',
        },
      },
      required: ['id', 'host', 'port'],
      additionalProperties: false,
    },
    duration: {
      type: 'string',
      pattern: '^0|([0-9]+(\\.[0-9]+)?(ms|m|s|h))$',
    },
    optionalDuration: {
      type: ['null', 'string'],
      pattern: '^[0-9]+(\\.[0-9]+)?(ms|m|s|h)$',
    },
    durationInSeconds: {
      type: 'string',
      pattern: '^[0-9]+(\\.[0-9]+)?s$',
    },
    enabledHostPort: {
      type: 'object',
      properties: {
        enabled: {
          type: 'boolean',
        },
        host: {
          $ref: '#/definitions/host',
        },
        port: {
          $ref: '#/definitions/port',
        },
      },
      additionalProperties: false,
      required: ['enabled', 'host', 'port'],
    },
    quorum: {
      type: 'object',
      properties: {
        llmqType: {
          type: 'integer',
          enum: [1, 2, 3, 4, 5, 6, 100, 101, 102, 103, 104, 105, 106, 107],
        },
        dkgInterval: {
          type: 'integer',
          minimum: 1,
        },
        activeSigners: {
          type: 'integer',
          minimum: 1,
        },
        rotation: {
          type: 'boolean',
        },
      },
      required: ['llmqType', 'dkgInterval', 'activeSigners', 'rotation'],
      additionalProperties: false,
    },
    quorumName: {
      type: 'string',
      enum: [
        'llmq_devnet',
        'llmq_devnet_dip0024',
        'llmq_devnet_platform',
        'llmq_50_60',
        'llmq_60_75',
        'llmq_400_60',
        'llmq_400_85',
        'llmq_100_67',
        'llmq_25_67',
      ],
    },
  },
  properties: {
    description: {
      type: ['string', 'null'],
    },
    group: {
      type: ['string', 'null'],
      pattern: '^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$',
    },
    docker: {
      type: 'object',
      properties: {
        network: {
          type: 'object',
          properties: {
            subnet: {
              type: 'string',
            },
          },
          additionalProperties: false,
          required: ['subnet'],
        },
        baseImage: {
          type: 'object',
          properties: {
            build: {
              $ref: '#/definitions/dockerBuild',
            },
          },
          additionalProperties: false,
          required: ['build'],
        },
      },
      additionalProperties: false,
      required: ['network', 'baseImage'],
    },
    core: {
      type: 'object',
      properties: {
        insight: {
          type: 'object',
          properties: {
            enabled: {
              type: 'boolean',
            },
            ui: {
              type: 'object',
              properties: {
                enabled: {
                  type: 'boolean',
                },
                docker: {
                  $ref: '#/definitions/docker',
                },
              },
              required: ['enabled', 'docker'],
              additionalProperties: false,
            },
            docker: {
              $ref: '#/definitions/docker',
            },
            port: {
              $ref: '#/definitions/port',
            },
          },
          required: ['enabled', 'docker', 'port', 'ui'],
          additionalProperties: false,
        },
        docker: {
          type: 'object',
          properties: {
            allowUnverified: { type: 'boolean' },
            image: {
              type: 'string',
              minLength: 1,
            },
            commandArgs: {
              type: 'array',
              items: {
                type: 'string',
                minLength: 1,
              },
            },
          },
          required: ['image', 'commandArgs'],
          additionalProperties: false,
        },
        p2p: {
          type: 'object',
          properties: {
            host: {
              $ref: '#/definitions/host',
            },
            port: {
              $ref: '#/definitions/port',
            },
            seeds: {
              type: 'array',
              items: {
                type: 'object',
                properties: {
                  host: {
                    type: 'string',
                    minLength: 1,
                  },
                  port: {
                    $ref: '#/definitions/port',
                  },
                },
                required: ['host', 'port'],
                additionalProperties: false,
              },
            },
          },
          required: ['host', 'port', 'seeds'],
          additionalProperties: false,
        },
        rpc: {
          type: 'object',
          properties: {
            host: {
              type: 'string',
              minLength: 1,
              format: 'ipv4',
            },
            port: {
              $ref: '#/definitions/port',
            },
            users: {
              type: 'object',
              minProperties: 1,
              propertyNames: {
                type: 'string',
                minLength: 1,
              },
              additionalProperties: {
                type: 'object',
                properties: {
                  password: {
                    type: 'string',
                    minLength: 1,
                  },
                  whitelist: {
                    type: ['null', 'array'],
                    items: {
                      type: 'string',
                      minLength: 1,
                    },
                    minItems: 1,
                  },
                  lowPriority: {
                    type: 'boolean',
                  },
                },
                required: ['password', 'whitelist', 'lowPriority'],
                additionalProperties: false,
              },
            },
            allowIps: {
              type: 'array',
              items: {
                type: 'string',
              },
            },
          },
          required: ['host', 'port', 'users', 'allowIps'],
          additionalProperties: false,
        },
        zmq: {
          type: 'object',
          properties: {
            host: {
              $ref: '#/definitions/host',
            },
            port: {
              $ref: '#/definitions/port',
            },
          },
          required: ['host', 'port'],
          additionalProperties: false,
        },
        tor: {
          type: 'object',
          properties: {
            enabled: {
              type: 'boolean',
              description: 'Run a Tor sidecar so Core reaches onion peers and '
                + 'publishes an onion service for inbound connections. On by '
                + 'default. The '
                + 'node keeps its IPv4 address: the onion service is an '
                + 'additional address, not a replacement for the one in the '
                + 'masternode registration.',
            },
            docker: {
              $ref: '#/definitions/docker',
            },
            control: {
              type: 'object',
              properties: {
                password: {
                  type: 'string',
                  minLength: 1,
                  description: 'Tor control port password Core authenticates '
                    + 'with to create its onion service',
                },
              },
              required: ['password'],
              additionalProperties: false,
            },
          },
          required: ['enabled', 'docker', 'control'],
          additionalProperties: false,
        },
        spork: {
          type: 'object',
          properties: {
            address: {
              type: ['string', 'null'],
            },
            privateKey: {
              type: ['string', 'null'],
            },
          },
          required: ['address', 'privateKey'],
          additionalProperties: false,
        },
        masternode: {
          type: 'object',
          properties: {
            enable: {
              type: 'boolean',
            },
            operator: {
              type: 'object',
              properties: {
                privateKey: {
                  type: ['string', 'null'],
                },
              },
              required: ['privateKey'],
              additionalProperties: false,
            },
          },
          required: ['enable', 'operator'],
          additionalProperties: false,
        },
        miner: {
          type: 'object',
          properties: {
            enable: {
              type: 'boolean',
            },
            interval: {
              $ref: '#/definitions/duration',
            },
            address: {
              type: ['string', 'null'],
            },
          },
          required: ['enable', 'interval', 'address'],
          additionalProperties: false,
        },
        devnet: {
          type: 'object',
          properties: {
            name: {
              type: ['string', 'null'],
              minLength: 1,
            },
            minimumDifficultyBlocks: {
              type: 'integer',
              minimum: 0,
            },
            powTargetSpacing: {
              type: 'integer',
              minimum: 1,
            },
            llmq: {
              type: 'object',
              properties: {
                chainLocks: {
                  $ref: '#/definitions/quorumName',
                },
                instantSend: {
                  $ref: '#/definitions/quorumName',
                },
                platform: {
                  $ref: '#/definitions/quorumName',
                },
                mnhf: {
                  $ref: '#/definitions/quorumName',
                },
              },
              required: ['chainLocks', 'instantSend', 'platform', 'mnhf'],
              additionalProperties: false,
            },
          },
          additionalProperties: false,
          required: ['name', 'minimumDifficultyBlocks', 'powTargetSpacing'],
        },
        log: {
          type: 'object',
          properties: {
            filePath: {
              type: ['null', 'string'],
              minLength: 1,
              pattern: '^(?:/|[A-Za-z]:[\\\\/])[^\\u0000\\r\\n]+$',
              description: 'Write logs only to stdout if null. Provide an absolute file path on'
                + ' the host machine to also write to a log file there. Use a log file if logs must be'
                + ' retained since stdout logs are stored inside the docker container'
                + ' and removed if the container is removed.',
            },
            debug: {
              type: 'object',
              properties: {
                enabled: {
                  type: 'boolean',
                  description: 'Enable debug logging. Equivalent to setting "debug=1" in the Core configuration file)',
                },
                ips: {
                  type: 'boolean',
                  description: 'Include IP addresses in debug output',
                },
                sourceLocations: {
                  type: 'boolean',
                  description: 'Prepend debug output with name of the originating source'
                    + ' location (source file, line number and function name)',
                },
                threadNames: {
                  type: 'boolean',
                  description: 'Prepend debug output with name of the originating thread (only'
                    + ' available on platforms supporting thread_local)',
                },
                timeMicros: {
                  type: 'boolean',
                  description: 'Add microsecond precision to debug timestamps',
                },
                includeOnly: {
                  type: 'array',
                  uniqueItems: true,
                  description: 'Log all categories if empty. Otherwise, log only the specified categories.',
                  items: {
                    type: 'string',
                    enum: ['net', 'tor', 'mempool', 'http', 'bench', 'zmq', 'walletdb', 'rpc', 'estimatefee',
                      'addrman', 'selectcoins', 'reindex', 'cmpctblock', 'rand', 'prune', 'proxy', 'mempoolrej',
                      'libevent', 'coindb', 'qt', 'leveldb', 'chainlocks', 'gobject', 'instantsend', 'llmq',
                      'llmq-dkg', 'llmq-sigs', 'mnpayments', 'mnsync', 'coinjoin', 'spork', 'netconn',
                    ],
                  },
                },
                exclude: {
                  type: 'array',
                  description: 'Exclude debugging information for one or more categories.',
                  uniqueItems: true,
                  items: {
                    type: 'string',
                    enum: ['net', 'tor', 'mempool', 'http', 'bench', 'zmq', 'walletdb', 'rpc', 'estimatefee',
                      'addrman', 'selectcoins', 'reindex', 'cmpctblock', 'rand', 'prune', 'proxy', 'mempoolrej',
                      'libevent', 'coindb', 'qt', 'leveldb', 'chainlocks', 'gobject', 'instantsend', 'llmq',
                      'llmq-dkg', 'llmq-sigs', 'mnpayments', 'mnsync', 'coinjoin', 'spork', 'netconn',
                    ],
                  },
                },
              },
              additionalProperties: false,
              required: ['enabled', 'ips', 'sourceLocations', 'threadNames', 'timeMicros', 'includeOnly', 'exclude'],
            },
          },
          additionalProperties: false,
          required: ['filePath', 'debug'],
        },
        indexes: {
          type: ['array'],
          uniqueItems: true,
          items: {
            type: 'string',
            enum: ['address', 'tx', 'timestamp', 'spent'],
          },
          description: 'List of core indexes to enable. `platform.enable`, '
            + ' `core.masternode.enable`, and `core.insight.enabled` add indexes dynamically',
        },
        compactFilters: {
          type: 'boolean',
          description: 'Build the BIP158 cfilter index and advertise '
            + 'NODE_COMPACT_FILTERS to peers, so BIP157 SPV clients can sync '
            + 'filter headers + filters from this node. Defaults to true on '
            + 'every preset; flip to false to skip the cfilter index '
            + '(~10% chain-size disk overhead on mainnet).',
        },
      },
      required: ['docker', 'p2p', 'rpc', 'zmq', 'tor', 'spork', 'masternode', 'miner', 'devnet', 'log',
        'indexes', 'insight'],
      additionalProperties: false,
    },
    platform: {
      type: 'object',
      properties: {
        quorumList: {
          type: 'object',
          properties: {
            enabled: {
              type: 'boolean',
            },
            docker: {
              $ref: '#/definitions/docker',
            },
            api: {
              type: 'object',
              properties: {
                host: {
                  $ref: '#/definitions/host',
                },
                port: {
                  $ref: '#/definitions/port',
                },
              },
              required: ['host', 'port'],
              additionalProperties: false,
            },
            previousBlocksOffset: {
              type: 'integer',
              minimum: 0,
            },
            cacheTtlSeconds: {
              type: 'integer',
              minimum: 1,
              description: 'Seconds between reloads of the quorum lists from Core',
            },
            versionCheckHost: {
              type: 'string',
              description: 'Host to use for version checking (used in local networks)',
            },
            addressHostOverride: {
              type: 'string',
              description: 'Override for address host (used in local networks)',
            },
          },
          required: ['enabled', 'docker', 'api', 'previousBlocksOffset', 'cacheTtlSeconds', 'versionCheckHost', 'addressHostOverride'],
          additionalProperties: false,
        },
        gateway: {
          type: 'object',
          properties: {
            docker: {
              $ref: '#/definitions/docker',
            },
            maxConnections: {
              type: 'integer',
              minimum: 1,
              description: 'Maximum number of connections that Gateway accepts from downstream clients',
            },
            maxHeapSizeInBytes: {
              type: 'integer',
              minimum: 1,
              description: 'Maximum heap size in bytes. If the heap size exceeds this value, Gateway will take actions to reduce memory usage',
            },
            upstreams: {
              type: 'object',
              properties: {
                driveGrpc: {
                  $id: 'gatewayUpstream',
                  type: 'object',
                  properties: {
                    maxRequests: {
                      type: 'integer',
                      minimum: 1,
                      description: 'The maximum number of parallel requests',
                    },
                  },
                  required: ['maxRequests'],
                  additionalProperties: false,
                },
                rsDapi: {
                  $ref: 'gatewayUpstream',
                },
                dapiJsonRpc: {
                  $ref: 'gatewayUpstream',
                },
              },
              additionalProperties: false,
              required: ['driveGrpc', 'rsDapi', 'dapiJsonRpc'],
            },
            metrics: {
              $ref: '#/definitions/enabledHostPort',
            },
            admin: {
              $ref: '#/definitions/enabledHostPort',
            },
            listeners: {
              type: 'object',
              properties: {
                dapiAndDrive: {
                  type: 'object',
                  properties: {
                    http2: {
                      type: 'object',
                      properties: {
                        maxConcurrentStreams: {
                          type: 'integer',
                          minimum: 1,
                          description: 'Maximum number of concurrent streams allowed for each connection',
                        },
                      },
                      additionalProperties: false,
                      required: ['maxConcurrentStreams'],
                    },
                    waitForStResultTimeout: {
                      $ref: '#/definitions/durationInSeconds',
                    },
                    host: {
                      type: 'string',
                      minLength: 1,
                      format: 'ipv4',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                  },
                  required: ['http2', 'host', 'port', 'waitForStResultTimeout'],
                  additionalProperties: false,
                },
              },
              required: ['dapiAndDrive'],
              additionalProperties: false,
            },
            rateLimiter: {
              type: 'object',
              properties: {
                docker: {
                  $ref: '#/definitions/docker',
                },
                unit: {
                  type: 'string',
                  enum: ['second', 'minute', 'hour', 'day'],
                },
                requestsPerUnit: {
                  type: 'integer',
                  minimum: 1,
                },
                blacklist: {
                  type: 'array',
                  items: {
                    $ref: '#/definitions/host',
                  },
                  description: 'List of IP addresses that are blacklisted from making requests',
                },
                whitelist: {
                  type: 'array',
                  items: {
                    $ref: '#/definitions/host',
                  },
                  description: 'List of IP addresses that are whitelisted to make requests without limits',
                },
                metrics: {
                  type: 'object',
                  properties: {
                    docker: {
                      $ref: '#/definitions/docker',
                    },
                    enabled: {
                      type: 'boolean',
                    },
                    host: {
                      $ref: '#/definitions/host',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                  },
                  additionalProperties: false,
                  required: ['docker', 'enabled', 'host', 'port'],
                },
                enabled: {
                  type: 'boolean',
                },
                responseHeaders: {
                  type: 'object',
                  description: 'Control emission of RateLimit-* response headers (RateLimit-Limit, '
                    + 'RateLimit-Remaining, RateLimit-Reset). When enabled, rs-dapi-client reads '
                    + 'the Reset header to ban the node for the server-advertised window instead '
                    + 'of the exponential health-ban ladder. Disable only for privacy reasons.',
                  properties: {
                    enabled: {
                      type: 'boolean',
                    },
                  },
                  additionalProperties: false,
                  required: ['enabled'],
                },
              },
              required: ['docker', 'enabled', 'unit', 'requestsPerUnit', 'blacklist', 'whitelist', 'metrics', 'responseHeaders'],
              additionalProperties: false,
            },
            ssl: {
              type: 'object',
              properties: {
                enabled: {
                  type: 'boolean',
                },
                provider: {
                  type: 'string',
                  enum: ['zerossl', 'letsencrypt', 'self-signed', 'file'],
                },
                providerConfigs: {
                  type: 'object',
                  properties: {
                    zerossl: {
                      type: ['object'],
                      properties: {
                        apiKey: {
                          type: ['string', 'null'],
                          minLength: 32,
                        },
                        id: {
                          type: ['string', 'null'],
                          minLength: 32,
                        },
                      },
                      required: ['apiKey', 'id'],
                      additionalProperties: false,
                    },
                    letsencrypt: {
                      type: ['object'],
                      properties: {
                        email: {
                          type: ['string', 'null'],
                        },
                        acmeDirectoryUrl: {
                          type: 'string',
                          format: 'uri',
                          // The response decides what certificate this node
                          // will serve, so it has to be authenticated. Every
                          // real ACME directory is HTTPS; a plaintext one lets
                          // anyone on the path choose the certificate.
                          pattern: '^https://',
                        },
                      },
                      required: ['email', 'acmeDirectoryUrl'],
                      additionalProperties: false,
                    },
                  },
                },
              },
              required: ['provider', 'providerConfigs', 'enabled'],
              additionalProperties: false,
            },
            log: {
              type: 'object',
              properties: {
                level: {
                  type: 'string',
                  description: 'Log level for gateway container logs',
                  enum: ['trace', 'debug', 'info', 'warn', 'error', 'critical', 'off'],
                },
                accessLogs: {
                  type: 'array',
                  description: 'Envoy access logs',
                  items: {
                    oneOf: [
                      {
                        type: 'object',
                        properties: {
                          type: {
                            type: 'string',
                            minLength: 1,
                            enum: ['stdout', 'stderr'],
                            description: 'stdout, stderr or file (absolute file path on host'
                              + ' machine)',
                          },
                          format: {
                            type: 'string',
                            enum: ['text', 'json'],
                          },
                          template: true,
                        },
                        required: ['type', 'format'],
                        additionalProperties: false,
                        if: {
                          type: 'object',
                          properties: {
                            format: {
                              const: 'json',
                            },
                          },
                        },
                        then: {
                          type: 'object',
                          properties: {
                            template: {
                              type: ['null', 'object'],
                              additionalProperties: {
                                type: 'string',
                              },
                              description: 'JSON fields and values. If null, default template is'
                                + ' used. More info:'
                                + ' https://www.envoyproxy.io/docs/envoy/latest/configuration/observability/access_log/usage#format-dictionaries',
                            },
                          },
                          required: ['template'],
                        },
                        else: {
                          type: 'object',
                          properties: {
                            template: {
                              type: ['null', 'string'],
                              description: 'Template string. If null, default template is used.'
                                + ' More info:'
                                + ' https://www.envoyproxy.io/docs/envoy/latest/configuration/observability/access_log/usage#format-strings',
                            },
                          },
                          required: ['template'],
                        },
                      },
                      {
                        type: 'object',
                        properties: {
                          type: {
                            type: 'string',
                            const: 'file',
                            description: 'Access log type: stdout, stderr or file',
                          },
                          format: {
                            type: 'string',
                            enum: ['text', 'json'],
                          },
                          path: {
                            type: 'string',
                            minLength: 1,
                            pattern: '^(?:/|[A-Za-z]:[\\\\/])[^\\u0000\\r\\n]+$',
                          },
                          template: true,
                        },
                        required: ['type', 'format', 'path'],
                        additionalProperties: false,
                        if: {
                          type: 'object',
                          properties: {
                            format: {
                              const: 'json',
                            },
                          },
                        },
                        then: {
                          type: 'object',
                          properties: {
                            template: {
                              type: ['null', 'object'],
                              additionalProperties: {
                                type: 'string',
                              },
                              description: 'JSON fields and values. If null, default template is used.',
                            },
                          },
                          required: ['template'],
                        },
                        else: {
                          type: 'object',
                          properties: {
                            template: {
                              type: ['null', 'string'],
                              description: 'Template string. If null, default template is used.',
                            },
                          },
                          required: ['template'],
                        },
                      },
                    ],
                  },
                },
              },
              additionalProperties: false,
              required: ['level', 'accessLogs'],
            },
          },
          required: ['docker', 'listeners', 'rateLimiter', 'ssl', 'maxHeapSizeInBytes', 'maxConnections', 'upstreams', 'metrics', 'admin', 'log'],
          additionalProperties: false,
        },
        dapi: {
          type: 'object',
          properties: {
            rsDapi: {
              type: 'object',
              properties: {
                docker: {
                  type: 'object',
                  properties: {
                    allowUnverified: { type: 'boolean' },
                    image: {
                      type: ['string', 'null'],
                      minLength: 1,
                    },
                    deploy: {
                      type: 'object',
                      properties: {
                        replicas: {
                          type: 'integer',
                          minimum: 0,
                        },
                      },
                      additionalProperties: false,
                      required: ['replicas'],
                    },
                    build: {
                      $ref: '#/definitions/dockerBuild',
                    },
                  },
                  required: ['image', 'build', 'deploy'],
                  additionalProperties: false,
                },
                metrics: {
                  $ref: '#/definitions/enabledHostPort',
                },
                logs: {
                  type: 'object',
                  properties: {
                    level: {
                      type: 'string',
                      minLength: 1,
                      description: 'error, warn, info, debug, trace, off or logging specification string in RUST_LOG format',
                      enum: ['error', 'warn', 'info', 'debug', 'trace', 'off'],
                    },
                    jsonFormat: {
                      type: 'boolean',
                      description: 'Emit structured JSON application logs when true',
                    },
                    accessLogPath: {
                      type: ['string', 'null'],
                      description: 'Filesystem path for access logs; leave empty or null to disable access logging',
                    },
                    accessLogFormat: {
                      type: 'string',
                      description: 'Access log format',
                      enum: ['combined', 'json'],
                    },
                  },
                  required: ['level', 'jsonFormat', 'accessLogPath', 'accessLogFormat'],
                  additionalProperties: false,
                },
                waitForStResultTimeout: {
                  type: 'integer',
                  minimum: 1,
                  description: 'How many millis to wait for state transition result before timeout',
                },
              },
              required: ['docker', 'metrics', 'logs', 'waitForStResultTimeout'],
              additionalProperties: false,
            },
          },
          required: ['rsDapi'],
          additionalProperties: false,
        },
        drive: {
          type: 'object',
          properties: {
            abci: {
              type: 'object',
              properties: {
                docker: {
                  $ref: '#/definitions/dockerWithBuild',
                },
                logs: {
                  type: 'object',
                  description: 'Define Drive logs',
                  propertyNames: {
                    type: 'string',
                    minLength: 1,
                    pattern: '[a-z0-9]',
                  },
                  additionalProperties: {
                    type: 'object',
                    properties: {
                      destination: {
                        type: 'string',
                        minLength: 1,
                        pattern: '^(?:stdout|stderr|/[^\\u0000\\r\\n]+|[A-Za-z]:[\\\\/][^\\u0000\\r\\n]+)$',
                        description: 'stdout, stderr or absolute path to log file',
                      },
                      level: {
                        type: 'string',
                        minLength: 1,
                        description: 'error, warn, info, debug, trace, silent or logging specification string in RUST_LOG format',
                      },
                      format: {
                        type: 'string',
                        description: 'Log format:'
                          + ' https://docs.rs/tracing-subscriber/latest/tracing_subscriber/fmt/format/index.html',
                        enum: ['full', 'compact', 'pretty', 'json'],
                      },
                      color: {
                        type: ['boolean', 'null'],
                        description: 'Whether or not to use colorful output; defaults to autodetect',
                      },
                    },
                    required: ['destination', 'level', 'format', 'color'],
                    additionalProperties: false,
                  },
                },
                tokioConsole: {
                  type: 'object',
                  properties: {
                    enabled: {
                      type: 'boolean',
                    },
                    host: {
                      $ref: '#/definitions/host',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                    retention: {
                      type: 'integer',
                      minimum: 0,
                      description: 'How many seconds keep data if console is not connected',
                    },
                  },
                  required: ['enabled', 'host', 'port', 'retention'],
                  additionalProperties: false,
                },
                validatorSet: {
                  type: 'object',
                  properties: {
                    quorum: {
                      $ref: '#/definitions/quorum',
                    },
                  },
                  additionalProperties: false,
                  required: ['quorum'],
                },
                chainLock: {
                  type: 'object',
                  properties: {
                    quorum: {
                      $ref: '#/definitions/quorum',
                    },
                  },
                  additionalProperties: false,
                  required: ['quorum'],
                },
                instantLock: {
                  type: 'object',
                  properties: {
                    quorum: {
                      $ref: '#/definitions/quorum',
                    },
                  },
                  additionalProperties: false,
                  required: ['quorum'],
                },
                epochTime: {
                  type: 'integer',
                  minimum: 180,
                },
                metrics: {
                  $ref: '#/definitions/enabledHostPort',
                },
                grovedbVisualizer: {
                  $ref: '#/definitions/enabledHostPort',
                },
                proposer: {
                  type: 'object',
                  properties: {
                    txProcessingTimeLimit: {
                      type: ['null', 'integer'],
                      minimum: 0,
                    },
                  },
                  required: ['txProcessingTimeLimit'],
                  additionalProperties: false,
                },
                stateSync: {
                  type: 'object',
                  properties: {
                    snapshots: {
                      type: 'object',
                      properties: {
                        enabled: {
                          type: 'boolean',
                          description: 'Take state sync snapshots (GroveDB checkpoints) and serve them to peers',
                        },
                        frequencySeconds: {
                          type: 'integer',
                          minimum: 60,
                          description: 'How often to take a snapshot, in seconds',
                        },
                        maxCount: {
                          type: 'integer',
                          minimum: 2,
                          description: 'How many snapshots to keep before pruning the oldest',
                        },
                      },
                      required: ['enabled', 'frequencySeconds', 'maxCount'],
                      additionalProperties: false,
                    },
                  },
                  required: ['snapshots'],
                  additionalProperties: false,
                },
              },
              additionalProperties: false,
              required: ['docker', 'logs', 'tokioConsole', 'validatorSet', 'chainLock', 'epochTime', 'metrics', 'grovedbVisualizer', 'proposer', 'stateSync'],
            },
            tenderdash: {
              type: 'object',
              properties: {
                mode: {
                  type: 'string',
                  enum: ['full', 'validator', 'seed'],
                },
                docker: {
                  $ref: '#/definitions/docker',
                },
                storage: {
                  type: 'object',
                  properties: {
                    sidecarPruning: {
                      type: 'boolean',
                      description: 'Allow Tenderdash to prune old witness sidecars',
                    },
                    sidecarRetention: {
                      type: 'integer',
                      minimum: 0,
                      maximum: Number.MAX_SAFE_INTEGER,
                      description: 'Number of latest blocks to keep witness sidecars for when pruning is enabled. '
                        + 'The effective window is the larger of this count and the consensus retention window.',
                    },
                  },
                  additionalProperties: false,
                },
                witnessTrustAnchor: {
                  type: ['object', 'null'],
                  description: 'Operator-supplied trusted block ID for witness sync',
                  properties: {
                    height: {
                      type: 'integer',
                      minimum: 1,
                      maximum: Number.MAX_SAFE_INTEGER,
                    },
                    hash: {
                      type: 'string',
                      pattern: '^[a-fA-F0-9]{64}$',
                    },
                    partsTotal: {
                      type: 'integer',
                      minimum: 1,
                      maximum: 4294967295,
                    },
                    partsHash: {
                      type: 'string',
                      pattern: '^[a-fA-F0-9]{64}$',
                    },
                    stateId: {
                      type: 'string',
                      pattern: '^[a-fA-F0-9]{64}$',
                    },
                  },
                  required: ['height', 'hash', 'partsTotal', 'partsHash', 'stateId'],
                  additionalProperties: false,
                },
                p2p: {
                  type: 'object',
                  properties: {
                    host: {
                      type: 'string',
                      minLength: 1,
                      format: 'ipv4',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                    persistentPeers: {
                      type: 'array',
                      items: {
                        $ref: '#/definitions/tenderdashNodeAddress',
                      },
                    },
                    witnessArchivePeers: {
                      type: 'array',
                      items: {
                        $ref: '#/definitions/tenderdashNodeAddress',
                      },
                    },
                    seeds: {
                      type: 'array',
                      items: {
                        $ref: '#/definitions/tenderdashNodeAddress',
                      },
                    },
                    allowlistOnly: {
                      type: 'boolean',
                    },
                    flushThrottleTimeout: {
                      $ref: '#/definitions/duration',
                    },
                    maxPacketMsgPayloadSize: {
                      type: 'integer',
                      minimum: 1,
                    },
                    sendRate: {
                      type: 'integer',
                      minimum: 0,
                    },
                    recvRate: {
                      type: 'integer',
                      minimum: 0,
                    },
                    maxConnections: {
                      type: 'integer',
                      minimum: 1,
                    },
                    maxOutgoingConnections: {
                      type: 'integer',
                      minimum: 1,
                    },
                  },
                  required: ['host', 'port', 'persistentPeers', 'seeds', 'allowlistOnly', 'flushThrottleTimeout', 'maxPacketMsgPayloadSize', 'sendRate', 'recvRate', 'maxConnections', 'maxOutgoingConnections'],
                  additionalProperties: false,
                },
                mempool: {
                  type: 'object',
                  properties: {
                    cacheSize: {
                      type: 'integer',
                      minimum: 0,
                    },
                    size: {
                      type: 'integer',
                      minimum: 0,
                    },
                    maxTxsBytes: {
                      type: 'integer',
                      minimum: 0,
                    },
                    timeoutCheckTx: {
                      $ref: '#/definitions/duration',
                    },
                    txEnqueueTimeout: {
                      $ref: '#/definitions/duration',
                    },
                    txSendRateLimit: {
                      type: 'integer',
                      minimum: 0,
                    },
                    txRecvRateLimit: {
                      type: 'integer',
                      minimum: 0,
                    },
                    maxConcurrentCheckTx: {
                      type: 'integer',
                      minimum: 0,
                    },
                    ttlDuration: {
                      $ref: '#/definitions/duration',
                    },
                    ttlNumBlocks: {
                      type: 'integer',
                      minimum: 0,
                    },
                  },
                  additionalProperties: false,
                  required: ['size', 'maxTxsBytes', 'cacheSize', 'timeoutCheckTx', 'txEnqueueTimeout', 'txSendRateLimit', 'txRecvRateLimit', 'maxConcurrentCheckTx', 'ttlDuration', 'ttlNumBlocks'],
                },
                consensus: {
                  type: 'object',
                  properties: {
                    createEmptyBlocks: {
                      type: 'boolean',
                    },
                    createEmptyBlocksInterval: {
                      $ref: '#/definitions/duration',
                    },
                    peer: {
                      type: 'object',
                      properties: {
                        gossipSleepDuration: {
                          $ref: '#/definitions/duration',
                        },
                        queryMaj23SleepDuration: {
                          $ref: '#/definitions/duration',
                        },
                      },
                      additionalProperties: false,
                      required: ['gossipSleepDuration', 'queryMaj23SleepDuration'],
                    },
                    unsafeOverride: {
                      type: 'object',
                      properties: {
                        propose: {
                          type: 'object',
                          properties: {
                            timeout: {
                              $ref: '#/definitions/optionalDuration',
                            },
                            delta: {
                              $ref: '#/definitions/optionalDuration',
                            },
                          },
                          additionalProperties: false,
                          required: ['timeout', 'delta'],
                        },
                        vote: {
                          type: 'object',
                          properties: {
                            timeout: {
                              $ref: '#/definitions/optionalDuration',
                            },
                            delta: {
                              $ref: '#/definitions/optionalDuration',
                            },
                          },
                          additionalProperties: false,
                          required: ['timeout', 'delta'],
                        },
                      },
                      additionalProperties: false,
                      required: ['propose', 'vote'],
                    },
                  },
                  additionalProperties: false,
                  required: ['createEmptyBlocks', 'createEmptyBlocksInterval', 'peer', 'unsafeOverride'],
                },
                log: {
                  type: 'object',
                  properties: {
                    level: {
                      type: 'string',
                      enum: ['trace', 'debug', 'info', 'warn', 'error'],
                      description: 'Log verbosity level',
                    },
                    format: {
                      type: 'string',
                      enum: ['plain', 'json'],
                      description: 'Log format: text or json',
                    },
                    path: {
                      type: ['string', 'null'],
                      minLength: 1,
                      pattern: '^(?:/|[A-Za-z]:[\\\\/])[^\\u0000\\r\\n]+$',
                      description: 'Write to stdout only if null or to stdout and specified log'
                        + ' file (absolute file path on host machine)',
                    },
                  },
                  required: ['level', 'format', 'path'],
                  additionalProperties: false,
                },
                rpc: {
                  type: 'object',
                  properties: {
                    host: {
                      type: 'string',
                      minLength: 1,
                      format: 'ipv4',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                    maxOpenConnections: {
                      type: 'integer',
                      minimum: 0,
                    },
                    timeoutBroadcastTx: {
                      $ref: '#/definitions/duration',
                    },
                  },
                  required: ['host', 'port', 'maxOpenConnections', 'timeoutBroadcastTx'],
                  additionalProperties: false,
                },
                pprof: {
                  type: 'object',
                  properties: {
                    enabled: {
                      type: 'boolean',
                    },
                    port: {
                      $ref: '#/definitions/port',
                    },
                  },
                  required: ['enabled', 'port'],
                  additionalProperties: false,
                },
                metrics: {
                  $ref: '#/definitions/enabledHostPort',
                },
                node: {
                  type: 'object',
                  properties: {
                    id: {
                      type: ['string', 'null'],
                    },
                    key: {
                      type: ['string', 'null'],
                    },
                  },
                  additionalProperties: false,
                },
                moniker: {
                  type: ['string', 'null'],
                },
                initialProtocolVersion: {
                  type: 'integer',
                  minimum: 1,
                  maximum: 4294967295,
                },
                genesis: {
                  type: 'object',
                },
                stateSync: {
                  type: 'object',
                  properties: {
                    enabled: {
                      type: 'boolean',
                      description: 'Bootstrap a fresh node from a state sync snapshot instead of replaying'
                        + ' all blocks. Ignored once the node has local state',
                    },
                    retries: {
                      type: 'integer',
                      minimum: 0,
                      description: 'How many times to retry state sync before falling back to block sync.'
                        + ' 0 means retry indefinitely and never fall back',
                    },
                    chunkRequestTimeout: {
                      description: 'Timeout before re-requesting a snapshot chunk. Tenderdash requires at least 5s',
                      allOf: [
                        {
                          $ref: '#/definitions/duration',
                        },
                        {
                          type: 'string',
                          // At least 5 seconds: 5s+, 5000ms+, or minutes/hours down to 0.1.
                          // The m/h floor is conservative (5s = 0.0833...m has no exact regex
                          // boundary); durations below it must be spelled in s or ms instead
                          pattern: '^(([5-9]|[1-9][0-9]+)(\\.[0-9]+)?s|([5-9][0-9]{3}|[1-9][0-9]{4,})(\\.[0-9]+)?ms|([1-9][0-9]*(\\.[0-9]+)?|0\\.[1-9][0-9]*)[mh])$',
                        },
                      ],
                    },
                    fetchersCount: {
                      type: 'integer',
                      minimum: 1,
                      maximum: 64,
                      description: 'Number of concurrent snapshot chunk fetchers',
                    },
                  },
                  required: ['enabled', 'retries', 'chunkRequestTimeout', 'fetchersCount'],
                  additionalProperties: false,
                },
              },
              required: ['mode', 'docker', 'p2p', 'mempool', 'consensus', 'log', 'rpc', 'pprof', 'node', 'moniker', 'genesis', 'metrics', 'stateSync'],
              additionalProperties: false,
            },
          },
          required: ['abci', 'tenderdash'],
          additionalProperties: false,
        },
        sourcePath: {
          type: ['string', 'null'],
          minLength: 1,
        },
        enable: {
          type: 'boolean',
        },
      },
      required: ['gateway', 'dapi', 'drive', 'sourcePath', 'enable'],
      additionalProperties: false,
    },
    dashmate: {
      type: 'object',
      properties: {
        autoUpdate: {
          type: 'object',
          properties: {
            mode: { type: 'string', enum: AUTO_UPDATE_MODES, default: 'off' },
          },
          required: ['mode'],
          additionalProperties: false,
        },
        helper: {
          type: 'object',
          properties: {
            docker: {
              type: 'object',
              properties: {
                build: {
                  $ref: '#/definitions/dockerBuild',
                },
              },
              required: ['build'],
              additionalProperties: false,
            },
            api: {
              type: 'object',
              properties: {
                enable: {
                  type: 'boolean',
                },
                port: {
                  $ref: '#/definitions/port',
                },
              },
              required: ['enable', 'port'],
              additionalProperties: false,
            },
          },
          required: ['docker', 'api'],
          additionalProperties: false,
        },
      },
      required: ['helper', 'autoUpdate'],
      additionalProperties: false,
    },
    externalIp: {
      type: ['string', 'null'],
      format: 'ipv4',
    },
    network: {
      type: 'string',
      enum: Object.values(NETWORKS),
    },
    environment: {
      type: 'string',
      enum: ['development', 'production'],
    },
  },
  required: ['description', 'group', 'docker', 'core', 'externalIp', 'network', 'environment'],
  additionalProperties: false,
};
