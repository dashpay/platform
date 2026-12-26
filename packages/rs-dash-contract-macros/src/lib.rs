//! The macros of `dash-sdk-contract`, which documents and re-exports them.
//!
//! They only write down what the author said: how a struct becomes a document, which function is
//! exported under which name, and what the build tool is told about both. What a contract may do
//! is decided by the node.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod attributes;
mod contract_type;
mod entry;
mod interface;
mod persistent;
mod predicate;

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use syn::parse_macro_input;

/// Stores the values of a struct as documents of the contract.
///
/// ```text
/// #[persistent(collection = "scores", write = "contract")]
/// #[index(name = "byClass", fields(class, "$ownerId"), count, sum = "points")]
/// pub struct Score { .. }
/// ```
///
/// | Option | Meaning |
/// | --- | --- |
/// | `collection = ".."` | the document type. Required, and never changes |
/// | `write = "anyone" \| "owner" \| "contract"` | who may create documents: everybody (the default), the contract's owner, or only the contract's code |
/// | `mutable = false`, `deletable = false`, `transferable` | the document type's `documentsMutable`, `canBeDeleted` and `transferable` |
/// | `singleton` | there is one document. Only code may write it |
/// | `storage_payer = "call" \| "contract"` | who pays for the storage of what the code writes: whoever pays for the call (the default), or the contract out of its bucket `main`. `paid_by` chooses for one write |
/// | `configure = path` | a `fn(CollectionSpec) -> CollectionSpec` that sets everything else |
///
/// Fields:
///
/// | Attribute | Meaning |
/// | --- | --- |
/// | `#[document_id]` | the document's id. Required |
/// | `#[document_owner]`, `#[document_revision]`, `#[created_at]`, `#[updated_at]` | what Platform sets. A changed value is not stored |
/// | `#[field(position = 0, ..)]` | a property. A position never changes and is never used again. `Option` makes the property optional |
///
/// A `#[field]` takes `name = ".."`, `min`, `max`, `min_chars`, `max_chars`, `min_bytes`,
/// `max_bytes`, `min_items`, `max_items`, `pattern = ".."`, `description = ".."`, `immutable`
/// and `transient`. Platform wants every text, byte array and list to have a maximum.
///
/// An `#[index]` takes `name = ".."`, `fields(..)` in the order it sorts by, `unique`,
/// `not_null_searchable`, `count`, `sum = ".."`, `range_count`, `range_sum`, `ranked_count`,
/// `ranked_sum` and `ranked_average`. It gives [`Documents`] a method of its name, which offers
/// what the index can answer.
///
/// [`Documents`]: https://docs.rs/dash-sdk-contract/latest/dash_sdk_contract/documents/struct.Documents.html
#[proc_macro_attribute]
pub fn persistent(options: TokenStream, item: TokenStream) -> TokenStream {
    let options = parse_macro_input!(options as Tokens);
    let item = parse_macro_input!(item as syn::ItemStruct);
    finish(persistent::expand(options, item))
}

/// Lets others call a function or a method.
///
/// ```text
/// #[entry(name = "score.add", callers(identities, contracts), deposits(credits))]
/// ```
///
/// | Option | Meaning |
/// | --- | --- |
/// | `name = ".."` | what it is called by. The name of the function if absent. A method keeps its name when it moves to another module |
/// | `callers(identities, contracts, jobs)` | who may call it. Everybody if absent |
/// | `deposits(credits, any_token, tokens = .., bucket = "..")` | what may be deposited with a call, and where it goes. Nothing if absent |
/// | `while_frozen` | it can be called while the contract has frozen itself |
/// | `internal` | only the other modules of the version can call it |
///
/// The first parameter after `self` may be `&Context` or `&mut Context`. The others are the
/// arguments, each of a `ContractType`. The function returns a `Result`.
///
/// A method that takes `&self` or `&mut self` is called with the id of a stored value before the
/// other arguments. After `&mut self`, the value is stored again if the method returns `Ok`.
#[proc_macro_attribute]
pub fn entry(options: TokenStream, item: TokenStream) -> TokenStream {
    let options = parse_macro_input!(options as Tokens);
    let item = parse_macro_input!(item as syn::ImplItemFn);
    finish(entry::expand(options, item))
}

/// Lets a function decide whether users may write documents.
///
/// ```text
/// #[predicate(actions(create, replace), max_units = 500_000)]
/// fn check(ctx: &Context, write: &Write<Note>) -> Result<()>
/// ```
///
/// `actions` lists `create`, `replace`, `delete`, `transfer`, `update_price` and `purchase`.
/// `max_units` is the most computation one decision may take, which every writer has to be able
/// to pay. `name` is the exported function, the name of this one if absent.
#[proc_macro_attribute]
pub fn predicate(options: TokenStream, item: TokenStream) -> TokenStream {
    let options = parse_macro_input!(options as Tokens);
    let item = parse_macro_input!(item as syn::ItemFn);
    finish(predicate::expand(options, item))
}

/// Turns the methods of a contract, or the internal entries of a module, into a typed client.
///
/// ```text
/// #[interface]
/// pub trait Scores {
///     #[method(name = "score.total")]
///     fn total(class: String) -> CountAndSum;
/// }
/// ```
///
/// The result is a struct with a constructor for each kind of callee, `Scores::contract(id)`
/// and `Scores::module("name")`, and a method for each function, which takes the context first.
#[proc_macro_attribute]
pub fn interface(options: TokenStream, item: TokenStream) -> TokenStream {
    let options = parse_macro_input!(options as Tokens);
    let item = parse_macro_input!(item as syn::ItemTrait);
    finish(interface::expand(options, item))
}

/// Makes a struct or an enum without data a property, an argument or a result.
///
/// A field of a struct takes the `#[field]` attribute of `#[persistent]`. Its position is only
/// needed when the struct is stored.
#[proc_macro_derive(ContractType, attributes(field))]
pub fn contract_type(item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    finish(contract_type::expand(item))
}

fn finish(expanded: syn::Result<Tokens>) -> TokenStream {
    expanded
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}
