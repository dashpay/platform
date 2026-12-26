//! `#[persistent]`.

use crate::attributes::{
    arguments, declaration, default_name, flag, inside_option, schema_list, schema_option,
    schema_text, take, text, unique, Field, Options,
};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, ToTokens};
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::{Attribute, Error, Expr, Fields, Ident, ItemStruct, LitStr, Path, Result, Token, Type};

struct Collection {
    name: LitStr,
    options: Vec<TokenStream>,
    singleton: bool,
    /// The variant of `StoragePayer`.
    storage_payer: Ident,
    configure: Option<Path>,
}

/// A property of the document.
struct Property {
    ident: Ident,
    name: LitStr,
    ty: Type,
    position: Expr,
    immutable: bool,
    transient: bool,
    options: Vec<TokenStream>,
}

/// A field Platform fills in.
struct Managed {
    ident: Ident,
    ty: Type,
    kind: &'static str,
}

/// The attributes of fields Platform fills in, and the property each stands for.
const MANAGED: [(&str, &str); 5] = [
    ("document_id", "$id"),
    ("document_owner", "$ownerId"),
    ("document_revision", "$revision"),
    ("created_at", "$createdAt"),
    ("updated_at", "$updatedAt"),
];

pub fn expand(options: TokenStream, mut item: ItemStruct) -> Result<TokenStream> {
    let span = item.ident.span();
    if !item.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &item.generics,
            "a document type has no parameters",
        ));
    }
    let collection = collection(options, span)?;
    let indexes = take(&mut item.attrs, "index")
        .iter()
        .map(index)
        .collect::<Result<Vec<_>>>()?;
    let (managed, properties) = fields(&mut item.fields, span)?;
    unique(properties.iter().map(|property| &property.name))?;
    unique(indexes.iter().map(|index| &index.name))?;

    let name = &item.ident;
    let implementation = implement(name, &collection, &managed, &properties, &indexes)?;
    let queries = queries(&item, &managed, &properties, &indexes)?;
    let export = declaration(
        &collection.name.value(),
        "collection",
        quote! {
            Collection(<#name as ::dash_sdk_contract::documents::Persistent>::describe())
        },
    );
    Ok(quote! {
        #item
        #implementation
        #queries
        ::dash_sdk_contract::__export! { run {} describe { #export } }
    })
}

fn collection(options: TokenStream, span: Span) -> Result<Collection> {
    let mut name = None;
    let mut schema = vec![];
    let (mut singleton, mut configure, mut write) = (false, None, None);
    let mut storage_payer = Ident::new("Call", span);
    Options::new("persistent").parse(options, |option, meta| {
        match option {
            "collection" => name = Some(text(&meta)?),
            "write" => write = Some(text(&meta)?),
            "mutable" => schema.push(schema_option("documentsMutable", flag(&meta)?)),
            "deletable" => schema.push(schema_option("canBeDeleted", flag(&meta)?)),
            "transferable" => {
                schema.push(schema_option("transferable", u8::from(flag(&meta)?)));
            }
            "singleton" => singleton = flag(&meta)?,
            "storage_payer" => storage_payer = payer(&text(&meta)?)?,
            "configure" => configure = Some(meta.value()?.parse()?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    let name = name.ok_or_else(|| {
        Error::new(
            span,
            "`#[persistent]` needs the name of the document type, `collection`",
        )
    })?;
    let mode: u8 = match &write {
        None if singleton => 2,
        None => 0,
        Some(write) => match write.value().as_str() {
            "contract" => 2,
            _ if singleton => {
                return Err(Error::new(
                    write.span(),
                    "a `singleton` is only written by the contract",
                ))
            }
            "anyone" => 0,
            "owner" => 1,
            _ => {
                return Err(Error::new(
                    write.span(),
                    "expected \"anyone\", \"owner\" or \"contract\"",
                ))
            }
        },
    };
    if mode != 0 {
        schema.push(schema_option("creationRestrictionMode", mode));
    }
    Ok(Collection {
        name,
        options: schema,
        singleton,
        storage_payer,
        configure,
    })
}

fn payer(name: &LitStr) -> Result<Ident> {
    let variant = match name.value().as_str() {
        "call" => "Call",
        "contract" => "Contract",
        _ => return Err(Error::new(name.span(), "expected \"call\" or \"contract\"")),
    };
    Ok(Ident::new(variant, name.span()))
}

fn fields(fields: &mut Fields, span: Span) -> Result<(Vec<Managed>, Vec<Property>)> {
    let Fields::Named(fields) = fields else {
        return Err(Error::new(span, "a document type has named fields"));
    };
    let (mut managed, mut properties) = (vec![], vec![]);
    for field in &mut fields.named {
        let ident = field
            .ident
            .clone()
            .ok_or_else(|| Error::new_spanned(&field.ty, "expected a field with a name"))?;
        let ty = field.ty.clone();
        let mut meaning = None;
        for (attribute, property) in MANAGED {
            if !take(&mut field.attrs, attribute).is_empty() {
                if meaning.is_some() {
                    return Err(Error::new_spanned(&ident, "this field means two things"));
                }
                meaning = Some(property);
            }
        }
        match (meaning, take(&mut field.attrs, "field").as_slice()) {
            (Some(kind), []) => {
                if managed.iter().any(|field: &Managed| field.kind == kind) {
                    return Err(Error::new_spanned(
                        &ident,
                        format!("`{kind}` is here twice"),
                    ));
                }
                managed.push(Managed { ident, ty, kind });
            }
            (None, [attribute]) => properties.push(property(ident, ty, attribute)?),
            _ => {
                return Err(Error::new_spanned(
                    &ident,
                    "a field of a stored struct has one of `#[field(position = ..)]`, \
                     `#[document_id]`, `#[document_owner]`, `#[document_revision]`, \
                     `#[created_at]` or `#[updated_at]`",
                ))
            }
        }
    }
    if !managed.iter().any(|field| field.kind == "$id") {
        return Err(Error::new(span, "one field has to be the `#[document_id]`"));
    }
    Ok((managed, properties))
}

fn property(ident: Ident, ty: Type, attribute: &Attribute) -> Result<Property> {
    let field = Field::parse(attribute)?;
    let position = field.position.ok_or_else(|| {
        Error::new_spanned(
            attribute,
            "a property needs its `position`, which never changes",
        )
    })?;
    Ok(Property {
        name: field.name.unwrap_or_else(|| default_name(&ident)),
        ident,
        ty,
        position,
        immutable: field.immutable,
        transient: field.transient,
        options: field.options,
    })
}

struct Index {
    name: LitStr,
    fields: Vec<IndexKey>,
    options: Vec<TokenStream>,
    counts: bool,
    sum: Option<LitStr>,
}

/// A field of the struct, or a property by its name.
enum IndexKey {
    Field(Ident),
    Property(LitStr),
}

fn index(attribute: &Attribute) -> Result<Index> {
    let mut index = Index {
        name: LitStr::new("", Span::call_site()),
        fields: vec![],
        options: vec![],
        counts: false,
        sum: None,
    };
    let set = |key: &str, value: bool| schema_option(key, value);
    Options::new("index").parse(arguments(attribute)?, |option, meta| {
        match option {
            "name" => index.name = text(&meta)?,
            "fields" => {
                let list;
                syn::parenthesized!(list in meta.input);
                index.fields = Punctuated::<IndexKey, Token![,]>::parse_terminated(&list)?
                    .into_iter()
                    .collect();
            }
            "unique" => index.options.push(set("unique", flag(&meta)?)),
            "not_null_searchable" => index.options.push(set("nullSearchable", !flag(&meta)?)),
            "count" => {
                index.counts = flag(&meta)?;
                index.options.push(set("countable", index.counts));
            }
            "sum" => {
                let property = text(&meta)?;
                index.options.push(schema_text("summable", &property));
                index.sum = Some(property);
            }
            "range_count" => {
                let counts = flag(&meta)?;
                index.counts |= counts;
                index.options.push(set("rangeCountable", counts));
            }
            "range_sum" => index.options.push(set("rangeSummable", flag(&meta)?)),
            "ranked_count" => index.options.push(set("rankedCountable", flag(&meta)?)),
            "ranked_sum" => index.options.push(set("rankedSummable", flag(&meta)?)),
            "ranked_average" => index.options.push(set("rankedAverageable", flag(&meta)?)),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if index.name.value().is_empty() || index.fields.is_empty() {
        return Err(Error::new_spanned(
            attribute,
            "an index needs a `name` and its `fields`",
        ));
    }
    Ok(index)
}

impl syn::parse::Parse for IndexKey {
    fn parse(input: syn::parse::ParseStream) -> Result<Self> {
        let key = if input.peek(LitStr) {
            Self::Property(input.parse()?)
        } else {
            Self::Field(input.call(Ident::parse_any)?)
        };
        if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            let direction: LitStr = input.parse()?;
            if direction.value() != "asc" {
                return Err(Error::new(
                    direction.span(),
                    "Platform keeps every index in ascending order. A query chooses the direction",
                ));
            }
        }
        Ok(key)
    }
}

impl IndexKey {
    /// The property, and its type if the struct or Platform has it.
    fn resolve(
        &self,
        managed: &[Managed],
        properties: &[Property],
    ) -> Result<(LitStr, TokenStream)> {
        match self {
            Self::Field(ident) => {
                if let Some(property) = properties.iter().find(|field| field.ident == *ident) {
                    let ty = inside_option(&property.ty).unwrap_or(&property.ty);
                    return Ok((property.name.clone(), ty.to_token_stream()));
                }
                if let Some(field) = managed.iter().find(|field| field.ident == *ident) {
                    let ty = &field.ty;
                    return Ok((LitStr::new(field.kind, ident.span()), quote!(#ty)));
                }
                Err(Error::new(
                    ident.span(),
                    "the struct has no such field. Name a property of Platform as \"$ownerId\"",
                ))
            }
            Self::Property(name) => {
                let ty = match name.value().as_str() {
                    "$id" | "$ownerId" | "$creatorId" => {
                        quote!(::dash_sdk_contract::identifier::Identifier)
                    }
                    system if system.starts_with('$') => quote!(u64),
                    named => {
                        let property = properties
                            .iter()
                            .find(|property| property.name.value() == named);
                        match property {
                            Some(property) => inside_option(&property.ty)
                                .unwrap_or(&property.ty)
                                .to_token_stream(),
                            // A property of a stored object, or one only `configure` knows.
                            None => quote!(::dash_sdk_contract::value::Value),
                        }
                    }
                };
                Ok((name.clone(), ty))
            }
        }
    }
}

fn implement(
    name: &Ident,
    collection: &Collection,
    managed: &[Managed],
    properties: &[Property],
    indexes: &[Index],
) -> Result<TokenStream> {
    let Collection {
        name: collection_name,
        options,
        singleton,
        storage_payer,
        configure,
    } = collection;

    let described = properties.iter().map(|property| {
        let Property {
            name,
            ty,
            position,
            options,
            ..
        } = property;
        quote! {
            ::dash_sdk_contract::declare::FieldSpec {
                name: #name.into(),
                position: #position,
                ty: <#ty as ::dash_sdk_contract::value::ContractType>::describe(),
                options: ::dash_sdk_contract::macros::vec![#(#options),*],
            }
        }
    });
    let described_indexes = indexes
        .iter()
        .map(|index| {
            let fields = index
                .fields
                .iter()
                .map(|key| Ok(key.resolve(managed, properties)?.0))
                .collect::<Result<Vec<_>>>()?;
            let (name, options) = (&index.name, &index.options);
            Ok(quote! {
                ::dash_sdk_contract::declare::IndexSpec {
                    options: ::dash_sdk_contract::macros::vec![#(#options),*],
                    ..::dash_sdk_contract::declare::IndexSpec::new(#name, &[#(#fields),*])
                }
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut options = options.clone();
    for (key, chosen) in [
        (
            "immutable",
            names(properties, |property| property.immutable),
        ),
        (
            "transient",
            names(properties, |property| property.transient),
        ),
    ] {
        if !chosen.is_empty() {
            options.push(schema_list(key, &chosen));
        }
    }
    let system_fields: Vec<&str> = managed
        .iter()
        .map(|field| field.kind)
        .filter(|kind| matches!(*kind, "$createdAt" | "$updatedAt"))
        .collect();
    let configure = configure
        .iter()
        .map(|path| quote! { let collection = #path(collection); });

    let put = properties.iter().map(|property| {
        let (ident, name) = (&property.ident, &property.name);
        quote! { ::dash_sdk_contract::value::put(&mut properties, #name, self.#ident); }
    });
    let take_out = properties.iter().map(|property| {
        let (ident, name) = (&property.ident, &property.name);
        quote! { #ident: ::dash_sdk_contract::value::take(&mut properties, #name)? }
    });
    let set = managed.iter().map(|field| {
        let ident = &field.ident;
        let value = match field.kind {
            "$id" => quote!(document.id.into()),
            "$ownerId" => quote!(document.owner_id.into()),
            "$revision" => quote!(document.revision.unwrap_or_default().into()),
            "$createdAt" => quote!(document.created_at.unwrap_or_default().into()),
            _ => quote!(document.updated_at.unwrap_or_default().into()),
        };
        quote! { #ident: #value }
    });
    let id = managed
        .iter()
        .find(|field| field.kind == "$id")
        .map(|field| &field.ident);

    let number = match singleton {
        true => quote!(Single),
        false => quote!(Collection),
    };
    Ok(quote! {
        impl ::dash_sdk_contract::documents::#number for #name {}

        impl ::dash_sdk_contract::documents::Persistent for #name {
            const COLLECTION: &'static str = #collection_name;
            const STORAGE_PAYER: ::dash_sdk_contract::documents::StoragePayer =
                ::dash_sdk_contract::documents::StoragePayer::#storage_payer;

            fn describe() -> ::dash_sdk_contract::declare::CollectionSpec {
                let collection = ::dash_sdk_contract::declare::CollectionSpec {
                    name: #collection_name.into(),
                    fields: ::dash_sdk_contract::macros::vec![#(#described),*],
                    indexes: ::dash_sdk_contract::macros::vec![#(#described_indexes),*],
                    system_fields: ::dash_sdk_contract::macros::vec![#(#system_fields.into()),*],
                    options: ::dash_sdk_contract::macros::vec![#(#options),*],
                };
                #(#configure)*
                collection
            }

            fn document_id(&self) -> ::dash_sdk_contract::identifier::DocumentId {
                self.#id
            }

            fn into_properties(self) -> ::dash_sdk_contract::value::Properties {
                let mut properties = ::dash_sdk_contract::value::Properties::default();
                #(#put)*
                properties
            }

            fn from_document(
                document: ::dash_sdk_contract::abi::value::Document,
            ) -> ::dash_sdk_contract::error::Result<Self> {
                let mut properties = document.properties;
                ::core::result::Result::Ok(Self { #(#set,)* #(#take_out),* })
            }
        }
    })
}

fn names(properties: &[Property], chosen: impl Fn(&Property) -> bool) -> Vec<LitStr> {
    properties
        .iter()
        .filter(|property| chosen(property))
        .map(|property| property.name.clone())
        .collect()
}

/// A trait with one method for each index, and the marker types that tell what the index can
/// answer.
fn queries(
    item: &ItemStruct,
    managed: &[Managed],
    properties: &[Property],
    indexes: &[Index],
) -> Result<TokenStream> {
    if indexes.is_empty() {
        return Ok(TokenStream::new());
    }
    let (visibility, name) = (&item.vis, &item.ident);
    let trait_name = format_ident!("{}Indexes", name);
    let (mut markers, mut declared, mut defined) = (vec![], vec![], vec![]);
    for index in indexes {
        let index_name = index.name.value();
        let marker = format_ident!("{}{}", name, index_name.to_upper_camel_case());
        let method = Ident::new_raw(&index_name.to_snake_case(), index.name.span());
        let documentation = format!("The index `{index_name}` of [`{name}`].");
        markers.push(quote! { #[doc = #documentation] #visibility struct #marker; });
        if index.counts {
            markers.push(quote! {
                impl ::dash_sdk_contract::query::CountsDocuments for #marker {}
            });
        }
        if let Some(property) = &index.sum {
            markers.push(quote! {
                impl ::dash_sdk_contract::query::SumsProperty for #marker {
                    const PROPERTY: &'static str = #property;
                }
            });
        }
        let mut keys = vec![];
        for (position, key) in index.fields.iter().enumerate() {
            let (property, ty) = key.resolve(managed, properties)?;
            let key = format_ident!("{}Key{}", marker, position);
            let documentation = format!("The property `{}` of [`{marker}`].", property.value());
            markers.push(quote! {
                #[doc = #documentation]
                #[derive(Clone)]
                #visibility struct #key;

                impl ::dash_sdk_contract::query::IndexField for #key {
                    type Value = #ty;
                    const NAME: &'static str = #property;
                }
            });
            keys.push(key);
        }
        let fields = keys
            .iter()
            .rev()
            .fold(quote!(()), |rest, key| quote!((#key, #rest)));
        let query = quote! {
            ::dash_sdk_contract::query::IndexQuery<'c, #name, #marker, #fields>
        };
        declared.push(quote! {
            #[doc = #documentation]
            fn #method(&self) -> #query;
        });
        defined.push(quote! {
            fn #method(&self) -> #query {
                ::dash_sdk_contract::query::IndexQuery::new(self.query())
            }
        });
    }
    let documentation = format!("The searches the indexes of [`{name}`] answer.");
    Ok(quote! {
        #(#markers)*

        #[doc = #documentation]
        #visibility trait #trait_name<'c> {
            #(#declared)*
        }

        impl<'c> #trait_name<'c> for ::dash_sdk_contract::documents::Documents<'c, #name> {
            #(#defined)*
        }
    })
}
