//! `#[interface]`.

use crate::attributes::{arguments, default_name, take, text, Options};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Error, FnArg, ItemTrait, Pat, Result, ReturnType, TraitItem, TraitItemFn};

pub fn expand(options: TokenStream, item: ItemTrait) -> Result<TokenStream> {
    Options::new("interface").parse(options, |_, _| Ok(false))?;
    let methods = item
        .items
        .into_iter()
        .map(|item| match item {
            TraitItem::Fn(function) => method(function),
            other => Err(Error::new_spanned(other, "an interface only has functions")),
        })
        .collect::<Result<Vec<_>>>()?;
    let (visibility, name, attributes) = (&item.vis, &item.ident, &item.attrs);
    Ok(quote! {
        #(#attributes)*
        #[derive(Clone, Debug, PartialEq)]
        #visibility struct #name(::dash_sdk_contract::calls::Callee);

        impl #name {
            /// Calls a contract and sends along what `callee` says.
            pub fn to(callee: ::dash_sdk_contract::calls::ContractCallee) -> Self {
                Self(callee.into())
            }

            /// Calls the latest version of a contract.
            pub fn contract(id: ::dash_sdk_contract::identifier::ContractId) -> Self {
                Self::to(::dash_sdk_contract::calls::ContractCallee::new(id))
            }

            /// Calls a module of the running version.
            pub fn module(name: &str) -> Self {
                Self(::dash_sdk_contract::calls::Callee::Module(name.into()))
            }

            #(#methods)*
        }
    })
}

fn method(mut item: TraitItemFn) -> Result<TokenStream> {
    let function = item.sig.ident.clone();
    let mut name = default_name(&function);
    for attribute in take(&mut item.attrs, "method") {
        Options::new("method").parse(arguments(&attribute)?, |option, meta| {
            if option == "name" {
                name = text(&meta)?;
            }
            Ok(option == "name")
        })?;
    }
    let (mut names, mut types) = (vec![], vec![]);
    for input in &item.sig.inputs {
        let FnArg::Typed(argument) = input else {
            return Err(Error::new_spanned(
                input,
                "the client is the receiver. List the arguments only, the id of a stored \
                 value first",
            ));
        };
        let Pat::Ident(pattern) = argument.pat.as_ref() else {
            return Err(Error::new_spanned(&argument.pat, "expected a name"));
        };
        names.push(&pattern.ident);
        types.push(&argument.ty);
    }
    let returns = match &item.sig.output {
        ReturnType::Default => quote!(()),
        ReturnType::Type(_, ty) => quote!(#ty),
    };
    let (attributes, context) = (&item.attrs, format_ident!("__context"));
    Ok(quote! {
        #(#attributes)*
        pub fn #function(
            &self,
            #context: &mut ::dash_sdk_contract::context::Context,
            #(#names: #types),*
        ) -> ::dash_sdk_contract::error::Result<#returns> {
            self.0.call(
                #context,
                #name,
                ::dash_sdk_contract::macros::vec![
                    #(::dash_sdk_contract::calls::argument(#names)),*
                ],
            )
        }
    })
}
