//! How the values of the grammar that are not groups of keywords are declared: a value that is
//! one of a few names or of a few codes, and a value that is one of several shapes.
//!
//! Neither is read by a derived reader, which takes more than the grammar writes: a name
//! written as an object of one key, a value held in memory whole before any of it is checked.
//! Each macro here writes a reader that takes the one shape declared and nothing else, and
//! visits a value as it reads it, so a nested value is counted against the nesting bound
//! before it is entered.

/// Declares a value that is one of a few names, written as a string and read from a string
/// alone. As bytes it is the position of its name among those declared, so a name is only ever
/// added at the end.
macro_rules! names {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $text:literal => $variant:ident,
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            bincode::Encode,
            bincode::Decode,
            bincode::DecodeUntrusted,
        )]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                $variant,
            )+
        }

        impl $name {
            /// The name as a schema writes it.
            pub fn name(self) -> &'static str {
                match self {
                    $( $name::$variant => $text, )+
                }
            }
        }

        #[cfg(test)]
        impl $crate::data_contract::document_type::definition::v0::layout::EncodingOrder
            for $name
        {
            fn encoding_order() -> Vec<String> {
                $crate::data_contract::document_type::definition::v0::layout::in_order(&[
                    $( format!("{:?}", $text), )+
                ])
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.name())
            }
        }

        #[cfg(any(feature = "validation", feature = "json-conversion"))]
        impl $crate::data_contract::document_type::definition::v0::written::WrittenShape
            for $name
        {
            fn written(
                &self,
            ) -> $crate::data_contract::document_type::definition::v0::written::Written<'_> {
                $crate::data_contract::document_type::definition::v0::written::Written::Scalar(
                    Some(self.name()),
                )
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                struct NameVisitor;

                impl serde::de::Visitor<'_> for NameVisitor {
                    type Value = $name;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter,
                    ) -> std::fmt::Result {
                        formatter.write_str(concat!("one of", $(" `", $text, "`",)+))
                    }

                    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<$name, E> {
                        match text {
                            $( $text => Ok($name::$variant), )+
                            other => Err(E::unknown_variant(other, &[$( $text, )+])),
                        }
                    }
                }

                deserializer.deserialize_str(NameVisitor)
            }
        }
    };
}

/// Declares a value that is one of a few codes, written as an integer and read from an integer
/// alone. As bytes it is the position of its code among those declared, so a code is only ever
/// added at the end.
macro_rules! codes {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $code:literal => $variant:ident,
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            bincode::Encode,
            bincode::Decode,
            bincode::DecodeUntrusted,
        )]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                $variant,
            )+
        }

        impl $name {
            /// The code as a schema writes it.
            pub fn code(self) -> u8 {
                match self {
                    $( $name::$variant => $code, )+
                }
            }
        }

        #[cfg(test)]
        impl $crate::data_contract::document_type::definition::v0::layout::EncodingOrder
            for $name
        {
            fn encoding_order() -> Vec<String> {
                $crate::data_contract::document_type::definition::v0::layout::in_order(&[
                    $( format!("code {}", $code), )+
                ])
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u8(self.code())
            }
        }

        #[cfg(any(feature = "validation", feature = "json-conversion"))]
        impl $crate::data_contract::document_type::definition::v0::written::WrittenShape
            for $name
        {
            fn written(
                &self,
            ) -> $crate::data_contract::document_type::definition::v0::written::Written<'_> {
                $crate::data_contract::document_type::definition::v0::written::Written::Scalar(None)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                struct CodeVisitor;

                impl serde::de::Visitor<'_> for CodeVisitor {
                    type Value = $name;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter,
                    ) -> std::fmt::Result {
                        formatter.write_str(concat!("one of", $(" ", stringify!($code),)+))
                    }

                    fn visit_u64<E: serde::de::Error>(self, code: u64) -> Result<$name, E> {
                        match code {
                            $( $code => Ok($name::$variant), )+
                            other => Err(E::custom(format!(
                                concat!("{} is not one of", $(" ", stringify!($code),)+),
                                other
                            ))),
                        }
                    }

                    // A source that holds integers signed, as a `platform_value::Value` read
                    // from a JavaScript number does, hands a code over as an `i64`: the same
                    // code, read as JSON reads it
                    fn visit_i64<E: serde::de::Error>(self, code: i64) -> Result<$name, E> {
                        match u64::try_from(code) {
                            Ok(code) => self.visit_u64(code),
                            Err(_) => Err(E::custom(format!(
                                concat!("{} is not one of", $(" ", stringify!($code),)+),
                                code
                            ))),
                        }
                    }
                }

                deserializer.deserialize_u64(CodeVisitor)
            }
        }
    };
}

