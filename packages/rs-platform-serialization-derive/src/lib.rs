mod attribute;
mod derive_bincode;
mod derive_bincode_enum;
mod derive_bincode_struct;
mod deserialize_enum;
mod deserialize_struct;
mod serialize_enum;
mod serialize_struct;
mod split;

extern crate proc_macro;

use crate::deserialize_enum::derive_platform_deserialize_enum;
use crate::deserialize_struct::derive_platform_deserialize_struct;
use crate::serialize_enum::derive_platform_serialize_enum;
use crate::serialize_struct::derive_platform_serialize_struct;
use proc_macro::TokenStream;
use proc_macro2::{Ident, Span};
use quote::{format_ident, quote};
use syn::{parse_macro_input, Data, DeriveInput, Expr, Lit, LitInt, LitStr, Meta, Path};

struct VersionAttributes {
    crate_name: Ident,
    passthrough: bool,
    platform_serialize_limit: Option<usize>,
    untagged: bool,
    unversioned: bool,
    trust: DecodeTrust,
    platform_serialize_into: Option<Path>,
    platform_version_path: Option<LitStr>,
    #[allow(dead_code)] // TODO this is never read
    allow_prepend_version: bool,
    #[allow(dead_code)] // TODO this is never read
    force_prepend_version: bool,
}

/// Which bincode decoder a derived deserialization runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DecodeTrust {
    /// Bytes this node wrote itself: Drive state read back from GroveDB,
    /// wallet storage, locally generated fixtures. Ordinary decoding, which
    /// reserves each collection from its length prefix.
    Trusted,
    /// Bytes from a peer, a client, a proof or a host caller. Untrusted
    /// decoding, which reserves nothing from a length prefix before the
    /// elements it announces have actually been read.
    Untrusted,
}

/// The trait and method names one trust level derives.
struct TrustNames {
    decode_from_slice: proc_macro2::TokenStream,
    deserializable: Ident,
    deserialize_with_bytes_len: Ident,
    deserialize_no_limit_with_bytes_len: Ident,
    from_versioned_structure: Ident,
    versioned_deserialize: Ident,
    limit_from_versioned_structure: Ident,
    versioned_limit_deserialize: Ident,
}

impl DecodeTrust {
    fn names(self) -> TrustNames {
        let (trait_suffix, fn_suffix, decode_from_slice) = match self {
            DecodeTrust::Trusted => ("Trusted", "trusted", quote! { bincode::decode_from_slice }),
            DecodeTrust::Untrusted => (
                "Untrusted",
                "untrusted",
                quote! { bincode::decode_from_slice_untrusted },
            ),
        };
        TrustNames {
            decode_from_slice,
            deserializable: format_ident!("PlatformDeserializable{}", trait_suffix),
            deserialize_with_bytes_len: format_ident!(
                "deserialize_from_bytes_{}_with_bytes_len",
                fn_suffix
            ),
            deserialize_no_limit_with_bytes_len: format_ident!(
                "deserialize_from_bytes_{}_no_limit_with_bytes_len",
                fn_suffix
            ),
            from_versioned_structure: format_ident!(
                "PlatformDeserializableFromVersionedStructure{}",
                trait_suffix
            ),
            versioned_deserialize: format_ident!("versioned_deserialize_{}", fn_suffix),
            limit_from_versioned_structure: format_ident!(
                "PlatformLimitDeserializableFromVersionedStructure{}",
                trait_suffix
            ),
            versioned_limit_deserialize: format_ident!("versioned_limit_deserialize_{}", fn_suffix),
        }
    }
}

impl VersionAttributes {
    fn check_for_enum(&self) {
        if self.platform_serialize_into.is_some() {
            panic!("'into' can not be used for platform versioning of enums")
        }
    }

    fn check_for_struct(&self) {
        if self.passthrough {
            panic!("'passthrough' can not be used for platform versioning of structs")
        }
        if self.untagged {
            panic!("'untagged' can not be used for platform versioning of structs")
        }
    }
}

