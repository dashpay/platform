//! `#[predicate]`.

use crate::attributes::{
    declaration, default_name, expression, identifier, text, type_argument, Options,
};
use crate::entry::is_context;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Error, FnArg, ItemFn, Result, Type};

const SHAPE: &str = "a predicate is a `fn(&Context, &Write<T>) -> Result<()>`";

pub fn expand(options: TokenStream, item: ItemFn) -> Result<TokenStream> {
    let function = &item.sig.ident;
    let mut name = default_name(function);
    let (mut actions, mut max_units) = (vec![], None);
    Options::new("predicate").parse(options, |option, meta| {
        match option {
            "name" => name = text(&meta)?,
            "max_units" => max_units = Some(expression(&meta)?),
            "actions" => {
                let list;
                syn::parenthesized!(list in meta.input);
                actions = self::actions(list.parse()?)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    let (Some(max_units), false) = (max_units, actions.is_empty()) else {
        return Err(Error::new_spanned(
            &item.sig,
            "`#[predicate]` needs `actions(..)` and `max_units`",
        ));
    };
    let guarded = guarded(&item)?;

    let export = name.value();
    let exported = format_ident!("__predicate_{}", identifier(&export));
    let describe = declaration(
        &export,
        "predicate",
        quote! {
            Predicate(::dash_sdk_contract::declare::PredicateSpec {
                export: #export.into(),
                collection: <#guarded as ::dash_sdk_contract::documents::Persistent>::COLLECTION
                    .into(),
                actions: ::dash_sdk_contract::macros::vec![
                    #(::dash_sdk_contract::predicate::DocumentAction::#actions),*
                ],
                max_units: #max_units,
            })
        },
    );
    Ok(quote! {
        // Nothing but the export needs it.
        #[allow(dead_code)]
        #item

        ::dash_sdk_contract::__export! {
            run {
                #[allow(non_snake_case)]
                #[export_name = #export]
                extern "C" fn #exported(length: usize) {
                    // SAFETY: the host announces the length of what it holds for this export,
                    // and nothing was asked of it yet.
                    let incoming = unsafe {
                        ::dash_sdk_contract::entry::Incoming::announced(length)
                    };
                    ::dash_sdk_contract::predicate::run::<#guarded>(incoming, |ctx, write| {
                        #function(ctx, write).map_err(::core::convert::Into::into)
                    })
                }
            }
            describe { #describe }
        }
    })
}

fn actions(options: TokenStream) -> Result<Vec<syn::Ident>> {
    let mut actions = vec![];
    Options::new("predicate(actions(..))").parse(options, |option, _| {
        actions.push(match option {
            "create" => format_ident!("Create"),
            "replace" => format_ident!("Replace"),
            "delete" => format_ident!("Delete"),
            "transfer" => format_ident!("Transfer"),
            "update_price" => format_ident!("UpdatePrice"),
            "purchase" => format_ident!("Purchase"),
            _ => return Ok(false),
        });
        Ok(true)
    })?;
    Ok(actions)
}

/// The type whose writes the function decides on: the `T` of its `&Write<T>`.
fn guarded(item: &ItemFn) -> Result<&Type> {
    let wrong = || Error::new_spanned(&item.sig, SHAPE);
    let parameters: Vec<&Type> = item
        .sig
        .inputs
        .iter()
        .filter_map(|input| match input {
            FnArg::Typed(argument) => match argument.ty.as_ref() {
                Type::Reference(reference) if reference.mutability.is_none() => {
                    Some(reference.elem.as_ref())
                }
                _ => None,
            },
            FnArg::Receiver(_) => None,
        })
        .collect();
    let [context, Type::Path(write)] = parameters.as_slice() else {
        return Err(wrong());
    };
    if !is_context(context) || item.sig.inputs.len() != 2 {
        return Err(wrong());
    }
    let write = write.path.segments.last();
    write.and_then(type_argument).ok_or_else(wrong)
}
