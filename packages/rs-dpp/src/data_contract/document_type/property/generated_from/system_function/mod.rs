//! The system functions: built into the platform and named under `sys.`, so
//! that functions a contract brings later can be told apart by name. Each
//! namespace under `sys.` is an enum of its own in a submodule:
//! `sys.stringTransformations` is [`StringTransformation`], in
//! [`string_transformations`], which a `generatedFrom` property is generated
//! with, and `sys.hash` is [`HashFunction`], in [`hash`], which a `refersTo`
//! lookup key is computed with. `sys.tokens` is [`TokenFunction`], in
//! [`tokens`], which a `generatedFrom` property is generated with from protocol
//! version 15: unlike the string transformations, its functions read state.
//! `sys.random` is [`RandomFunction`], in [`random`], which a `generatedFrom`
//! property is generated with from protocol version 17: the platform draws its
//! value from the block's random seed. Each keyword takes the functions of its
//! own namespaces only.

pub mod hash;
pub mod random;
pub mod string_transformations;
pub mod tokens;

pub use hash::HashFunction;
pub use random::{RandomDraw, RandomFunction, RandomRange};
pub use string_transformations::StringTransformation;
pub use tokens::TokenFunction;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A system function, by namespace.
///
/// A closed list of built-ins. Every node must compute exactly the same value,
/// so each function is defined without any table that could differ between
/// builds (Unicode case mappings change between Rust releases): the string
/// transformations change ASCII characters only, the token functions read
/// committed state, and the random functions read the block's random seed,
/// which every node recovers to the same bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemFunction {
    /// `sys.stringTransformations.*`: one string to a string.
    StringTransformation(StringTransformation),
    /// `sys.hash.*`: one or more parameters, their bytes joined, to a hash.
    Hash(HashFunction),
    /// `sys.tokens.*`: one token id to what the token's configuration holds
    /// (protocol version 15).
    Token(TokenFunction),
    /// `sys.random.*`: no parameters to a value drawn from the block's random
    /// seed (protocol version 17).
    Random(RandomFunction),
}

impl SystemFunction {
    /// Every function, in wire-name order: the hashes, the random functions, the
    /// string transformations, then the token functions.
    pub const ALL: [SystemFunction;
        HashFunction::ALL.len()
            + RandomFunction::ALL.len()
            + StringTransformation::ALL.len()
            + TokenFunction::ALL.len()] = {
        let mut all = [SystemFunction::Hash(HashFunction::ALL[0]);
            HashFunction::ALL.len()
                + RandomFunction::ALL.len()
                + StringTransformation::ALL.len()
                + TokenFunction::ALL.len()];
        let mut index = 0;
        while index < HashFunction::ALL.len() {
            all[index] = SystemFunction::Hash(HashFunction::ALL[index]);
            index += 1;
        }
        let mut random = 0;
        while random < RandomFunction::ALL.len() {
            all[index] = SystemFunction::Random(RandomFunction::ALL[random]);
            index += 1;
            random += 1;
        }
        let mut transformation = 0;
        while transformation < StringTransformation::ALL.len() {
            all[index] =
                SystemFunction::StringTransformation(StringTransformation::ALL[transformation]);
            index += 1;
            transformation += 1;
        }
        let mut token = 0;
        while token < TokenFunction::ALL.len() {
            all[index] = SystemFunction::Token(TokenFunction::ALL[token]);
            index += 1;
            token += 1;
        }
        all
    };