// TODO serialize_consume and serialize aren't actually adding
/// This proc macro derives the `PlatformSerialize` trait for the input data structure.
/// The derived trait implementation will provide methods to serialize the data into a binary format, with some customization options.
/// The `platform_error_type` attribute specifies the error type to be used in the `Result` types of the serialization methods.
/// The `platform_serialize` attribute specifies optional serialization behaviors, which include the following:
///
/// - `passthrough`: If the attribute is an enum, it serializes the inner data directly, bypassing the enum's own serialization.
///   This means the serialization process is handled by the inner data itself rather than the enum.
///
///   If `MyEnum::Variant1(inner)` is serialized, it will call `inner.serialize()` directly instead of `MyEnum::Variant1(inner).serialize()`.
///
/// - `untagged`: If the attribute is an enum, it makes the enum untagged. This means the enum variants are serialized directly without their variant names or prefix number.
///   Unlike `passthrough`, `untagged` still uses the enum's serialization method, but it does not include the variant name in the serialized data.
///   This is useful for cases where the variant names are not necessary or desired in the serialized output.
///
///   Note: `passthrough` and `untagged` have different use-cases and cannot be used together. If an enum is marked with `passthrough`, its inner types handle the serialization.
///   If it's marked with `untagged`, the enum itself handles the serialization, but without including variant names.
///
/// - `limit`: This sets a maximum limit on the serialized size. The value of `limit` should be a number.
/// - `into`: This attribute is used to specify a conversion before serialization. The value of `into` should be the path of the target type. The input data will be converted into this type before serialization. This can only be used on structs.
/// - `derive_bincode`: If this attribute is set, we will automatically derive bincode encode. If passthrough will encode the inner variant
/// - `allow_prepend_version`: If this attribute is set, we allow serialization with version prefix and without.
/// - `force_prepend_version`: If this attribute is set, we allow serialization only with version prefix.
///
/// Note that the `passthrough` attribute cannot be used with any other attribute except derive_bincode.
///
/// The derived trait will include these methods:
///
/// - `serialize`: This method serializes the data into a `Vec<u8>`. If the `limit` is specified, it will enforce the limit on the serialized size.
/// - `serialize_consume`: This method is similar to `serialize`, but it takes `self` by value.
///
/// The implementation uses the `bincode` library for serialization. The configuration of `bincode` is set to use big endian and to limit the size according to the `limit` attribute. If the `limit` attribute is not set, the size is unlimited.
///
/// Errors from the `bincode` library are converted into the specified platform error type. If a size limit is exceeded, the error will be `MaxEncodedBytesReachedError`.
///
/// This macro is intended to be used for platform-specific serialization where it is necessary to control the serialization process more closely than what is provided by the standard `Serialize` trait.
#[proc_macro_derive(PlatformSerialize, attributes(platform_error_type, platform_serialize))]
pub fn derive_platform_serialize(input: TokenStream) -> TokenStream {
    let cloned_input = input.clone();

    let derive_input = parse_macro_input!(input as DeriveInput);
    let name = &derive_input.ident;

    // Extract the error type from the attribute.
    let error_type = derive_input
        .attrs
        .iter()
        .find_map(|attr| {
            if attr.path().is_ident("platform_error_type") {
                Some(attr.parse_args::<syn::Path>().unwrap())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            syn::parse_str::<syn::Path>("ProtocolError")
                .expect("Failed to parse default error type")
        });

    let mut passthrough = false;
    let mut platform_serialize_limit = None;
    let mut untagged = false;
    let mut unversioned = false;
    let mut platform_serialize_into = None;
    let mut platform_version_path = None;
    let mut crate_name: Ident = Ident::new("crate", Span::call_site()); // default value is "crate"
    let mut allow_prepend_version = false;
    let mut force_prepend_version = false;

    if let Some(platform_serialize_attr) = derive_input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("platform_serialize"))
    {
        platform_serialize_attr
            .parse_nested_meta(|meta| {
                if meta.path.is_ident("crate_name") {
                    let value = meta.value()?;
                    let crate_name_str: LitStr = value.parse()?;
                    crate_name = syn::parse_str(&crate_name_str.value()).unwrap();
                } else if meta.path.is_ident("passthrough") {
                    passthrough = true;
                } else if meta.path.is_ident("unversioned") {
                    unversioned = true;
                } else if meta.path.is_ident("allow_prepend_version") {
                    allow_prepend_version = true;
                } else if meta.path.is_ident("force_prepend_version") {
                    force_prepend_version = true;
                } else if meta.path.is_ident("limit") {
                    let value = meta.value()?;
                    let parsed_limit: LitInt = value.parse()?;
                    platform_serialize_limit = Some(
                        parsed_limit
                            .base10_parse::<usize>()
                            .expect("Expected a number for 'limit'"),
                    );
                } else if meta.path.is_ident("untagged") {
                    untagged = true;
                } else if meta.path.is_ident("into") {
                    let value = meta.value()?;
                    let parsed_into: LitStr = value.parse()?;
                    platform_serialize_into = Some(
                        parsed_into
                            .parse::<syn::Path>()
                            .expect("Expected a valid path for 'into'"),
                    );
                } else if meta.path.is_ident("platform_version_path") {
                    let value = meta.value()?;
                    platform_version_path = Some(value.parse()?);
                } else {
                    return Err(meta.error(
                        format!("unsupported parameter {:?}", meta.path.get_ident()).as_str(),
                    ));
                }
                Ok(())
            })
            .expect("expected to parse nested meta");
    }

    if passthrough
        && (platform_serialize_limit.is_some() || untagged || platform_serialize_into.is_some())
    {
        panic!("The 'passthrough' attribute cannot be used with untagged, limit or into");
    }

    if force_prepend_version && allow_prepend_version {
        panic!("The 'allow_prepend_version' attribute cannot be used with 'force_prepend_version', only one should be chosen");
    }

    let version_attributes = VersionAttributes {
        crate_name,
        passthrough,
        platform_serialize_limit,
        untagged,
        unversioned,
        trust: DecodeTrust::Trusted,
        platform_serialize_into,
        platform_version_path,
        allow_prepend_version,
        force_prepend_version,
    };

    match &derive_input.data {
        Data::Struct(data_struct) => {
            version_attributes.check_for_struct();
            derive_platform_serialize_struct(
                cloned_input,
                &derive_input,
                version_attributes,
                data_struct,
                error_type,
                name,
            )
        }
        Data::Enum(data_enum) => {
            version_attributes.check_for_enum();
            derive_platform_serialize_enum(
                cloned_input,
                &derive_input,
                version_attributes,
                data_enum,
                error_type,
                name,
            )
        }
        _ => {
            panic!("can only derive serialize on a struct or an enum")
        }
    }
}

/// Derive Platform deserialization for bytes this node wrote itself.
///
/// Implements `PlatformDeserializableTrusted` (`deserialize_from_bytes_trusted`
/// and the rest of the trait, through its two derived `_with_bytes_len`
/// methods, which report how many bytes the value took)
/// and, for versioned structures, the `...FromVersionedStructureTrusted` twins,
/// all running bincode's ordinary decoder, which reserves each collection from
/// its length prefix. Use the trusted entry points for Drive state read back
/// from GroveDB, wallet storage and locally generated fixtures; never for bytes
/// that arrived from a peer, a client, a proof or a host caller, which go
/// through [`PlatformDeserializeUntrusted`]. A type can derive both.
///
/// This derive also emits the type's `PlatformVersionedDecode` implementation,
/// which the versioned (non-`unversioned`) structures and the SDK mocks rely on.
#[proc_macro_derive(
    PlatformDeserializeTrusted,
    attributes(platform_error_type, platform_serialize)
)]
pub fn derive_platform_deserialize_trusted(input: TokenStream) -> TokenStream {
    derive_platform_deserialize(input, DecodeTrust::Trusted)
}

