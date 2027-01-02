//! `#[derive(ContractType)]`.

use crate::attributes::{default_name, schema_option, take, unique, Field};
use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::{Data, DataEnum, DeriveInput, Error, Fields, FieldsNamed, Ident, Result};

pub fn expand(item: DeriveInput) -> Result<TokenStream> {
    let name = &item.ident;
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "a type with parameters has no single description",
        ));
    }
    match item.data {
        Data::Struct(data) => match data.fields {
            Fields::Named(fields) => object(name, fields),
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                let ty = &fields.unnamed[0].ty;
                Ok(implement(
                    name,
                    quote! { <#ty as ::dash_sdk_contract::value::ContractType>::describe() },
                    quote! { ::dash_sdk_contract::value::ContractType::into_value(self.0) },
                    quote! {
                        <#ty as ::dash_sdk_contract::value::ContractType>::from_value(value)
                            .map(Self)
                    },
                ))
            }
            fields => Err(Error::new_spanned(
                fields,
                "a contract type has named fields, or wraps one other type",
            )),
        },
        Data::Enum(data) => choice(name, data),
        Data::Union(data) => Err(Error::new_spanned(
            data.union_token,
            "a union is not a contract type",
        )),
    }
}

fn object(name: &Ident, fields: FieldsNamed) -> Result<TokenStream> {
    let (mut names, mut described, mut put, mut take_out) = (vec![], vec![], vec![], vec![]);
    for mut field in fields.named {
        let ident = field
            .ident
            .take()
            .ok_or_else(|| Error::new_spanned(&field.ty, "expected a field with a name"))?;
        let attributes = take(&mut field.attrs, "field");
        let options = match attributes.as_slice() {
            [] => Field::default(),
            [attribute] => Field::parse(attribute)?,
            [_, second, ..] => {
                return Err(Error::new_spanned(
                    second,
                    "a field has one `#[field(..)]`, with all of its options",
                ))
            }
        };
        if options.immutable || options.transient {
            return Err(Error::new_spanned(
                &attributes[0],
                "only a property of a document is `immutable` or `transient`",
            ));
        }
        let property = options.name.unwrap_or_else(|| default_name(&ident));
        let mut entries = options.options;
        if let Some(position) = options.position {
            entries.push(schema_option("position", position));
        }
        let ty = &field.ty;
        described.push(quote! {
            ::dash_sdk_contract::declare::ObjectField {
                name: #property.into(),
                ty: <#ty as ::dash_sdk_contract::value::ContractType>::describe(),
                options: ::dash_sdk_contract::macros::vec![#(#entries),*],
            }
        });
        put.push(quote! {
            ::dash_sdk_contract::value::put(&mut properties, #property, self.#ident);
        });
        take_out.push(quote! {
            #ident: ::dash_sdk_contract::value::take(&mut properties, #property)?
        });
        names.push(property);
    }
    unique(names.iter())?;
    let type_name = name.to_string();
    Ok(implement(
        name,
        quote! {
            ::dash_sdk_contract::declare::Type::Object {
                name: #type_name.into(),
                fields: ::dash_sdk_contract::macros::vec![#(#described),*],
            }
        },
        quote! {
            let mut properties = ::dash_sdk_contract::value::Properties::default();
            #(#put)*
            ::dash_sdk_contract::value::Value::Map(properties)
        },
        quote! {
            let mut properties = ::dash_sdk_contract::value::object(value)?;
            ::core::result::Result::Ok(Self { #(#take_out),* })
        },
    ))
}

fn choice(name: &Ident, data: DataEnum) -> Result<TokenStream> {
    let (mut idents, mut names) = (vec![], vec![]);
    for variant in data.variants {
        if !variant.fields.is_empty() {
            return Err(Error::new_spanned(
                variant,
                "a variant of a contract type holds no data. Use a struct with optional fields",
            ));
        }
        names.push(variant.ident.unraw().to_string());
        idents.push(variant.ident);
    }
    let type_name = name.to_string();
    Ok(implement(
        name,
        quote! {
            ::dash_sdk_contract::declare::Type::Choice {
                name: #type_name.into(),
                variants: ::dash_sdk_contract::macros::vec![#(#names.into()),*],
            }
        },
        quote! {
            let name = match self {
                #(Self::#idents => #names),*
            };
            ::dash_sdk_contract::value::Value::Text(name.into())
        },
        quote! {
            let ::dash_sdk_contract::value::Value::Text(name) = value else {
                return ::core::result::Result::Err(
                    ::dash_sdk_contract::error::Error::UNEXPECTED_VALUE,
                );
            };
            match &*name {
                #(#names => ::core::result::Result::Ok(Self::#idents),)*
                _ => ::core::result::Result::Err(
                    ::dash_sdk_contract::error::Error::UNEXPECTED_VALUE,
                ),
            }
        },
    ))
}

fn implement(
    name: &Ident,
    describe: TokenStream,
    into_value: TokenStream,
    from_value: TokenStream,
) -> TokenStream {
    quote! {
        impl ::dash_sdk_contract::value::ContractType for #name {
            fn describe() -> ::dash_sdk_contract::declare::Type {
                #describe
            }

            fn into_value(self) -> ::dash_sdk_contract::value::Value {
                #into_value
            }

            fn from_value(
                value: ::dash_sdk_contract::value::Value,
            ) -> ::dash_sdk_contract::error::Result<Self> {
                #from_value
            }
        }
    }
}
