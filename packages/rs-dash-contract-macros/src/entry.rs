//! `#[entry]`.

use crate::attributes::{declaration, default_name, expression, flag, identifier, text, Options};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::{Error, FnArg, ImplItemFn, LitStr, Pat, Result, ReturnType, Signature, Type};

pub fn expand(options: TokenStream, item: ImplItemFn) -> Result<TokenStream> {
    let Entry { name, method } = parse(options, &item)?;
    let shape = Shape::of(&item.sig)?;
    let returns = match &item.sig.output {
        ReturnType::Type(_, ty) => ty.as_ref(),
        ReturnType::Default => {
            return Err(Error::new_spanned(
                &item.sig,
                "an entry returns a `Result`, so that it can refuse a call",
            ))
        }
    };

    let (names, types): (Vec<_>, Vec<_>) = shape.arguments.iter().cloned().unzip();
    // The names the author gave could hide those of the wrapper.
    let values: Vec<_> = (0..names.len())
        .map(|index| format_ident!("argument_{index}"))
        .collect();
    let read = quote! {
        #(let #values = arguments.take::<#types>()?;)*
        arguments.end()?;
    };
    let context = match shape.context {
        Some(Access::Read) => quote!(&*ctx,),
        Some(Access::Write) => quote!(ctx,),
        None => quote!(),
    };
    let function = &item.sig.ident;
    let run = match shape.receiver {
        Some(access) => {
            let serve = match access {
                Access::Read => quote!(read),
                Access::Write => quote!(edit),
            };
            quote! {
                let id = arguments.take::<::dash_sdk_contract::identifier::DocumentId>()?;
                #read
                ::dash_sdk_contract::entry::#serve::<Self, _>(ctx, id, |receiver, ctx| {
                    let _ = &ctx;
                    Self::#function(receiver, #context #(#values),*)
                        .map_err(::core::convert::Into::into)
                })
            }
        }
        // The attribute does not say whether the function stands in an `impl`, and so by which
        // path it is called. Its body works in both places.
        None => {
            let (parameters, body) = (&item.sig.inputs, &item.block);
            quote! {
                #read
                let function = |#parameters| -> #returns { #body };
                function(#context #(#values),*).map_err(::core::convert::Into::into)
            }
        }
    };

    let export = name.value();
    let exported = format_ident!("__entry_{}", identifier(&export));
    let labels = names.iter().map(|name| name.unraw().to_string());
    let receiver = shape.receiver.map(|_| {
        quote! { (#RECEIVER, ::dash_sdk_contract::declare::Type::Identifier), }
    });
    let read_only = !shape.writes();
    let describe = declaration(
        &export,
        "entry",
        quote! {
            Entry(::dash_sdk_contract::entry::describe(
                #export,
                #method,
                &[
                    #receiver
                    #((
                        #labels,
                        <#types as ::dash_sdk_contract::value::ContractType>::describe(),
                    )),*
                ],
                <<#returns as ::dash_sdk_contract::entry::Outcome>::Value
                    as ::dash_sdk_contract::value::ContractType>::describe(),
                #read_only,
            ))
        },
    );
    Ok(quote! {
        // Nothing but the export needs it.
        #[allow(dead_code)]
        #item

        ::dash_sdk_contract::__export! {
            run {
                #[allow(non_snake_case, unused_mut)]
                #[export_name = #export]
                extern "C" fn #exported(length: usize) {
                    // SAFETY: the host announces the length of what it holds for this export,
                    // and nothing was asked of it yet.
                    let incoming = unsafe {
                        ::dash_sdk_contract::entry::Incoming::announced(length)
                    };
                    ::dash_sdk_contract::entry::run::<
                        <#returns as ::dash_sdk_contract::entry::Outcome>::Value,
                    >(incoming, |ctx, mut arguments| {
                        let _ = &ctx;
                        #run
                    })
                }
            }
            describe { #describe }
        }
    })
}