/// Derive Platform deserialization for bytes from outside this node.
///
/// Implements `PlatformDeserializableUntrusted` (`deserialize_from_bytes_untrusted`
/// and the rest of the trait, through its two derived `_with_bytes_len`
/// methods, which report how many bytes the value took)
/// running bincode's untrusted decoder, so a short input whose length prefix
/// claims a huge collection fails before anything is reserved for it. The type
/// and every field need `DecodeUntrusted`. Existing configured budgets and
/// domain validation still apply; untrusted decoding adds no universal budget.
/// Versioned structures have no untrusted form: `PlatformVersionedDecode` is an
/// ordinary decoder, so this derive requires `platform_serialize(unversioned)`.
#[proc_macro_derive(
    PlatformDeserializeUntrusted,
    attributes(platform_error_type, platform_serialize)
)]
pub fn derive_platform_deserialize_untrusted(input: TokenStream) -> TokenStream {
    derive_platform_deserialize(input, DecodeTrust::Untrusted)
}

fn derive_platform_deserialize(input: TokenStream, trust: DecodeTrust) -> TokenStream {
    let cloned_token_stream_input = input.clone();

    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    // Extract the error type from the attribute.
    let error_type = input
        .attrs
        .iter()
        .find_map(|attr| {
            if attr.path().is_ident("platform_error_type") {
                Some(attr.parse_args::<syn::Path>().unwrap())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            syn::parse_str::<syn::Path>("ProtocolError")
                .expect("Failed to parse default error type")
        });

    let mut passthrough = false;
    let mut unversioned = false;
    let mut platform_serialize_limit = None;
    let mut untagged = false;
    let mut platform_serialize_into = None;
    let mut platform_version_path = None;
    let mut crate_name: Ident = Ident::new("crate", Span::call_site()); // default value is "crate"
    let mut allow_prepend_version = false;
    let mut force_prepend_version = false;

    if let Some(platform_serialize_attr) = input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("platform_serialize"))
    {
        platform_serialize_attr
            .parse_nested_meta(|meta| {
                if meta.path.is_ident("crate_name") {
                    let value = meta.value()?;
                    let crate_name_str: LitStr = value.parse()?;
                    crate_name = syn::parse_str(&crate_name_str.value()).unwrap();
                } else if meta.path.is_ident("passthrough") {
                    passthrough = true;
                } else if meta.path.is_ident("unversioned") {
                    unversioned = true;
                } else if meta.path.is_ident("allow_prepend_version") {
                    allow_prepend_version = true;
                } else if meta.path.is_ident("force_prepend_version") {
                    force_prepend_version = true;
                } else if meta.path.is_ident("limit") {
                    let value = meta.value()?;
                    let parsed_limit: LitInt = value.parse()?;
                    platform_serialize_limit = Some(
                        parsed_limit
                            .base10_parse::<usize>()
                            .expect("Expected a number for 'limit'"),
                    );
                } else if meta.path.is_ident("untagged") {
                    untagged = true;
                } else if meta.path.is_ident("into") {
                    let value = meta.value()?;
                    let parsed_into: LitStr = value.parse()?;
                    platform_serialize_into = Some(
                        parsed_into
                            .parse::<syn::Path>()
                            .expect("Expected a valid path for 'into'"),
                    );
                } else if meta.path.is_ident("platform_version_path") {
                    let value = meta.value()?;
                    platform_version_path = Some(value.parse()?);
                } else {
                    return Err(meta.error(
                        format!("unsupported parameter {:?}", meta.path.get_ident()).as_str(),
                    ));
                }
                Ok(())
            })
            .expect("expected to parse nested meta");
    }

    if passthrough
        && (platform_serialize_limit.is_some() || untagged || platform_serialize_into.is_some())
    {
        panic!("The 'passthrough' attribute cannot be used with untagged, limit or into");
    }

    if force_prepend_version && allow_prepend_version {
        panic!("The 'allow_prepend_version' attribute cannot be used with 'force_prepend_version', only one should be chosen");
    }

    let version_attributes = VersionAttributes {
        crate_name,
        passthrough,
        platform_serialize_limit,
        untagged,
        unversioned,
        trust,
        platform_serialize_into,
        platform_version_path,
        allow_prepend_version,
        force_prepend_version,
    };

    match &input.data {
        Data::Struct(data_struct) => {
            version_attributes.check_for_struct();
            derive_platform_deserialize_struct(
                cloned_token_stream_input,
                &input,
                version_attributes,
                data_struct,
                error_type,
                name,
            )
        }
        Data::Enum(data_enum) => {
            version_attributes.check_for_enum();
            derive_platform_deserialize_enum(
                cloned_token_stream_input,
                &input,
                version_attributes,
                data_enum,
                error_type,
                name,
            )
        }
        _ => {
            panic!("can only derive serialize on a struct or an enum")
        }
    }
}

