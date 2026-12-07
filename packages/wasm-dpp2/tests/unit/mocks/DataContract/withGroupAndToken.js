import json from './json.js';

/**
 * The mock contract in format version 1 with a group, a token and creation time fields: what a
 * transition's `toObject()` writes for each of them.
 */
export default {
  ...json,
  $formatVersion: '1',
  config: { ...json.config, $formatVersion: '1', sizedIntegerTypes: true },
  createdAt: 1700000000000,
  createdAtBlockHeight: 12,
  createdAtEpoch: 3,
  groups: {
    0: {
      $formatVersion: '0',
      members: { '4fJLR2GYTPFdomuTVvNy3VRrvWgvkKPzqehEBpNf2nk6': 1 },
      requiredPower: 1,
    },
  },
  tokens: { 0: {
    "$formatVersion": "0",
    "conventions": {
      "$formatVersion": "0",
      "localizations": {
        "en": {
          "$formatVersion": "0",
          "shouldCapitalize": true,
          "singularForm": "credit",
          "pluralForm": "credits",
        },
      },
      "decimals": 8,
    },
    "conventionsChangeRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "baseSupply": 100000,
    "maxSupply": null,
    "keepsHistory": {
      "$formatVersion": "0",
      "keepsTransferHistory": true,
      "keepsFreezingHistory": true,
      "keepsMintingHistory": true,
      "keepsBurningHistory": true,
      "keepsDirectPricingHistory": true,
      "keepsDirectPurchaseHistory": true,
    },
    "startAsPaused": false,
    "allowTransferToFrozenBalance": true,
    "maxSupplyChangeRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "distributionRules": {
      "$formatVersion": "0",
      "perpetualDistribution": null,
      "perpetualDistributionRules": {
        "$formatVersion": "0",
        "authorizedToMakeChange": {
          "$type": "noOne",
        },
        "adminActionTakers": {
          "$type": "noOne",
        },
        "changingAuthorizedActionTakersToNoOneAllowed": false,
        "changingAdminActionTakersToNoOneAllowed": false,
        "selfChangingAdminActionTakersAllowed": false,
      },
      "preProgrammedDistribution": null,
      "newTokensDestinationIdentity": null,
      "newTokensDestinationIdentityRules": {
        "$formatVersion": "0",
        "authorizedToMakeChange": {
          "$type": "noOne",
        },
        "adminActionTakers": {
          "$type": "noOne",
        },
        "changingAuthorizedActionTakersToNoOneAllowed": false,
        "changingAdminActionTakersToNoOneAllowed": false,
        "selfChangingAdminActionTakersAllowed": false,
      },
      "mintingAllowChoosingDestination": true,
      "mintingAllowChoosingDestinationRules": {
        "$formatVersion": "0",
        "authorizedToMakeChange": {
          "$type": "noOne",
        },
        "adminActionTakers": {
          "$type": "noOne",
        },
        "changingAuthorizedActionTakersToNoOneAllowed": false,
        "changingAdminActionTakersToNoOneAllowed": false,
        "selfChangingAdminActionTakersAllowed": false,
      },
      "changeDirectPurchasePricingRules": {
        "$formatVersion": "0",
        "authorizedToMakeChange": {
          "$type": "noOne",
        },
        "adminActionTakers": {
          "$type": "noOne",
        },
        "changingAuthorizedActionTakersToNoOneAllowed": false,
        "changingAdminActionTakersToNoOneAllowed": false,
        "selfChangingAdminActionTakersAllowed": false,
      },
    },
    "marketplaceRules": {
      "$formatVersion": "0",
      "tradeMode": "NotTradeable",
      "tradeModeChangeRules": {
        "$formatVersion": "0",
        "authorizedToMakeChange": {
          "$type": "noOne",
        },
        "adminActionTakers": {
          "$type": "noOne",
        },
        "changingAuthorizedActionTakersToNoOneAllowed": false,
        "changingAdminActionTakersToNoOneAllowed": false,
        "selfChangingAdminActionTakersAllowed": false,
      },
    },
    "manualMintingRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "manualBurningRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "freezeRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "unfreezeRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "destroyFrozenFundsRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "emergencyActionRules": {
      "$formatVersion": "0",
      "authorizedToMakeChange": {
        "$type": "noOne",
      },
      "adminActionTakers": {
        "$type": "noOne",
      },
      "changingAuthorizedActionTakersToNoOneAllowed": false,
      "changingAdminActionTakersToNoOneAllowed": false,
      "selfChangingAdminActionTakersAllowed": false,
    },
    "mainControlGroup": null,
    "mainControlGroupCanBeModified": {
      "$type": "noOne",
    },
    "description": null,
  } },
  keywords: ['music'],
  description: 'A contract',
};