/// What callers name the document a method belongs to.
const RECEIVER: &str = "id";

struct Entry {
    name: LitStr,
    /// The `Option<MethodSpec>` of the declaration.
    method: TokenStream,
}

fn parse(options: TokenStream, item: &ImplItemFn) -> Result<Entry> {
    let mut name = default_name(&item.sig.ident);
    let (mut callers, mut deposits) = (None, None);
    let (mut while_frozen, mut internal) = (false, false);
    Options::new("entry").parse(options, |option, meta| {
        match option {
            "name" => name = text(&meta)?,
            "callers" => {
                let list;
                syn::parenthesized!(list in meta.input);
                callers = Some(self::callers(list.parse()?)?);
            }
            "deposits" => {
                let list;
                syn::parenthesized!(list in meta.input);
                deposits = Some(self::deposits(list.parse()?)?);
            }
            "while_frozen" => while_frozen = flag(&meta)?,
            "internal" => internal = flag(&meta)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if internal {
        if callers.is_some() || deposits.is_some() || while_frozen {
            return Err(Error::new_spanned(
                &item.sig.ident,
                "an `internal` entry is part of the call that reaches it, and has no callers, \
                 deposits or `while_frozen` of its own",
            ));
        }
        return Ok(Entry {
            name,
            method: quote!(::core::option::Option::None),
        });
    }
    let default = quote!(::core::default::Default::default());
    let callers = callers.unwrap_or_else(|| default.clone());
    let deposits = deposits.unwrap_or(default);
    Ok(Entry {
        name,
        method: quote! {
            ::core::option::Option::Some(::dash_sdk_contract::declare::MethodSpec {
                callers: #callers,
                deposits: #deposits,
                while_frozen: #while_frozen,
            })
        },
    })
}

fn callers(options: TokenStream) -> Result<TokenStream> {
    let (mut identities, mut contracts, mut jobs) = (false, false, false);
    Options::new("entry(callers(..))").parse(options, |option, meta| {
        match option {
            "identities" => identities = flag(&meta)?,
            "contracts" => contracts = flag(&meta)?,
            "jobs" => jobs = flag(&meta)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(quote! {
        ::dash_sdk_contract::abi::manifest::Callers {
            identities: #identities,
            contracts: #contracts,
            jobs: #jobs,
        }
    })
}

fn deposits(options: TokenStream) -> Result<TokenStream> {
    let (mut credits, mut any_token) = (false, false);
    let (mut tokens, mut bucket) = (None, None);
    Options::new("entry(deposits(..))").parse(options, |option, meta| {
        match option {
            "credits" => credits = flag(&meta)?,
            "any_token" => any_token = flag(&meta)?,
            "tokens" => tokens = Some(expression(&meta)?),
            "bucket" => bucket = Some(expression(&meta)?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    let tokens = match (any_token, tokens) {
        (true, Some(tokens)) => {
            return Err(Error::new_spanned(
                tokens,
                "`any_token` takes these tokens already",
            ))
        }
        (true, None) => quote!(::dash_sdk_contract::abi::manifest::TokenDeposits::Any),
        (false, Some(tokens)) => quote! {
            ::dash_sdk_contract::declare::listed_tokens(#tokens)
        },
        (false, None) => quote!(::dash_sdk_contract::abi::manifest::TokenDeposits::None),
    };
    let bucket = bucket.map_or(
        quote!(::dash_sdk_contract::abi::MAIN_BUCKET),
        |bucket| quote!(#bucket),
    );
    Ok(quote! {
        ::dash_sdk_contract::abi::manifest::Deposits {
            credits: #credits,
            tokens: #tokens,
            bucket: (#bucket).into(),
        }
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Read,
    Write,
}

/// What a function takes.
struct Shape {
    receiver: Option<Access>,
    context: Option<Access>,
    arguments: Vec<(syn::Ident, Type)>,
}

impl Shape {
    fn of(signature: &Signature) -> Result<Self> {
        if let Some(what) = &signature.asyncness {
            return Err(Error::new_spanned(what, "an entry is not `async`"));
        }
        if !signature.generics.params.is_empty() {
            return Err(Error::new_spanned(
                &signature.generics,
                "an entry has no parameters of its own, since its callers are not Rust code",
            ));
        }
        let mut shape = Self {
            receiver: None,
            context: None,
            arguments: vec![],
        };
        for (position, input) in signature.inputs.iter().enumerate() {
            match input {
                FnArg::Receiver(receiver) => {
                    if receiver.reference.is_none() {
                        return Err(Error::new_spanned(
                            receiver,
                            "an entry borrows its receiver: `&self` or `&mut self`",
                        ));
                    }
                    shape.receiver = Some(access(receiver.mutability.is_some()));
                }
                FnArg::Typed(argument) => {
                    let first = position == usize::from(shape.receiver.is_some());
                    if let Type::Reference(reference) = argument.ty.as_ref() {
                        if first && is_context(&reference.elem) {
                            shape.context = Some(access(reference.mutability.is_some()));
                            continue;
                        }
                        return Err(Error::new_spanned(
                            reference,
                            "an argument is owned. The context comes first",
                        ));
                    }
                    let Pat::Ident(name) = argument.pat.as_ref() else {
                        return Err(Error::new_spanned(
                            &argument.pat,
                            "an argument has a name, which the generated clients show",
                        ));
                    };
                    if shape.receiver.is_some() && name.ident.unraw() == RECEIVER {
                        return Err(Error::new_spanned(
                            name,
                            "callers name the document the method belongs to `id`, so an argument \
                             needs another name",
                        ));
                    }
                    shape
                        .arguments
                        .push((name.ident.clone(), argument.ty.as_ref().clone()));
                }
            }
        }
        Ok(shape)
    }

    fn writes(&self) -> bool {
        [self.receiver, self.context].contains(&Some(Access::Write))
    }
}

fn access(mutable: bool) -> Access {
    if mutable {
        Access::Write
    } else {
        Access::Read
    }
}

/// Whether a type is the context, by its spelling.
pub fn is_context(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path
        .path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "Context"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    /// Callers name the document of a stored method `id`. A second `id` would take its place in
    /// the wrapper and in the generated clients.
    #[test]
    fn should_refuse_a_method_argument_named_like_its_document() {
        for method in [
            parse_quote! {
                pub fn link(&mut self, id: DocumentId) -> Result<()> { Ok(()) }
            },
            parse_quote! {
                pub fn linked(&self, ctx: &Context, r#id: DocumentId) -> Result<bool> { Ok(true) }
            },
        ] {
            let error = expand(TokenStream::new(), method)
                .expect_err("expected the argument to be refused");
            assert!(error.to_string().contains("needs another name"), "{error}");
        }

        // A function has no document of its own.
        let function = parse_quote! {
            pub fn find(ctx: &Context, id: DocumentId) -> Result<bool> { Ok(true) }
        };
        expand(TokenStream::new(), function).expect("expected a function to take an `id`");
    }

    /// The wrapper reads each argument into a name of its own, so that no name an author chose
    /// stands for something else in it.
    #[test]
    fn should_not_let_the_name_of_an_argument_hide_what_the_wrapper_uses() {
        let method = parse_quote! {
            pub fn add(&mut self, ctx: &mut Context, arguments: u64, receiver: u64) -> Result<()> {
                Ok(())
            }
        };
        let wrapper = expand(TokenStream::new(), method)
            .expect("expected the method to expand")
            .to_string();
        for name in ["arguments", "receiver"] {
            assert!(
                !wrapper.contains(&format!("let {name} = arguments . take")),
                "{name} is read into its own name: {wrapper}"
            );
        }
        assert!(wrapper.contains("let argument_1 = arguments . take"));
    }
}