/// Derives `Signable` for a struct or an enum: `signable_bytes` encodes the value without the
/// fields marked `#[platform_signable(exclude_from_sig_hash)]`, through a generated
/// `{Name}Signable<'a>` type holding the other fields.
///
/// The generated type also decodes. It implements `bincode::DecodeUntrusted<()>`, which reads
/// a struct's fields, owned, in the order they are encoded, and an enum's variant index, as
/// the varint its derived `bincode::Encode` writes, then the variant. It implements the marker
/// trait `crate::serialization::SignableContent`, whose decoder accepts only the one encoding
/// of a value. A field marked `#[platform_signable(decode_as = "Type")]` is decoded as `Type`
/// and converted into the field's type with `From`; how it is encoded does not change.
#[proc_macro_derive(PlatformSignable, attributes(platform_error_type, platform_signable))]
pub fn derive_platform_signable(input: TokenStream) -> TokenStream {
    derive_content(parse_macro_input!(input as DeriveInput), false)
}

/// A second projection that inherits the signable exclusions and conversions.
/// On fields, `#[platform_split(witness)]` omits a field and
/// `#[platform_split(into = "Vec<ItemSplitContent>")]` projects each item.
/// On variants, `#[platform_split]` delegates to another split enum and
/// `#[platform_split(fields)]` wraps a split struct. An unmarked variant
/// keeps its signable encoding and decoder.
/// For types encoded directly inside another value, use `#[platform_split(nested)]`
/// on a field (including an Option or Box) and `#[platform_split(embedded)]` on
/// an enum. Embedded variants recurse unless marked `whole` (ordinary bincode)
/// or `legacy_only` (refused in both directions).
#[proc_macro_derive(PlatformSplitContent, attributes(platform_split))]
pub fn derive_platform_split_content(input: TokenStream) -> TokenStream {
    let mut input = parse_macro_input!(input as DeriveInput);
    if let Some(attr) = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("platform_split"))
    {
        if !attr.parse_args::<Ident>().is_ok_and(|id| id == "embedded") {
            return syn::Error::new_spanned(attr, "expected embedded")
                .to_compile_error()
                .into();
        }
        return split::embedded_enum(&input)
            .unwrap_or_else(|e| e.into_compile_error())
            .into();
    }
    if let Err(error) = prepare_split_content(&mut input) {
        return error.to_compile_error().into();
    }
    derive_content(input, true)
}

// Translate only the split derive's own copy of the fields. The legacy derive
// never sees a changed exclusion, conversion or decoding type.
fn prepare_split_content(input: &mut DeriveInput) -> syn::Result<()> {
    match &mut input.data {
        Data::Struct(data) => {
            for field in &mut data.fields {
                for attr in field
                    .attrs
                    .iter_mut()
                    .filter(|a| a.path().is_ident("platform_split"))
                {
                    *attr = match attr.parse_args::<Meta>()? {
                        Meta::Path(path) if path.is_ident("nested") => continue,
                        Meta::Path(path) if path.is_ident("witness") => {
                            syn::parse_quote!(#[platform_signable(exclude_from_sig_hash)])
                        }
                        Meta::NameValue(item) if item.path.is_ident("into") => {
                            let Expr::Lit(syn::ExprLit {
                                lit: Lit::Str(value),
                                ..
                            }) = &item.value
                            else {
                                return Err(syn::Error::new_spanned(
                                    item,
                                    "expected a vector type string",
                                ));
                            };
                            let ty = value.parse::<syn::TypePath>()?;
                            if !ty.path.segments.first().is_some_and(|s| s.ident == "Vec") {
                                return Err(syn::Error::new_spanned(value, "expected Vec<...>"));
                            }
                            syn::parse_quote!(#[platform_signable(#item)])
                        }
                        _ => {
                            return Err(syn::Error::new_spanned(
                                attr,
                                "expected witness, nested or into",
                            ))
                        }
                    };
                }
            }
        }
        Data::Enum(data) => {
            for variant in &data.variants {
                for attr in variant
                    .attrs
                    .iter()
                    .filter(|a| a.path().is_ident("platform_split"))
                {
                    if !matches!(attr.meta, Meta::Path(_))
                        && !attr.parse_args::<Path>()?.is_ident("fields")
                    {
                        return Err(syn::Error::new_spanned(
                            attr,
                            "expected platform_split or platform_split(fields)",
                        ));
                    }
                }
            }
        }
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "a union cannot be split content",
            ))
        }
    }
    Ok(())
}

