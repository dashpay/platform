//! Reading the options of an attribute.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, ToTokens};
use std::collections::BTreeSet;
use syn::ext::IdentExt;
use syn::meta::ParseNestedMeta;
use syn::parse::Parser;
use syn::{
    Attribute, Error, Expr, GenericArgument, Ident, Lit, LitStr, Meta, PathArguments, PathSegment,
    Result, Type, UnOp,
};

/// The options of one attribute, each of which may be given once.
pub struct Options {
    attribute: &'static str,
    seen: BTreeSet<String>,
}

impl Options {
    pub fn new(attribute: &'static str) -> Self {
        Self {
            attribute,
            seen: BTreeSet::new(),
        }
    }

    /// Reads a list of options.
    pub fn parse(
        &mut self,
        tokens: TokenStream,
        mut option: impl FnMut(&str, ParseNestedMeta) -> Result<bool>,
    ) -> Result<()> {
        let attribute = self.attribute;
        let seen = &mut self.seen;
        let parser = syn::meta::parser(|meta| {
            let name = meta
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            if !seen.insert(name.clone()) {
                return Err(meta.error(format!("`{name}` is given twice")));
            }
            let path = meta.path.clone();
            if option(&name, meta)? {
                Ok(())
            } else {
                Err(Error::new_spanned(
                    path,
                    format!("`#[{attribute}]` has no such option"),
                ))
            }
        });
        parser.parse2(tokens)
    }
}

/// The tokens between the parentheses of an attribute, or none for `#[name]`.
pub fn arguments(attribute: &Attribute) -> Result<TokenStream> {
    match &attribute.meta {
        Meta::Path(_) => Ok(TokenStream::new()),
        Meta::List(list) => Ok(list.tokens.clone()),
        Meta::NameValue(value) => Err(Error::new_spanned(value, "expected parentheses")),
    }
}

/// Takes the attributes of this name off an item.
pub fn take(attributes: &mut Vec<Attribute>, name: &str) -> Vec<Attribute> {
    let (taken, left) = attributes
        .drain(..)
        .partition(|attribute| attribute.path().is_ident(name));
    *attributes = left;
    taken
}

/// Reads `= expression`.
pub fn expression(meta: &ParseNestedMeta) -> Result<Expr> {
    meta.value()?.parse()
}

/// Reads `= "text"`.
pub fn text(meta: &ParseNestedMeta) -> Result<LitStr> {
    meta.value()?.parse()
}

/// Reads `= true` or `= false`, or nothing, which is `true`.
pub fn flag(meta: &ParseNestedMeta) -> Result<bool> {
    if meta.input.peek(syn::Token![=]) {
        Ok(meta.value()?.parse::<syn::LitBool>()?.value)
    } else {
        Ok(true)
    }
}

/// The type inside an `Option`, by its spelling.
pub fn inside_option(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let segment = path.path.segments.last()?;
    (segment.ident == "Option")
        .then(|| type_argument(segment))
        .flatten()
}

/// The first argument of a generic type.
pub fn type_argument(segment: &PathSegment) -> Option<&Type> {
    match &segment.arguments {
        PathArguments::AngleBracketed(arguments) => match arguments.args.first()? {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        },
        _ => None,
    }
}

/// What something is called unless an option names it.
pub fn default_name(ident: &Ident) -> LitStr {
    LitStr::new(&ident.unraw().to_string(), ident.span())
}

/// What a `#[field]` says.
#[derive(Default)]
pub struct Field {
    pub name: Option<LitStr>,
    pub position: Option<Expr>,
    pub immutable: bool,
    pub transient: bool,
    /// The entries of the property's schema.
    pub options: Vec<TokenStream>,
}

impl Field {
    pub fn parse(attribute: &Attribute) -> Result<Self> {
        let mut field = Self::default();
        Options::new("field").parse(arguments(attribute)?, |option, meta| {
            let (key, is_text) = match option {
                "name" => {
                    field.name = Some(text(&meta)?);
                    return Ok(true);
                }
                "position" => {
                    field.position = Some(expression(&meta)?);
                    return Ok(true);
                }
                "immutable" => {
                    field.immutable = flag(&meta)?;
                    return Ok(true);
                }
                "transient" => {
                    field.transient = flag(&meta)?;
                    return Ok(true);
                }
                "min" => ("minimum", false),
                "max" => ("maximum", false),
                "min_chars" => ("minLength", false),
                "max_chars" => ("maxLength", false),
                "min_bytes" | "min_items" => ("minItems", false),
                "max_bytes" | "max_items" => ("maxItems", false),
                "pattern" => ("pattern", true),
                "description" => ("description", true),
                _ => return Ok(false),
            };
            let value = expression(&meta)?;
            field.options.push(if is_text {
                schema_text(key, value)
            } else if let Some(number) = number(&value) {
                schema_json(key, &number)
            } else {
                schema_option(key, value)
            });
            Ok(true)
        })?;
        Ok(field)
    }
}

/// An entry of a schema whose value prints as JSON.
pub fn schema_option(key: &str, value: impl ToTokens) -> TokenStream {
    quote! {
        ::dash_sdk_contract::declare::SchemaOption::new(
            #key,
            ::dash_sdk_contract::macros::ToString::to_string(&(#value)),
        )
    }
}

/// An entry of a schema whose value is JSON already.
fn schema_json(key: &str, json: &str) -> TokenStream {
    quote! {
        ::dash_sdk_contract::declare::SchemaOption::new(#key, #json)
    }
}

/// A number as it is written. As an expression it would be an `i32`, which holds fewer numbers
/// than a property.
fn number(value: &Expr) -> Option<String> {
    match value {
        Expr::Lit(literal) => match &literal.lit {
            Lit::Int(number) => Some(number.base10_digits().to_string()),
            Lit::Float(number) => Some(number.base10_digits().to_string()),
            _ => None,
        },
        Expr::Unary(negative) if matches!(negative.op, UnOp::Neg(_)) => {
            number(&negative.expr).map(|number| format!("-{number}"))
        }
        _ => None,
    }
}

/// An entry of a schema whose value is a string.
pub fn schema_text(key: &str, value: impl ToTokens) -> TokenStream {
    quote! {
        ::dash_sdk_contract::declare::SchemaOption::text(#key, #value)
    }
}

/// An entry of a schema whose value is a list of strings.
pub fn schema_list(key: &str, values: &[LitStr]) -> TokenStream {
    quote! {
        ::dash_sdk_contract::declare::SchemaOption::list(#key, &[#(#values),*])
    }
}

/// The export that declares something.
pub fn declaration(name: &str, kind: &str, declaration: TokenStream) -> TokenStream {
    let export = format!("describe.{kind}.{name}");
    let function = format_ident!("__describe_{}_{}", kind, identifier(name));
    quote! {
        #[allow(non_snake_case)]
        #[export_name = #export]
        extern "C" fn #function(_: usize) {
            ::dash_sdk_contract::entry::declare(
                ::dash_sdk_contract::declare::Declaration::#declaration,
            )
        }
    }
}

/// A name as a part of a Rust identifier.
pub fn identifier(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Refuses a name that is given twice.
pub fn unique<'a>(names: impl Iterator<Item = &'a LitStr>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !seen.insert(name.value()) {
            return Err(Error::new(
                name.span(),
                format!("`{}` is declared twice", name.value()),
            ));
        }
    }
    Ok(())
}