    /// The wire name, the value of `generatedFrom.function` or of a lookup
    /// key's `function`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            SystemFunction::StringTransformation(transformation) => transformation.as_str(),
            SystemFunction::Hash(hash) => hash.as_str(),
            SystemFunction::Token(token) => token.as_str(),
            SystemFunction::Random(random) => random.as_str(),
        }
    }

    /// The function a wire name names, `None` for any other name.
    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|function| function.as_str() == name)
    }

    /// How many parameters the function takes: a string transformation one
    /// string, a token function one token id, a random function none, `None`
    /// for a hash, which takes one or more.
    pub const fn parameter_count(&self) -> Option<usize> {
        match self {
            SystemFunction::StringTransformation(_) | SystemFunction::Token(_) => Some(1),
            SystemFunction::Random(_) => Some(0),
            SystemFunction::Hash(_) => None,
        }
    }

    /// Whether a property the function generates is an integer one: `sys.tokens.decimals`
    /// generates a token's decimals, and `sys.random.uniform` an integer of the property's
    /// range. A string transformation generates a string, and a hash generates no property
    /// (it keys a `refersTo` lookup). Every function is named, so one added must say which it
    /// generates.
    pub const fn generates_an_integer(&self) -> bool {
        match self {
            SystemFunction::Token(TokenFunction::Decimals)
            | SystemFunction::Random(RandomFunction::Uniform) => true,
            SystemFunction::StringTransformation(_) | SystemFunction::Hash(_) => false,
        }
    }

    /// Whether the platform draws the value at random, in the block after the document's.
    pub const fn draws_at_random(&self) -> bool {
        matches!(self, SystemFunction::Random(_))
    }

    /// Whether the function reads state: a token function reads the token's
    /// configuration. A property such a function generates is generated when
    /// the document is created, and again only when a replace changes a
    /// parameter; otherwise the document keeps the value it holds. Only the
    /// platform can generate it, so a client leaves it out.
    pub const fn reads_state(&self) -> bool {
        matches!(self, SystemFunction::Token(_))
    }

    /// Whether only the platform can generate a property the function generates, so a
    /// client leaves it out: a token function reads state, and a random function draws from
    /// the block's random seed, which no one knows when the document is sent. Such a value
    /// is generated when the document is created and kept after. A string transformation
    /// generates from the document's own data, which a client can do too.
    pub const fn platform_generated(&self) -> bool {
        matches!(self, SystemFunction::Token(_) | SystemFunction::Random(_))
    }

    /// The string value for `arguments`, the parameters' values in `params`
    /// order. `None` when their count is not the function's, which registration
    /// rules out, and for a function that does not return a string from
    /// strings (a hash, a token function, which reads state, or a random
    /// function, which the platform draws).
    /// The platform writes this value into a document that leaves the property
    /// out, and compares a sent value with it.
    pub fn apply(&self, arguments: &[&str]) -> Option<String> {
        match (self, arguments) {
            (SystemFunction::StringTransformation(transformation), [source]) => {
                Some(transformation.apply(source))
            }
            _ => None,
        }
    }
}