fn derive_content(input: DeriveInput, split: bool) -> TokenStream {
    let name = &input.ident;
    let intermediate_name = if split {
        format_ident!("{}SplitContent", name)
    } else {
        format_ident!("{}Signable", name)
    };
    let visibility = if split {
        quote!(pub(crate))
    } else {
        quote!(pub)
    };

    let error_type = input
        .attrs
        .iter()
        .find_map(|attr| {
            if attr.path().is_ident("platform_error_type") {
                Some(attr.parse_args::<syn::Path>().unwrap())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            syn::parse_str::<syn::Path>("ProtocolError")
                .expect("Failed to parse default error type")
        });

    let mut derive_into = false;
    let mut derive_bincode_with_borrowed_vec = false;

    if let Some(platform_serialize_attr) = input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("platform_signable"))
    {
        platform_serialize_attr
            .parse_nested_meta(|meta| {
                if meta.path.is_ident("derive_into") {
                    derive_into = true;
                } else if meta.path.is_ident("derive_bincode_with_borrowed_vec") {
                    derive_bincode_with_borrowed_vec = true;
                }
                Ok(())
            })
            .expect("expected to parse nested meta");
    }

    let expanded = match &input.data {
        Data::Struct(data) => {
            let fields = &data.fields;

            let (excluded_fields, filtered_fields): (Vec<_>, Vec<_>) =
                fields.iter().partition(|field| {
                    field.attrs.iter().any(|attr| {
                        if attr.path().is_ident("platform_signable") {
                            let meta: Meta = attr.parse_args().expect("Unable to parse attribute");
                            meta.path().is_ident("exclude_from_sig_hash")
                        } else {
                            false
                        }
                    })
                });

            let mut intermediate_fields = Vec::new();
            let mut field_conversions = Vec::new();
            let mut field_mapping = Vec::new();
            let mut field_decoders = Vec::new();
            // Excluded fields are supplied by the declaration, the witness or the content
            // itself after the signed fields have been moved back into their original type.
            let mut restored_fields: Vec<_> = excluded_fields
                .iter()
                .map(|field| {
                    let ident = &field.ident;
                    // Fixed-size signatures have no Default implementation for every length.
                    if split && matches!(field.ty, syn::Type::Array(_)) {
                        quote! { #ident: std::array::from_fn(|_| Default::default()) }
                    } else {
                        quote! { #ident: Default::default() }
                    }
                })
                .collect();

            for field in fields {
                refuse_unknown_field_keys(field);
            }

            for field in &filtered_fields {
                let ident = &field.ident;
                let ty = &field.ty;
                let decode_as = decode_as_type(field);
                if split
                    && field
                        .attrs
                        .iter()
                        .any(|a| a.path().is_ident("platform_split"))
                {
                    let Some(id) = ident else {
                        return syn::Error::new_spanned(field, "expected a named field")
                            .to_compile_error()
                            .into();
                    };
                    let (projected, borrow, restore) = match split::nested_field(ty, id) {
                        Ok(parts) => parts,
                        Err(e) => return e.to_compile_error().into(),
                    };
                    intermediate_fields.push(quote!(#id: #projected));
                    field_decoders
                        .push(quote!(#id: bincode::DecodeUntrusted::decode_untrusted(decoder)?));
                    field_conversions.push(quote!(#id: #borrow));
                    field_mapping.push(quote!(self.#id.encode(encoder)?;));
                    restored_fields.push(quote!(#id: #restore));
                    continue;
                }

                let conversion = field.attrs.iter().find_map(|attr| {
                    if attr.path().is_ident("platform_signable") {
                        let meta: Meta = attr
                            .parse_args()
                            .expect("Failed to parse 'platform_signable' attribute arguments");
                        match meta {
                            Meta::Path(_) => None,
                            Meta::List(meta_list) => meta_list
                                .tokens
                                .into_iter()
                                .filter_map(|token| {
                                    if let proc_macro2::TokenTree::Group(group) = token {
                                        Some(group.stream())
                                    } else {
                                        None
                                    }
                                })
                                .find_map(|stream| {
                                    let mut iter = stream.into_iter();
                                    if let Some(proc_macro2::TokenTree::Ident(ident)) = iter.next() {
                                        if ident == "into" {
                                            if let Some(proc_macro2::TokenTree::Literal(lit)) = iter.next()
                                            {
                                                let lit_str =
                                                    syn::LitStr::new(&lit.to_string(), lit.span());
                                                Some(
                                                    lit_str
                                                        .parse::<syn::Type>()
                                                        .expect("Failed to parse type"),
                                                )
                                            } else {
                                                panic!("Expected a string literal for 'into' attribute");
                                            }
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                }),
                            Meta::NameValue(name_value) => {
                                if name_value.path.is_ident("into") {
                                    if let Expr::Lit(lit) = name_value.value {
                                        if let Lit::Str(lit_str) = lit.lit {
                                            Some(
                                                lit_str.parse::<syn::Type>().expect("Failed to parse type"),
                                            )
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                        }
                    } else {
                        None
                    }
                });

                let mut restored = quote! { self.#ident.into_owned() };
                if let Some(into_ty) = conversion {
                    if let syn::Type::Path(type_path) = &into_ty {
                        if let Some(segment) = type_path.path.segments.first() {
                            if segment.ident == "Vec" {
                                // The field is decoded as the vector of its signable items, so a
                                // `decode_as` would not be read.
                                if decode_as.is_some() {
                                    panic!(
                                        "#[platform_signable(decode_as = ...)] cannot be combined \
                                         with into = \"Vec<..>\" on field `{}`",
                                        quote! { #ident }
                                    );
                                }
                                if let syn::PathArguments::AngleBracketed(angle_bracketed) =
                                    &segment.arguments
                                {
                                    let inner_ty = angle_bracketed.args.first().unwrap();
                                    restored = quote! { self.#ident.into_iter().map(|item| item.into_unsigned_fields()).collect() };
                                    intermediate_fields.push(quote! { #ident: Vec<#inner_ty<'a>> });
                                    field_decoders.push(quote! {
                                        #ident: <Vec<#inner_ty<'a>> as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)?
                                    });
                                    field_conversions.push(quote! { #ident: original.#ident.iter().map(|x| x.into()).collect() });
                                    let ident = field.ident.as_ref().expect("Expected named field");
                                    field_mapping.push(quote! {
                                    (self.#ident.len() as u64).encode(encoder)?;
                                    for item in self.#ident.iter() {
                                        item.encode(encoder) ? ;
                                    } });
                                } else {
                                    panic!("Expected a type inside the vector");
                                }
                            } else {
                                intermediate_fields
                                    .push(quote! { #ident: std::borrow::Cow<'a, #ty> });
                                field_decoders.push(cow_decoder(ident, ty, decode_as.as_ref()));
                                field_conversions.push(quote! { #ident: std::borrow::Cow::<'a, #into_ty>::from(&original.#ident).into() });
                                let ident = field.ident.as_ref().expect("Expected named field");
                                field_mapping.push(quote! { self.#ident.encode(encoder)?; });
                            }
                        } else {
                            intermediate_fields.push(quote! { #ident: std::borrow::Cow<'a, #ty> });
                            field_decoders.push(cow_decoder(ident, ty, decode_as.as_ref()));
                            field_conversions.push(
                                quote! { #ident: std::borrow::Cow::Borrowed(&original.#ident) },
                            );
                            let ident = field.ident.as_ref().expect("Expected named field");
                            field_mapping.push(quote! { self.#ident.encode(encoder)?; });
                        }
                    } else {
                        intermediate_fields.push(quote! { #ident: std::borrow::Cow<'a, #ty> });
                        field_decoders.push(cow_decoder(ident, ty, decode_as.as_ref()));
                        field_conversions
                            .push(quote! { #ident: std::borrow::Cow::Borrowed(&original.#ident) });
                        let ident = field.ident.as_ref().expect("Expected named field");
                        field_mapping.push(quote! { self.#ident.encode(encoder)?; });
                    }
                } else {
                    intermediate_fields.push(quote! { #ident: std::borrow::Cow<'a, #ty> });
                    field_decoders.push(cow_decoder(ident, ty, decode_as.as_ref()));
                    field_conversions
                        .push(quote! { #ident: std::borrow::Cow::Borrowed(&original.#ident) });
                    let ident = field.ident.as_ref().expect("Expected named field");
                    field_mapping.push(quote! { self.#ident.encode(encoder)?; });
                }
                restored_fields.push(quote! { #ident: #restored });
            }

            let generics = &input.generics;
            let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

            let (auto_derive_bincode, manually_derive_bincode) = if derive_bincode_with_borrowed_vec
            {
                (
                    quote! {},
                    quote! {
                                            impl #impl_generics <'a> bincode::Encode for #intermediate_name<'a> #ty_generics #where_clause {
                            fn encode<E>(&self, encoder: &mut E) -> Result<(), bincode::error::EncodeError>
                            where
                            E: bincode::enc::Encoder,
                            {

                            #(#field_mapping)*
                            Ok(())
                        }
                    }
                            },
                )
            } else {
                (quote! {bincode::Encode}, quote! {})
            };

            let signable_impl = (!split).then(|| quote! {
                impl #impl_generics crate::serialization::Signable for #name #ty_generics #where_clause {
                    fn signable_bytes(&self) -> Result<Vec<u8>, #error_type> {
                        let config = platform_serialization::PLATFORM_BINCODE_CONFIG;

                        let intermediate : #intermediate_name = self.into();

                        bincode::encode_to_vec(intermediate, config).map_err(|e| {
                            #error_type::PlatformSerializationError(format!("unable to serialize to produce sig hash {}: {}", stringify!(#name), e))
                        })
                    }
                }
            });

            quote! {
                #[derive(Debug, Clone, #auto_derive_bincode)]
                #visibility struct #intermediate_name<'a> #impl_generics {
                    #( #intermediate_fields, )*
                }

                impl #impl_generics <'a> From<&'a #name #ty_generics> for #intermediate_name<'a> #ty_generics #where_clause {
                    fn from(original: &'a #name #ty_generics) -> Self {
                        #intermediate_name {
                            #( #field_conversions, )*
                        }
                    }
                }

                impl<'a> #intermediate_name<'a> {
                    /// Excluded fields start at `Default::default()`. Callers must restore or
                    /// derive signatures, signing key IDs and identity IDs before use as a complete value.
                    pub(crate) fn into_unsigned_fields(self) -> #name {
                        #name { #( #restored_fields, )* }
                    }
                }

                #manually_derive_bincode

                #signable_impl

                // Reads the fields back in the order they are encoded in, each with its own
                // untrusted decoder, owning what it reads.
                impl<'a> bincode::DecodeUntrusted<()> for #intermediate_name<'a> {
                    fn decode_untrusted<__D: bincode::de::UntrustedDecoder<Context = ()>>(
                        decoder: &mut __D,
                    ) -> Result<Self, bincode::error::DecodeError> {
                        Ok(#intermediate_name {
                            #( #field_decoders, )*
                        })
                    }
                }

                impl<'a> crate::serialization::SignableContent for #intermediate_name<'a> {}
            }
        }
        Data::Enum(data) => {
            let nested_split = |variant: &syn::Variant| {
                split
                    && variant
                        .attrs
                        .iter()
                        .any(|attr| attr.path().is_ident("platform_split"))
            };
            let inner_name = |variant: &syn::Variant, ident: &Ident| {
                if nested_split(variant) {
                    format_ident!("{}SplitContent", ident)
                } else {
                    format_ident!("{}Signable", ident)
                }
            };
            let transformed_variants = data
                .variants
                .iter()
                .map(|variant| {
                    let variant_ident = &variant.ident;
                    match &variant.fields {
                        syn::Fields::Unnamed(fields) => {
                            let transformed_fields: Vec<_> = fields
                                .unnamed
                                .iter()
                                .map(|field| {
                                    if let syn::Type::Path(type_path) = &field.ty {
                                        let last_segment = type_path.path.segments.last().unwrap();
                                        let new_ident = inner_name(variant, &last_segment.ident);
                                        quote! { #new_ident<'a> }
                                    } else {
                                        panic!("Unsupported field type in enum variant");
                                    }
                                })
                                .collect::<Vec<_>>();

                            quote! {
                                #variant_ident( #( #transformed_fields ),* )
                            }
                        }
                        _ => panic!("Only tuple-style enum variants are supported"),
                    }
                })
                .collect::<Vec<_>>();

            let variants = &data.variants;

            let variant_count = u32::try_from(variants.len())
                .expect("PlatformSignable enums have fewer than 2^32 variants");
            if variant_count == 0 {
                panic!("PlatformSignable cannot be derived for an enum without variants");
            }
            let max_variant_index = variant_count - 1;

            let restored_variants = variants.iter().map(|variant| {
                let ident = &variant.ident;
                quote! { Self::#ident(inner) => #name::#ident(inner.into_unsigned_fields()) }
            });
            let variant_decoders = variants.iter().enumerate().map(|(i, variant)| {
                let variant_ident = &variant.ident;
                let index = u32::try_from(i).expect("variant index fits in u32");
                let field_ty = match &variant.fields {
                    syn::Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                        &fields.unnamed[0].ty
                    }
                    _ => panic!("Each enum variant must contain exactly one tuple field"),
                };
                let signable_ty = match field_ty {
                    syn::Type::Path(type_path) => {
                        let last_segment = type_path
                            .path
                            .segments
                            .last()
                            .expect("a type path has a last segment");
                        inner_name(variant, &last_segment.ident)
                    }
                    _ => panic!("Unsupported field type in enum variant"),
                };
                quote! {
                    #index => Ok(#intermediate_name::#variant_ident(
                        <#signable_ty<'a> as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)?,
                    ))
                }
            });

            let variant_arms = variants.iter().enumerate().map(|(i, variant)| {
                let variant_ident = &variant.ident;
                let variant_fields = match &variant.fields {
                    syn::Fields::Unnamed(fields) => fields.unnamed.iter().collect::<Vec<_>>(),
                    _ => panic!("Only tuple-style enum variants are supported"),
                };

                if variant_fields.len() != 1 {
                    panic!("Each enum variant must contain exactly one field");
                }

                let encode_inner = if !nested_split(variant) {
                    quote! { inner.signable_bytes()? }
                } else if variant.attrs.iter().any(|attr| attr.path().is_ident("platform_split") && matches!(attr.meta, Meta::Path(_))) {
                    quote! { inner.split_content_bytes()? }
                } else {
                    return quote! {
                        #name::#variant_ident(inner) => crate::serialization::SignableContent::signable_content_bytes(
                            &#intermediate_name::#variant_ident(inner.into())
                        )?
                    };
                };
                quote! {
                    #name::#variant_ident(ref inner) => {
                        let mut buf = bincode::encode_to_vec(&(#i as u16), config)
                            .map_err(|e| #error_type::PlatformSerializationError(e.to_string()))?;
                        let inner_signable_bytes = #encode_inner;
                        buf.extend(inner_signable_bytes);
                        buf
                    }
                }
            });

            let generics = &input.generics;
            let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

            let derive_into_clause = if derive_into {
                let variant_into = variants.iter().map(|variant| {
                    let variant_ident = &variant.ident;
                    let variant_fields = match &variant.fields {
                        syn::Fields::Unnamed(fields) => fields.unnamed.iter().collect::<Vec<_>>(),
                        _ => panic!("Only tuple-style enum variants are supported"),
                    };

                    if variant_fields.len() != 1 {
                        panic!("Each enum variant must contain exactly one field");
                    }

                    let intermediate_ident = syn::Ident::new(
                        &format!("{}{}Signable", name, variant_ident),
                        variant_ident.span(),
                    );

                    quote! {
                        #name::#variant_ident(inner) => {
                            let signable  : #intermediate_ident = inner.into();
                            signable.into()
                        }
                    }
                });
                quote! {
                                    impl #impl_generics <'a> From<&'a #name #ty_generics> for #intermediate_name<'a> #ty_generics #where_clause {
                    fn from(original: &'a #name #ty_generics) -> Self {
                        match original {
                            #( #variant_into, )*
                        }
                    }
                }
                }
            } else {
                quote! {}
            };

            let (implementation, method) = if split {
                (
                    quote! { impl #name },
                    quote! { pub(crate) fn split_content_bytes },
                )
            } else {
                (
                    quote! { impl #impl_generics crate::serialization::Signable for #name #ty_generics #where_clause },
                    quote! { fn signable_bytes },
                )
            };
            quote! {
                #[derive(Debug, Clone, bincode::Encode, derive_more::From)]
                #visibility enum #intermediate_name<'a> #impl_generics {
                    #( #transformed_variants, )*
                }

                impl<'a> #intermediate_name<'a> {
                    /// Excluded fields start at `Default::default()`. Callers must restore or
                    /// derive signatures, signing key IDs and identity IDs before use as a complete value.
                    pub(crate) fn into_unsigned_fields(self) -> #name {
                        match self { #( #restored_variants, )* }
                    }
                }

                #derive_into_clause

                #implementation {
                    #method(&self) -> Result<Vec<u8>, #error_type> {
                        let config = platform_serialization::PLATFORM_BINCODE_CONFIG;

                        let signable_bytes = match self {
                            #( #variant_arms, )*
                        };

                        Ok(signable_bytes)
                    }
                }

                // Reads the variant index as the derived `bincode::Encode` writes it, then the
                // variant's content with its own untrusted decoder.
                impl<'a> bincode::DecodeUntrusted<()> for #intermediate_name<'a> {
                    fn decode_untrusted<__D: bincode::de::UntrustedDecoder<Context = ()>>(
                        decoder: &mut __D,
                    ) -> Result<Self, bincode::error::DecodeError> {
                        let variant_index =
                            <u32 as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)?;
                        match variant_index {
                            #( #variant_decoders, )*
                            found => Err(bincode::error::DecodeError::UnexpectedVariant {
                                type_name: stringify!(#intermediate_name),
                                allowed: &bincode::error::AllowedEnumVariants::Range {
                                    min: 0,
                                    max: #max_variant_index,
                                },
                                found,
                            }),
                        }
                    }
                }

                impl<'a> crate::serialization::SignableContent for #intermediate_name<'a> {}
            }
        }
        Data::Union(_) => panic!("PlatformSignable cannot be derived for unions"),
    };

    // eprintln!("Signable variant: {}", &expanded);

    TokenStream::from(expanded)
}

/// The initializer of a `Cow<'a, T>` field of a generated signable type: `T` read with its own
/// untrusted decoder and owned. With `decode_as`, the field is read as that type instead and
/// converted into `T` with `From`, so a field can be held to what a transition may carry
/// (a narrower decoder) while it is still encoded as `T`.
fn cow_decoder(
    ident: &Option<Ident>,
    ty: &syn::Type,
    decode_as: Option<&syn::Type>,
) -> proc_macro2::TokenStream {
    match decode_as {
        Some(decode_as) => quote! {
            #ident: std::borrow::Cow::Owned(<#ty>::from(
                <#decode_as as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)?
            ))
        },
        None => quote! {
            #ident: std::borrow::Cow::Owned(
                <#ty as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)?
            )
        },
    }
}

/// Refuses a key of a field's `#[platform_signable(...)]` attribute that this derive does not
/// read, so a misspelt key fails to compile instead of being ignored: `exclude_from_sig_hash`
/// decides what a signature covers and `decode_as` narrows what untrusted bytes may decode to.
fn refuse_unknown_field_keys(field: &syn::Field) {
    for attr in field
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("platform_signable"))
    {
        let meta: Meta = attr
            .parse_args()
            .expect("Failed to parse 'platform_signable' attribute arguments");
        let unknown = match &meta {
            Meta::Path(path) => (!path.is_ident("exclude_from_sig_hash")).then_some(path),
            Meta::NameValue(name_value) => (!name_value.path.is_ident("into")
                && !name_value.path.is_ident("decode_as"))
            .then_some(&name_value.path),
            Meta::List(_) => None,
        };
        if let Some(path) = unknown {
            panic!(
                "unknown key `{}` in #[platform_signable(...)] on field `{}`",
                quote! { #path },
                field
                    .ident
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string)
            );
        }
    }
}

/// The type of a field's `#[platform_signable(decode_as = "Type")]` attribute, if it has one.
/// It changes only how the generated signable type decodes the field, never how it encodes it.
fn decode_as_type(field: &syn::Field) -> Option<syn::Type> {
    field.attrs.iter().find_map(|attr| {
        if !attr.path().is_ident("platform_signable") {
            return None;
        }
        match attr.parse_args::<Meta>() {
            Ok(Meta::NameValue(name_value)) if name_value.path.is_ident("decode_as") => {
                match name_value.value {
                    Expr::Lit(syn::ExprLit {
                        lit: Lit::Str(lit_str),
                        ..
                    }) => Some(
                        lit_str
                            .parse::<syn::Type>()
                            .expect("Expected a type for 'decode_as'"),
                    ),
                    _ => panic!("Expected a string literal for 'decode_as'"),
                }
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{prepare_split_content, refuse_unknown_field_keys};
    use quote::quote;
    use syn::{parse_quote, Field, FieldsNamed};

    fn field(fields: FieldsNamed) -> Field {
        fields.named.into_iter().next().expect("one field")
    }

    #[test]
    fn should_accept_the_keys_the_derive_reads() {
        refuse_unknown_field_keys(&field(parse_quote!({
            #[platform_signable(exclude_from_sig_hash)]
            signature: Vec<u8>
        })));
        refuse_unknown_field_keys(&field(parse_quote!({
            #[platform_signable(decode_as = "Narrow")]
            value: Wide
        })));
        refuse_unknown_field_keys(&field(parse_quote!({
            #[platform_signable(into = "Vec<KeySignable>")]
            keys: Vec<Key>
        })));
    }

    #[test]
    #[should_panic(expected = "unknown key `decode_az`")]
    fn should_refuse_a_misspelt_decode_as() {
        refuse_unknown_field_keys(&field(parse_quote!({
            #[platform_signable(decode_az = "Narrow")]
            value: Wide
        })));
    }

    #[test]
    #[should_panic(expected = "unknown key `exclude_from_sighash`")]
    fn should_refuse_a_misspelt_exclusion() {
        refuse_unknown_field_keys(&field(parse_quote!({
            #[platform_signable(exclude_from_sighash)]
            signature: Vec<u8>
        })));
    }
    #[test]
    fn should_project_only_the_split_copy_of_the_signable_fields() {
        let original = parse_quote! {
            struct Bundle {
                #[platform_signable(exclude_from_sig_hash)]
                signature: Vec<u8>,
                #[platform_split(into = "Vec<ActionSplitContent>")]
                actions: Vec<Action>,
                #[platform_split(witness)]
                proof: Vec<u8>,
            }
        };
        let mut split: syn::DeriveInput = original;
        prepare_split_content(&mut split).unwrap();
        let expected = quote! {
            struct Bundle {
                #[platform_signable(exclude_from_sig_hash)]
                signature: Vec<u8>,
                #[platform_signable(into = "Vec<ActionSplitContent>")]
                actions: Vec<Action>,
                #[platform_signable(exclude_from_sig_hash)]
                proof: Vec<u8>,
            }
        };
        assert_eq!(quote!(#split).to_string(), expected.to_string());
    }

    #[test]
    fn should_reject_misspelled_split_attributes() {
        for mut input in [
            parse_quote!(
                struct Bundle {
                    #[platform_split(witnes)]
                    proof: Vec<u8>,
                }
            ),
            parse_quote!(
                struct Bundle {
                    #[platform_split(into = "Action")]
                    actions: Vec<Action>,
                }
            ),
            parse_quote!(
                enum Transition {
                    #[platform_split(field)]
                    V0(Fields),
                }
            ),
        ] {
            assert!(prepare_split_content(&mut input).is_err());
        }
    }
}
