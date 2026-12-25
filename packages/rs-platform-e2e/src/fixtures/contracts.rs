use anyhow::Result;
use dpp::{
    data_contract::factory::DataContractFactory,
    prelude::{DataContract, Identifier},
    version::PlatformVersion,
};
use serde_json::json;

/// Likes are addressed by their values and owner. The hashtag index skips
/// a missing tag, but the reference still requires agreement with the post.
pub fn yappr(owner: Identifier, platform_version: &PlatformVersion) -> Result<DataContract> {
    let docs = json!({
        "post": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": false,
            "indices": [{"name": "byHashtag", "properties": [{"hashtag": "asc"}]}],
            "properties": {
                "hashtag": {"type": "string", "minLength": 1, "maxLength": 63, "position": 0},
                "message": {"type": "string", "maxLength": 280, "position": 1}
            },
            "additionalProperties": false
        },
        "like": {
            "type": "object",
            "indexOnly": true,
            "documentsMutable": false,
            "canBeDeleted": true,
            "indices": [
                {
                    "name": "byHashtagPost",
                    "properties": [{"hashtag": "asc"}, {"postId": "asc"}],
                    "terminal": "$ownerId",
                    "countable": "countable",
                    "rangeCountable": true,
                    "rankedCountable": true,
                    "skipIfAbsent": true
                },
                {"name": "byPost", "properties": [{"postId": "asc"}]},
                {"name": "byLiker", "properties": [{"$ownerId": "asc"}], "terminal": "postId"}
            ],
            "properties": {
                "hashtag": {"type": "string", "minLength": 1, "maxLength": 63, "position": 0},
                "postId": {
                    "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": {
                        "type": "permanentDocument", "documentType": "post",
                        "where": {"hashtag": "hashtag"}
                    },
                    "position": 1
                }
            },
            "required": ["postId"],
            "additionalProperties": false
        }
    });
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(owner, 1, docs.into(), None, None)?
        .data_contract_owned())
}

pub fn notes(owner: Identifier, platform_version: &PlatformVersion) -> Result<DataContract> {
    let docs = json!({
        "note": {
            "type": "object",
            "documentsKeepHistory": true,
            "documentsMutable": true,
            "canBeDeleted": true,
            "canBeErased": true,
            "properties": {"message": {"type": "string", "maxLength": 256, "position": 0}},
            "required": ["message"],
            "additionalProperties": false
        }
    });
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(owner, 1, docs.into(), None, None)?
        .data_contract_owned())
}

/// Same properties, positions and indices as the JS suite's getDataContractFixture.
pub fn nice_documents(
    owner: Identifier,
    nonce: u64,
    platform_version: &PlatformVersion,
) -> Result<DataContract> {
    let docs = json!({
        "niceDocument": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "position": 0
                }
            },
            "required": [
                "$createdAt"
            ],
            "additionalProperties": false
        },
        "withByteArrays": {
            "type": "object",
            "indices": [
                {
                    "name": "index1",
                    "properties": [
                        {
                            "byteArrayField": "asc"
                        }
                    ]
                }
            ],
            "properties": {
                "byteArrayField": {
                    "type": "array",
                    "byteArray": true,
                    "maxItems": 16,
                    "position": 0
                },
                "identifierField": {
                    "type": "array",
                    "byteArray": true,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "minItems": 32,
                    "maxItems": 32,
                    "position": 1
                }
            },
            "required": [
                "byteArrayField"
            ],
            "additionalProperties": false
        },
        "indexedDocument": {
            "type": "object",
            "indices": [
                {
                    "name": "index1",
                    "properties": [
                        {
                            "$ownerId": "asc"
                        },
                        {
                            "firstName": "asc"
                        }
                    ],
                    "unique": true
                },
                {
                    "name": "index2",
                    "properties": [
                        {
                            "$ownerId": "asc"
                        },
                        {
                            "lastName": "asc"
                        }
                    ],
                    "unique": true
                },
                {
                    "name": "index3",
                    "properties": [
                        {
                            "lastName": "asc"
                        }
                    ]
                },
                {
                    "name": "index4",
                    "properties": [
                        {
                            "$createdAt": "asc"
                        },
                        {
                            "$updatedAt": "asc"
                        }
                    ]
                },
                {
                    "name": "index5",
                    "properties": [
                        {
                            "$updatedAt": "asc"
                        }
                    ]
                },
                {
                    "name": "index6",
                    "properties": [
                        {
                            "$createdAt": "asc"
                        }
                    ]
                }
            ],
            "properties": {
                "firstName": {
                    "type": "string",
                    "maxLength": 63,
                    "position": 0
                },
                "lastName": {
                    "type": "string",
                    "maxLength": 63,
                    "position": 1
                }
            },
            "required": [
                "firstName",
                "$createdAt",
                "$updatedAt",
                "lastName"
            ],
            "additionalProperties": false
        }
    });
    let config = json!({
        "canBeDeleted": false,
        "readonly": false,
        "keepsHistory": true,
        "documentsKeepHistoryContractDefault": false,
        "documentsMutableContractDefault": true
    });
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(owner, nonce, docs.into(), Some(config.into()), None)?
        .data_contract_owned())
}

/// A fresh contract per batch case isolates its unique tags.
pub fn batch_notes(owner: Identifier, platform_version: &PlatformVersion) -> Result<DataContract> {
    let docs = json!({
        "note":{
            "type":"object",
            "properties":{"tag":{"type":"string","maxLength":32,"position":0}},
            "required":["tag"],
            "additionalProperties":false,
            "indices":[{"name":"byTag","properties":[{"tag":"asc"}],"unique":true}]
        }
    });
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(owner, 1, docs.into(), None, None)?
        .data_contract_owned())
}

pub fn contacts(owner: Identifier, platform_version: &PlatformVersion) -> Result<DataContract> {
    let docs = json!({
        "profile": {
            "type": "object",
            "indices": [{"name": "ownerId", "properties": [{"$ownerId": "asc"}], "unique": true}],
            "properties": {
                "avatarUrl": {"type": "string", "format": "uri", "maxLength": 255, "position": 0},
                "about": {"type": "string", "maxLength": 255, "position": 1}
            },
            "required": ["avatarUrl", "about"],
            "additionalProperties": false
        },
        "contact": {
            "type": "object",
            "requiresIdentityEncryptionBoundedKey": 2,
            "requiresIdentityDecryptionBoundedKey": 2,
            "indices": [{
                "name": "ownerIdToUserId",
                "properties": [{"$ownerId": "asc"}, {"toUserId": "asc"}],
                "unique": true
            }],
            "properties": {
                "toUserId": {
                    "type": "array", "byteArray": true,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "minItems": 32, "maxItems": 32, "position": 0
                },
                "publicKey": {"type": "array", "byteArray": true, "maxItems": 1952, "position": 1}
            },
            "required": ["toUserId", "publicKey"],
            "additionalProperties": false
        }
    });
    Ok(DataContractFactory::new(platform_version.protocol_version)?
        .create_with_value_config(owner, 1, docs.into(), None, None)?
        .data_contract_owned())
}