impl fmt::Display for SystemFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Written as its wire name.
impl Serialize for SystemFunction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Read from its wire name; any other name is refused.
impl<'de> Deserialize<'de> for SystemFunction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        SystemFunction::from_wire_name(&name)
            .ok_or_else(|| D::Error::custom(format!("unknown system function {name:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOMOGRAPH_SAFE_ASCII: SystemFunction =
        SystemFunction::StringTransformation(StringTransformation::HomographSafeAscii);

    #[test]
    fn should_apply_the_function_to_its_parameters() {
        assert_eq!(
            HOMOGRAPH_SAFE_ASCII.apply(&["Bob"]),
            Some("b0b".to_string())
        );
        assert_eq!(
            SystemFunction::StringTransformation(StringTransformation::SnakeCase)
                .apply(&["helloWorld"]),
            Some("hello_world".to_string())
        );
    }

    /// A call with another number of parameters than the function takes, which
    /// registration rules out, generates nothing, and neither does a hash, which
    /// returns no string.
    #[test]
    fn should_generate_nothing_for_another_number_of_parameters() {
        for function in SystemFunction::ALL {
            match function {
                SystemFunction::StringTransformation(_) => {
                    assert_eq!(function.parameter_count(), Some(1), "{function}")
                }
                SystemFunction::Hash(_) => {
                    assert_eq!(function.parameter_count(), None, "{function}");
                    assert_eq!(function.apply(&["a"]), None, "{function}");
                }
                SystemFunction::Token(_) => {
                    assert_eq!(function.parameter_count(), Some(1), "{function}");
                    assert_eq!(function.apply(&["a"]), None, "{function}");
                }
                SystemFunction::Random(_) => {
                    assert_eq!(function.parameter_count(), Some(0), "{function}");
                    assert_eq!(function.apply(&["a"]), None, "{function}");
                }
            }
            assert_eq!(
                function.reads_state(),
                matches!(function, SystemFunction::Token(_)),
                "{function}"
            );
            assert_eq!(
                function.platform_generated(),
                matches!(
                    function,
                    SystemFunction::Token(_) | SystemFunction::Random(_)
                ),
                "{function}"
            );
            assert_eq!(function.apply(&[]), None, "{function}");
            assert_eq!(function.apply(&["a", "b"]), None, "{function}");
        }
    }

    #[test]
    fn should_list_every_function_in_wire_name_order() {
        let names: Vec<&str> = SystemFunction::ALL
            .iter()
            .map(SystemFunction::as_str)
            .collect();
        assert_eq!(
            names,
            [
                "sys.hash.sha256d",
                "sys.random.uniform",
                "sys.stringTransformations.camelCase",
                "sys.stringTransformations.capitalize",
                "sys.stringTransformations.homographSafeASCII",
                "sys.stringTransformations.lowercase",
                "sys.stringTransformations.snakeCase",
                "sys.stringTransformations.uppercase",
                "sys.tokens.decimals",
            ]
        );
    }

    #[test]
    fn should_read_and_write_the_wire_name() {
        for function in SystemFunction::ALL {
            assert_eq!(
                SystemFunction::from_wire_name(function.as_str()),
                Some(function)
            );
            assert_eq!(function.to_string(), function.as_str());
            let written = serde_json::to_value(function).expect("serializes");
            assert_eq!(written, serde_json::json!(function.as_str()));
            assert_eq!(
                serde_json::from_value::<SystemFunction>(written).expect("deserializes"),
                function
            );
        }
        assert_eq!(SystemFunction::from_wire_name("homographSafeASCII"), None);
        assert_eq!(
            SystemFunction::from_wire_name("sys.stringTransformations.lowerCase"),
            None
        );
        assert!(serde_json::from_value::<SystemFunction>(serde_json::json!("sys.nope")).is_err());
    }

    /// Meta-schema v3 lists every system function the parser knew at protocol
    /// version 14, each where its keyword takes it, so a name it admits always
    /// parses: the string transformations for `generatedFrom`, the hashes for a
    /// lookup key. The token functions came with protocol version 15 and the random
    /// ones with 17, whose registration is checked natively (`native_schema`), and
    /// the meta-schema, frozen with protocol version 14, keeps refusing them.
    #[test]
    fn should_list_every_function_in_the_meta_schema() {
        let meta_schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../schema/meta_schemas/document/v3/document-meta.json"
        ))
        .expect("the meta-schema is JSON");
        let listed = |pointer: &str| -> Vec<String> {
            meta_schema
                .pointer(pointer)
                .and_then(|names| names.as_array())
                .expect("the meta-schema lists the functions")
                .iter()
                .map(|name| name.as_str().expect("a name").to_string())
                .collect()
        };
        let names = |keep: fn(&SystemFunction) -> bool| -> Vec<String> {
            SystemFunction::ALL
                .iter()
                .filter(|function| keep(function))
                .map(|function| function.as_str().to_string())
                .collect()
        };
        assert_eq!(
            listed("/$defs/documentSchema/properties/generatedFrom/properties/function/enum"),
            names(|function| matches!(function, SystemFunction::StringTransformation(_)))
        );
        assert_eq!(
            listed("/$defs/findByFunction/properties/function/enum"),
            names(|function| matches!(function, SystemFunction::Hash(_)))
        );
    }
}
