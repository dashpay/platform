use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, GenericArgument, Ident, PathArguments, Type};

// Embedded enums have no independent signable representation. Use the source
// order for both directions, including the positions of legacy-only variants.
pub(super) fn embedded_enum(input: &DeriveInput) -> syn::Result<TokenStream> {
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(input, "expected an embedded enum"));
    };
    let name = &input.ident;
    let content = format_ident!("{}SplitContent", name);
    let mut variants = Vec::new();
    let mut project = Vec::new();
    let mut restore = Vec::new();
    let mut encode = Vec::new();
    let mut decode = Vec::new();
    for (i, variant) in data.variants.iter().enumerate() {
        let tag = i as u32;
        let id = &variant.ident;
        let Fields::Unnamed(fields) = &variant.fields else {
            return Err(syn::Error::new_spanned(variant, "expected a tuple variant"));
        };
        if fields.unnamed.len() != 1 {
            return Err(syn::Error::new_spanned(variant, "expected one field"));
        }
        let ty = &fields.unnamed[0].ty;
        let mut attrs = variant
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("platform_split"));
        if let Some(attr) = attrs.next() {
            let mode = attr.parse_args::<Ident>()?;
            if attrs.next().is_some() || (mode != "whole" && mode != "legacy_only") {
                return Err(syn::Error::new_spanned(
                    attr,
                    "expected whole or legacy_only",
                ));
            }
            variants.push(quote!(#id(std::borrow::Cow<'a, #ty>)));
            project.push(quote!(#name::#id(v) => Self::#id(std::borrow::Cow::Borrowed(v))));
            restore.push(quote!(Self::#id(v) => #name::#id(v.into_owned())));
            if mode == "legacy_only" {
                let error = quote!(concat!(
                    stringify!(#name),
                    "::",
                    stringify!(#id),
                    " is legacy-only"
                ));
                encode
                    .push(quote!(Self::#id(_) => Err(bincode::error::EncodeError::Other(#error))));
                decode.push(quote!(#tag => Err(bincode::error::DecodeError::Other(#error))));
                continue;
            }
        } else {
            let inner = projected_name(ty)?;
            variants.push(quote!(#id(#inner<'a>)));
            project.push(quote!(#name::#id(v) => Self::#id(v.into())));
            restore.push(quote!(Self::#id(v) => #name::#id(v.into_unsigned_fields())));
        }
        encode.push(quote!(Self::#id(v) => {
            bincode::Encode::encode(&#tag, encoder)?;
            bincode::Encode::encode(v, encoder)
        }));
        decode.push(
            quote!(#tag => Ok(Self::#id(bincode::DecodeUntrusted::decode_untrusted(decoder)?))),
        );
    }
    Ok(quote! {
        #[derive(Debug, Clone)]
        pub(crate) enum #content<'a> { #(#variants,)* }

        impl<'a> From<&'a #name> for #content<'a> {
            fn from(value: &'a #name) -> Self {
                match value { #(#project,)* }
            }
        }
        impl #content<'_> {
            pub(crate) fn into_unsigned_fields(self) -> #name {
                match self { #(#restore,)* }
            }
        }
        impl bincode::Encode for #content<'_> {
            fn encode<E: bincode::enc::Encoder>(&self, encoder: &mut E)
                -> Result<(), bincode::error::EncodeError>
            {
                match self { #(#encode,)* }
            }
        }
        impl bincode::DecodeUntrusted<()> for #content<'_> {
            fn decode_untrusted<D: bincode::de::UntrustedDecoder<Context = ()>>(decoder: &mut D)
                -> Result<Self, bincode::error::DecodeError>
            {
                match <u32 as bincode::DecodeUntrusted<()>>::decode_untrusted(decoder)? {
                    #(#decode,)*
                    _ => Err(bincode::error::DecodeError::Other(concat!("unknown ", stringify!(#name), " variant"))),
                }
            }
        }
        impl crate::serialization::SignableContent for #content<'_> {}
    })
}

fn projected_name(ty: &Type) -> syn::Result<Ident> {
    if let Type::Path(path) = ty {
        if let Some(id) = path.path.get_ident() {
            return Ok(format_ident!("{}SplitContent", id));
        }
    }
    Err(syn::Error::new_spanned(ty, "expected a split type name"))
}

// The wrapper retains its bincode representation. Only its payload changes.
pub(super) fn nested_field(
    ty: &Type,
    id: &Ident,
) -> syn::Result<(TokenStream, TokenStream, TokenStream)> {
    let segment = match ty {
        Type::Path(path) => path.path.segments.last(),
        _ => None,
    };
    if let Some(segment) = segment {
        if let PathArguments::AngleBracketed(args) = &segment.arguments {
            let Some(GenericArgument::Type(inner)) = args.args.first() else {
                return Err(syn::Error::new_spanned(ty, "expected a wrapped type"));
            };
            let inner = projected_name(inner)?;
            if segment.ident == "Option" {
                return Ok((
                    quote!(Option<#inner<'a>>),
                    quote!(original.#id.as_ref().map(Into::into)),
                    quote!(self.#id.map(|v| v.into_unsigned_fields())),
                ));
            }
            if segment.ident == "Box" {
                return Ok((
                    quote!(Box<#inner<'a>>),
                    quote!(Box::new(original.#id.as_ref().into())),
                    quote!(Box::new(self.#id.into_unsigned_fields())),
                ));
            }
        }
    }
    let inner = projected_name(ty)?;
    Ok((
        quote!(#inner<'a>),
        quote!((&original.#id).into()),
        quote!(self.#id.into_unsigned_fields()),
    ))
}

#[cfg(test)]
mod tests {
    use super::{embedded_enum, nested_field};
    use syn::parse_quote;

    #[test]
    fn should_reject_unknown_or_duplicate_variant_modes() {
        for input in [
            parse_quote!(
                enum T {
                    #[platform_split(legcy_only)]
                    V0(Fields),
                }
            ),
            parse_quote!(
                enum T {
                    #[platform_split(whole)]
                    #[platform_split(legacy_only)]
                    V0(Fields),
                }
            ),
            parse_quote!(
                enum T {
                    V0(Fields, Fields),
                }
            ),
        ] {
            assert!(embedded_enum(&input).is_err());
        }
    }

    #[test]
    fn should_project_only_supported_nested_fields() {
        let id = parse_quote!(payment);
        for ty in [
            parse_quote!(Payment),
            parse_quote!(Option<Payment>),
            parse_quote!(Box<Payment>),
        ] {
            assert!(nested_field(&ty, &id).is_ok());
        }
        assert!(nested_field(&parse_quote!(Result<Payment, Error>), &id).is_err());
    }
}