/// Declares a value that is one of several shapes, each its own variant: a boolean, a number,
/// a string, a list or an object. The shape written picks the variant, which is then read from
/// it; a shape no variant declares is refused without being read. As bytes it is the position
/// of its variant, then the variant, so a variant is only ever added at the end.
///
/// `number` takes an integer of either sign or a number with a fraction; what the variant holds
/// decides which of them it reads.
macro_rules! shapes {
    (
        $(#[$meta:meta])*
        $expecting:literal
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $shape:ident => $variant:ident($held:ty),
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug,
            Clone,
            PartialEq,
            serde::Serialize,
            bincode::Encode,
            bincode::Decode,
            bincode::DecodeUntrusted,
        )]
        #[serde(untagged)]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                $variant($held),
            )+
        }

        // Written as the value its variant holds
        #[cfg(any(feature = "validation", feature = "json-conversion"))]
        impl $crate::data_contract::document_type::definition::v0::written::WrittenShape
            for $name
        {
            fn written(
                &self,
            ) -> $crate::data_contract::document_type::definition::v0::written::Written<'_> {
                match self {
                    $(
                        $name::$variant(held) =>
                            $crate::data_contract::document_type::definition::v0::written::WrittenShape::written(held),
                    )+
                }
            }

            fn child(
                &self,
                segment: &str,
            ) -> Option<(
                usize,
                $crate::data_contract::document_type::definition::v0::written::Written<'_>,
            )> {
                match self {
                    $(
                        $name::$variant(held) =>
                            $crate::data_contract::document_type::definition::v0::written::WrittenShape::child(held, segment),
                    )+
                }
            }
        }

        #[cfg(test)]
        impl $crate::data_contract::document_type::definition::v0::layout::EncodingOrder
            for $name
        {
            fn encoding_order() -> Vec<String> {
                $crate::data_contract::document_type::definition::v0::layout::in_order(&[
                    $(
                        $crate::data_contract::document_type::definition::v0::layout::shape_entry(
                            stringify!($shape),
                            stringify!($variant),
                            stringify!($held),
                        ),
                    )+
                ])
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                struct ShapeVisitor;

                impl<'de> serde::de::Visitor<'de> for ShapeVisitor {
                    type Value = $name;

                    fn expecting(
                        &self,
                        formatter: &mut std::fmt::Formatter,
                    ) -> std::fmt::Result {
                        formatter.write_str($expecting)
                    }

                    $( shapes!(@visit $shape, $name, $variant, $held); )+
                }

                deserializer.deserialize_any(ShapeVisitor)
            }
        }
    };
    (@visit bool, $name:ident, $variant:ident, $held:ty) => {
        fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<$name, E> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::BoolDeserializer::<E>::new(value),
            )
            .map($name::$variant)
        }
    };
    (@visit number, $name:ident, $variant:ident, $held:ty) => {
        fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<$name, E> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::U64Deserializer::<E>::new(value),
            )
            .map($name::$variant)
        }

        fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<$name, E> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::I64Deserializer::<E>::new(value),
            )
            .map($name::$variant)
        }

        fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<$name, E> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::F64Deserializer::<E>::new(value),
            )
            .map($name::$variant)
        }
    };
    (@visit str, $name:ident, $variant:ident, $held:ty) => {
        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<$name, E> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::StrDeserializer::<E>::new(value),
            )
            .map($name::$variant)
        }
    };
    (@visit seq, $name:ident, $variant:ident, $held:ty) => {
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, access: A) -> Result<$name, A::Error> {
            <$held as serde::Deserialize>::deserialize(
                serde::de::value::SeqAccessDeserializer::new(access),
            )
            .map($name::$variant)
        }
    };
    (@visit map, $name:ident, $variant:ident, $held:ty) => {
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> Result<$name, A::Error> {
            let held = <$held as serde::Deserialize>::deserialize(
                serde::de::value::MapAccessDeserializer::new(&mut access),
            )?;
            // A reader of an object of one key stops after it: nothing may follow
            if let Some(key) = access.next_key::<String>()? {
                return Err(<A::Error as serde::de::Error>::custom(format!(
                    "`{key}` is written beside the one key the object takes"
                )));
            }
            Ok($name::$variant(held))
        }
    };
}

