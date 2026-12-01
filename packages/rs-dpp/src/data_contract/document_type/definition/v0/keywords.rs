//! How a group of keywords is declared: one struct per object of the grammar, one field per
//! keyword.
//!
//! [`keywords!`] gives the struct its two forms from one declaration, so they can not drift
//! apart:
//!
//! * As JSON it is the object a schema writes, each field under its keyword. A keyword the
//!   object does not have is refused, and so is one written twice.
//! * As bytes it is the fields that are always present, then one mask saying which of the
//!   optional keywords follow, then those, in the order declared. A keyword left out costs one
//!   bit. A mask naming a keyword the struct does not have is refused, so every value has one
//!   encoding.
//!
//! The order of the fields is the encoding: a keyword is added at the end of its struct, in a
//! new generation of the definition. The keywords written most often come first, so the mask of
//! a usual value fits one byte.

/// Declares a group of keywords. See the module documentation.
macro_rules! keywords {
    (
        $(#[$meta:meta])*
        pub struct $name:ident {
            $(always {
                $(
                    $(#[$always_meta:meta])*
                    $always_key:literal => $always_field:ident: $always_type:ty,
                )*
            })?
            $(
                $(#[$field_meta:meta])*
                $key:literal => $field:ident: $field_type:ty,
            )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(
                $(#[$always_meta])*
                #[serde(rename = $always_key)]
                pub $always_field: $always_type,
            )*)?
            $(
                $(#[$field_meta])*
                #[serde(rename = $key, default, skip_serializing_if = "Option::is_none")]
                pub $field: Option<$field_type>,
            )*
        }

        impl bincode::Encode for $name {
            #[allow(unused_assignments, unused_mut, unused_variables)]
            fn encode<E: bincode::enc::Encoder>(
                &self,
                encoder: &mut E,
            ) -> Result<(), bincode::error::EncodeError> {
                $($(
                    bincode::Encode::encode(&self.$always_field, encoder)?;
                )*)?
                let mut mask = 0u64;
                let mut bit = 0u32;
                $(
                    if self.$field.is_some() {
                        mask |= 1u64 << bit;
                    }
                    bit += 1;
                )*
                bincode::Encode::encode(&mask, encoder)?;
                $(
                    if let Some(value) = &self.$field {
                        bincode::Encode::encode(value, encoder)?;
                    }
                )*
                Ok(())
            }
        }

        keywords!(@decoder $name,
            [Context], bincode::Decode<Context>,
            bincode::de::Decoder<Context = Context>, decode,
            { $($( $always_field: $always_type, )*)? } { $( $field: $field_type, )* });
        keywords!(@decoder $name,
            ['de, Context], bincode::BorrowDecode<'de, Context>,
            bincode::de::BorrowDecoder<'de, Context = Context>, borrow_decode,
            { $($( $always_field: $always_type, )*)? } { $( $field: $field_type, )* });
        keywords!(@decoder $name,
            [Context], bincode::DecodeUntrusted<Context>,
            bincode::de::UntrustedDecoder<Context = Context>, decode_untrusted,
            { $($( $always_field: $always_type, )*)? } { $( $field: $field_type, )* });
        keywords!(@decoder $name,
            ['de, Context], bincode::BorrowDecodeUntrusted<'de, Context>,
            bincode::de::BorrowUntrustedDecoder<'de, Context = Context>,
            borrow_decode_untrusted,
            { $($( $always_field: $always_type, )*)? } { $( $field: $field_type, )* });
    };
    (
        @decoder $name:ident,
        [$($generics:tt)*], $decode:path, $decoder:path, $method:ident,
        { $( $always_field:ident: $always_type:ty, )* }
        { $( $field:ident: $field_type:ty, )* }
    ) => {
        impl<$($generics)*> $decode for $name {
            #[allow(unused_assignments, unused_mut)]
            fn $method<D: $decoder>(
                decoder: &mut D,
            ) -> Result<Self, bincode::error::DecodeError> {
                $(
                    let $always_field = <$always_type as $decode>::$method(decoder)?;
                )*
                let mask = <u64 as $decode>::$method(decoder)?;
                let mut bit = 0u32;
                $(
                    let $field = if mask & (1u64 << bit) != 0 {
                        Some(<$field_type as $decode>::$method(decoder)?)
                    } else {
                        None
                    };
                    bit += 1;
                )*
                if mask.checked_shr(bit).unwrap_or(0) != 0 {
                    return Err(bincode::error::DecodeError::OtherString(format!(
                        "{} has no keyword for a bit set in its mask {mask:#x}",
                        stringify!($name)
                    )));
                }
                Ok($name {
                    $( $always_field, )*
                    $( $field, )*
                })
            }
        }
    };
}

pub(super) use keywords;

#[cfg(test)]
mod tests {
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use serde_json::json;

    keywords! {
        /// A group to test the declaration with.
        pub struct Sample {
            always {
                "name" => name: String,
            }
            "minLength" => min_length: u64,
            "pattern" => pattern: String,
            "unique" => unique: bool,
        }
    }

    fn sample() -> Sample {
        Sample {
            name: "a".to_string(),
            min_length: None,
            pattern: Some("^b$".to_string()),
            unique: Some(true),
        }
    }

    #[test]
    fn should_write_only_the_keywords_present_and_read_them_back() {
        let bytes = bincode::encode_to_vec(sample(), PLATFORM_BINCODE_CONFIG).expect("encodes");
        // The name, the mask (keywords 1 and 2), the pattern and the flag
        assert_eq!(bytes, [1, b'a', 0b110, 3, b'^', b'b', b'$', 1]);
        let (decoded, read) = bincode::borrow_decode_from_slice_untrusted::<Sample, _>(
            &bytes,
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("decodes");
        assert_eq!(read, bytes.len());
        assert_eq!(decoded, sample());
        let (decoded, _) = bincode::decode_from_slice::<Sample, _>(&bytes, PLATFORM_BINCODE_CONFIG)
            .expect("decodes");
        assert_eq!(decoded, sample());
    }

    #[test]
    fn should_refuse_a_mask_naming_a_keyword_the_group_does_not_have() {
        let bytes = [1, b'a', 0b1000];
        let error = bincode::borrow_decode_from_slice_untrusted::<Sample, _>(
            &bytes,
            PLATFORM_BINCODE_CONFIG,
        )
        .expect_err("expected the mask to be refused");
        assert!(error.to_string().contains("no keyword"), "{error}");
    }

    #[test]
    fn should_read_and_write_the_object_a_schema_holds() {
        let written = json!({ "name": "a", "pattern": "^b$", "unique": true });
        let read: Sample = serde_json::from_value(written.clone()).expect("reads");
        assert_eq!(read, sample());
        assert_eq!(serde_json::to_value(&read).expect("writes"), written);
        assert!(
            serde_json::from_value::<Sample>(json!({ "name": "a", "maxLength": 3 })).is_err(),
            "a keyword the group does not have is refused"
        );
    }
}
