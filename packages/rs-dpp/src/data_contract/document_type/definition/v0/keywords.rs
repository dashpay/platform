//! How a group of keywords is declared: one struct per object of the grammar, one field per
//! keyword.
//!
//! [`keywords!`] gives the struct its two forms from one declaration, so they can not drift
//! apart:
//!
//! * As JSON it is the object a schema writes, each field under its keyword. It is read from an
//!   object alone, never from a list of its values. A keyword the object does not have is
//!   refused, and so is one written twice, and one written as `null` where its value is not a
//!   literal that may be `null`: a keyword is left out by leaving it out. A value that does
//!   not read is refused with the keywords that lead to it, as
//!   `` at `properties.label.maxLength` ``.
//! * As bytes it is the fields that are always present, then one mask saying which of the
//!   optional keywords follow, then those, in the order declared. A keyword left out costs one
//!   bit. A mask naming a keyword the struct does not have is refused, so every value has one
//!   encoding. A group with no optional keyword writes its mask all the same, a zero, so that
//!   one can be added to it later, and one with more than 64 does not compile.
//!
//! The order of the fields is the encoding. A keyword added later is an optional one and goes
//! at the end of its struct, where it takes the next bit of the mask: bytes written before it
//! existed have that bit unset, in every group, and decode as they did,
//! so the struct is not copied into a new generation to add one (see "How the grammar grows" in
//! the documentation of [`definition`](crate::data_contract::document_type::definition)). The
//! keywords a group starts with are ordered the most often written first, so the mask of a usual
//! value fits one byte.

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
        #[derive(Debug, Clone, PartialEq, serde::Serialize)]
        pub struct $name {
            $($(
                $(#[$always_meta])*
                #[serde(rename = $always_key)]
                pub $always_field: $always_type,
            )*)?
            $(
                $(#[$field_meta])*
                #[serde(rename = $key, skip_serializing_if = "Option::is_none")]
                pub $field: Option<$field_type>,
            )*
        }

        impl $name {
            /// The keywords the group declares, in the order of the grammar: those it always
            /// holds, then each optional one it holds.
            #[allow(dead_code)]
            pub(crate) fn declared_keywords(&self) -> Vec<&'static str> {
                #[allow(unused_mut)]
                let mut keywords = vec![$($( $always_key, )*)?];
                $(
                    if self.$field.is_some() {
                        keywords.push($key);
                    }
                )*
                keywords
            }
        }

        // An object of the keywords it holds, in the order declared, as `serde` writes it
        #[cfg(any(feature = "validation", feature = "json-conversion"))]
        impl $crate::data_contract::document_type::definition::v0::written::WrittenShape
            for $name
        {
            fn written(
                &self,
            ) -> $crate::data_contract::document_type::definition::v0::written::Written<'_> {
                use $crate::data_contract::document_type::definition::v0::written::Written;
                #[allow(unused_mut)]
                let mut entries: Vec<(&str, Written<'_>)> =
                    vec![$($( ($always_key, Written::Of(&self.$always_field)), )*)?];
                $(
                    if let Some(value) = &self.$field {
                        entries.push(($key, Written::Of(value)));
                    }
                )*
                Written::Map(entries)
            }
        }

        #[cfg(test)]
        impl $crate::data_contract::document_type::definition::v0::layout::EncodingOrder
            for $name
        {
            fn encoding_order() -> Vec<String> {
                $crate::data_contract::document_type::definition::v0::layout::keywords_in_order(
                    &[$($( ($always_key, stringify!($always_type)), )*)?],
                    &[$( ($key, stringify!($field_type)), )*],
                )
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                struct KeywordsVisitor;

                impl<'de> serde::de::Visitor<'de> for KeywordsVisitor {
                    type Value = $name;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter,
                    ) -> std::fmt::Result {
                        formatter.write_str(concat!("an object of ", stringify!($name), " keywords"))
                    }

                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut access: A,
                    ) -> Result<Self::Value, A::Error> {
                        use $crate::data_contract::document_type::definition::v0::support::located;
                        const KEYWORDS: &[&str] = &[$($( $always_key, )*)? $( $key, )*];
                        $($(
                            let mut $always_field: Option<$always_type> = None;
                        )*)?
                        $(
                            let mut $field: Option<$field_type> = None;
                        )*
                        while let Some(keyword) = access.next_key::<String>()? {
                            match keyword.as_str() {
                                $($(
                                    $always_key => {
                                        if $always_field.is_some() {
                                            return Err(<A::Error as serde::de::Error>::duplicate_field($always_key));
                                        }
                                        $always_field = Some(
                                            access
                                                .next_value()
                                                .map_err(|error| located($always_key, error))?,
                                        );
                                    }
                                )*)?
                                $(
                                    $key => {
                                        if $field.is_some() {
                                            return Err(<A::Error as serde::de::Error>::duplicate_field($key));
                                        }
                                        // The value itself, so a `null` is read as one: a
                                        // keyword that takes none refuses it
                                        $field = Some(
                                            access
                                                .next_value()
                                                .map_err(|error| located($key, error))?,
                                        );
                                    }
                                )*
                                other => {
                                    return Err(<A::Error as serde::de::Error>::unknown_field(
                                        other, KEYWORDS,
                                    ))
                                }
                            }
                        }
                        Ok($name {
                            $($(
                                $always_field: $always_field.ok_or_else(|| {
                                    <A::Error as serde::de::Error>::missing_field($always_key)
                                })?,
                            )*)?
                            $( $field, )*
                        })
                    }
                }

                // From a map alone: a derived reader would also take a list of the values
                deserializer.deserialize_map(KeywordsVisitor)
            }
        }

        impl bincode::Encode for $name {
            fn encode<E: bincode::enc::Encoder>(
                &self,
                encoder: &mut E,
            ) -> Result<(), bincode::error::EncodeError> {
                $($(
                    bincode::Encode::encode(&self.$always_field, encoder)?;
                )*)?
                keywords!(@optional_encode self, encoder; $( $field, )*);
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
    // The optional keywords of a group as bytes. A group that has none writes its mask too: a
    // keyword added to it later then finds its bit unset in the bytes written before
    (@optional_encode $self:ident, $encoder:ident; $( $field:ident, )*) => {
        // The mask has a bit for each: a 65th would share the first one's
        const _: () = assert!(
            <[&str]>::len(&[$( stringify!($field), )*]) <= 64,
            "a group of keywords holds at most 64 optional ones"
        );
        #[allow(unused_mut)]
        let mut mask = 0u64;
        #[allow(unused_mut)]
        let mut bit = 0u32;
        $(
            if $self.$field.is_some() {
                mask |= 1u64 << bit;
            }
            bit += 1;
        )*
        let _ = bit;
        bincode::Encode::encode(&mask, $encoder)?;
        $(
            if let Some(value) = &$self.$field {
                bincode::Encode::encode(value, $encoder)?;
            }
        )*
    };
    (
        @optional_decode $name:ident, $decode:path, $method:ident, $decoder:ident;
        $( $field:ident: $field_type:ty, )*
    ) => {
        let mask = <u64 as $decode>::$method($decoder)?;
        #[allow(unused_mut)]
        let mut bit = 0u32;
        $(
            let $field = if mask & (1u64 << bit) != 0 {
                Some(<$field_type as $decode>::$method($decoder)?)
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
    };
    (
        @decoder $name:ident,
        [$($generics:tt)*], $decode:path, $decoder:path, $method:ident,
        { $( $always_field:ident: $always_type:ty, )* }
        { $( $field:ident: $field_type:ty, )* }
    ) => {
        impl<$($generics)*> $decode for $name {
            fn $method<D: $decoder>(
                decoder: &mut D,
            ) -> Result<Self, bincode::error::DecodeError> {
                $(
                    let $always_field = <$always_type as $decode>::$method(decoder)?;
                )*
                keywords!(@optional_decode $name, $decode, $method, decoder;
                    $( $field: $field_type, )*);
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

    keywords! {
        /// A group whose keywords are all always present.
        pub struct Pair {
            always {
                "field" => field: String,
                "pattern" => pattern: String,
            }
        }
    }

    keywords! {
        /// [`Pair`] with an optional keyword added to it later.
        pub struct GrownPair {
            always {
                "field" => field: String,
                "pattern" => pattern: String,
            }
            "unique" => unique: bool,
        }
    }

    /// A group without optional keywords writes a mask of zero, so that the bytes written before
    /// a keyword was added to it decode as the group with the keyword left out.
    #[test]
    fn should_write_a_mask_for_a_group_without_optional_keywords() {
        let pair = Pair {
            field: "a".to_string(),
            pattern: "b".to_string(),
        };
        let bytes = bincode::encode_to_vec(&pair, PLATFORM_BINCODE_CONFIG).expect("encodes");
        assert_eq!(bytes, [1, b'a', 1, b'b', 0]);
        let (decoded, read) =
            bincode::borrow_decode_from_slice_untrusted::<Pair, _>(&bytes, PLATFORM_BINCODE_CONFIG)
                .expect("decodes");
        assert_eq!((decoded, read), (pair, bytes.len()));

        let (grown, read) = bincode::borrow_decode_from_slice_untrusted::<GrownPair, _>(
            &bytes,
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("expected the bytes to decode as the group with a keyword added");
        assert_eq!(read, bytes.len());
        assert_eq!(
            grown,
            GrownPair {
                field: "a".to_string(),
                pattern: "b".to_string(),
                unique: None,
            }
        );
        // Written back, the group with the keyword left out is the same bytes
        assert_eq!(
            bincode::encode_to_vec(&grown, PLATFORM_BINCODE_CONFIG).expect("encodes"),
            bytes
        );

        // A bit set in the mask of a group that has no keyword for it is refused
        let error = bincode::borrow_decode_from_slice_untrusted::<Pair, _>(
            &[1, b'a', 1, b'b', 1],
            PLATFORM_BINCODE_CONFIG,
        )
        .expect_err("expected the mask to be refused");
        assert!(error.to_string().contains("no keyword"), "{error}");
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

    #[test]
    fn should_refuse_a_null_keyword_and_a_list_in_place_of_the_object() {
        for written in [
            // Read as the keyword left out, it would be dropped from the schema written back
            json!({ "name": "a", "minLength": null }),
            json!({ "name": null }),
            // Read by position, it would be written back as an object
            json!(["a"]),
            json!(["a", 3, "^b$", true]),
            json!({ "pattern": "^b$" }),
        ] {
            assert!(
                serde_json::from_value::<Sample>(written.clone()).is_err(),
                "{written} is refused"
            );
        }
    }
}