pub(super) use codes;
pub(super) use names;
pub(super) use shapes;

#[cfg(test)]
mod tests {
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use serde_json::json;

    names! {
        /// A value of two names.
        pub enum Order {
            /// The first.
            "asc" => Ascending,
            /// The second.
            "desc-ending" => Descending,
        }
    }

    shapes! {
        /// A value of four shapes.
        "a boolean, an integer, a name or a list of names"
        pub enum Sample {
            /// A boolean.
            bool => Flag(bool),
            /// An integer.
            number => Count(u64),
            /// A name.
            str => Order(Order),
            /// Names.
            seq => Orders(Vec<Order>),
        }
    }

    #[test]
    fn should_read_a_name_from_a_string_alone() {
        assert_eq!(
            serde_json::from_value::<Order>(json!("desc-ending")).expect("reads"),
            Order::Descending
        );
        assert_eq!(
            serde_json::to_value(Order::Descending).expect("writes"),
            json!("desc-ending")
        );
        assert_eq!(
            bincode::encode_to_vec(Order::Descending, PLATFORM_BINCODE_CONFIG).expect("encodes"),
            [1]
        );
        for written in [
            // A derived reader takes each of these for the name
            json!({ "asc": null }),
            json!({ "asc": [] }),
            json!(["asc"]),
            json!("Ascending"),
            json!("descending"),
            json!(0),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<Order>(written.clone()).is_err(),
                "{written} is refused"
            );
        }
    }

    codes! {
        /// A value of two codes.
        pub enum Level {
            /// The first.
            1 => Low,
            /// The second.
            3 => High,
        }
    }

    #[test]
    fn should_read_a_code_from_an_integer_alone() {
        assert_eq!(
            serde_json::from_value::<Level>(json!(3)).expect("reads"),
            Level::High
        );
        assert_eq!(serde_json::to_value(Level::High).expect("writes"), json!(3));
        assert_eq!(
            bincode::encode_to_vec(Level::High, PLATFORM_BINCODE_CONFIG).expect("encodes"),
            [1]
        );
        for written in [
            json!(0),
            json!(2),
            json!(-1),
            json!(3.0),
            json!("3"),
            json!("High"),
            json!({ "High": null }),
            json!([3]),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<Level>(written.clone()).is_err(),
                "{written} is refused"
            );
        }
    }

    #[test]
    fn should_pick_the_variant_by_the_shape_written() {
        for (written, read) in [
            (json!(true), Sample::Flag(true)),
            (json!(3), Sample::Count(3)),
            (json!("asc"), Sample::Order(Order::Ascending)),
            (
                json!(["asc", "desc-ending"]),
                Sample::Orders(vec![Order::Ascending, Order::Descending]),
            ),
        ] {
            assert_eq!(
                serde_json::from_value::<Sample>(written.clone()).expect("reads"),
                read
            );
            assert_eq!(serde_json::to_value(&read).expect("writes"), written);
        }
        for written in [
            // A shape no variant declares
            json!({ "asc": null }),
            json!(null),
            // The shape of a variant, holding what the variant does not
            json!(-3),
            json!(3.5),
            json!("up"),
            json!(["asc", 3]),
            json!([["asc"]]),
        ] {
            assert!(
                serde_json::from_value::<Sample>(written.clone()).is_err(),
                "{written} is refused"
            );
        }
    }
}
