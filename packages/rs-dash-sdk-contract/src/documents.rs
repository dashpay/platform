//! Stored values: the documents of a contract as Rust structs.

use crate::context::{id, Context};
use crate::declare::CollectionSpec;
use crate::error::{Error, Result};
use crate::host::{ask, tell};
use crate::identifier::{ContractId, DocumentId, Identifier};
use crate::query::Query;
use core::marker::PhantomData;
use core::ops::Deref;
use dashvm_abi::host::{HostRequest, HostResponse};
use dashvm_abi::value::{Document, Properties};

pub use dashvm_abi::host::StoragePayer;

/// A struct whose values are stored as documents. [`#[persistent]`](macro@crate::persistent)
/// implements it.
pub trait Persistent: Sized {
    /// The document type.
    const COLLECTION: &'static str;

    /// Who pays for the storage of the values, where a write does not say.
    const STORAGE_PAYER: StoragePayer;

    /// What the document type looks like.
    fn describe() -> CollectionSpec;

    /// The id of the document the value was read from.
    fn document_id(&self) -> DocumentId;

    /// The properties of the document.
    fn into_properties(self) -> Properties;

    /// Reads a document.
    fn from_document(document: Document) -> Result<Self>;
}

/// A type with any number of stored values.
pub trait Collection: Persistent {}

/// A type declared `singleton`, with one stored value. Only the code of the contract writes it,
/// and only through [`SingletonMut`], so there is never a second one.
pub trait Single: Persistent + Default {}

/// The stored values of a type, to read.
pub struct Documents<'c, T> {
    contract: Option<ContractId>,
    /// Reading is asking the host, which only a running call can do.
    call: PhantomData<&'c Context>,
    values: PhantomData<T>,
}

impl<'c, T: Persistent> Documents<'c, T> {
    pub(crate) fn new(_: &'c Context) -> Self {
        Self {
            contract: None,
            call: PhantomData,
            values: PhantomData,
        }
    }

    pub(crate) fn of_contract(_: &'c Context, contract: ContractId) -> Self {
        Self {
            contract: Some(contract),
            call: PhantomData,
            values: PhantomData,
        }
    }

    /// The value with this id, if there is one.
    pub fn get(&self, id: DocumentId) -> Result<Option<T>> {
        self.document(id)?.map(T::from_document).transpose()
    }

    fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        match ask(&HostRequest::GetDocument {
            contract_id: self.contract.map(Into::into),
            document_type: T::COLLECTION.into(),
            id: id.0,
        }) {
            HostResponse::Document(document) => Ok(document),
            _ => Err(Error::HOST),
        }
    }

    /// The value with this id, or [`Error::NOT_FOUND`].
    pub fn load(&self, id: DocumentId) -> Result<T> {
        self.get(id)?.ok_or(Error::NOT_FOUND)
    }

    /// Searches the values. The conditions have to follow an index of the type.
    ///
    /// Every index declared on the struct has a method of its own, which only offers what the
    /// index can answer.
    pub fn query(&self) -> Query<'c, T> {
        Query::new(self.contract, T::COLLECTION)
    }
}

/// The stored values of a type of this contract, to write.
///
/// Every write goes through the checks any transaction goes through, in the name of the
/// contract. The contract owns what it creates, and can only change what it owns.
pub struct DocumentsMut<'c, T> {
    stored: Documents<'c, T>,
    storage_payer: StoragePayer,
}

impl<'c, T> Deref for DocumentsMut<'c, T> {
    type Target = Documents<'c, T>;

    fn deref(&self) -> &Self::Target {
        &self.stored
    }
}

impl<'c, T: Persistent> DocumentsMut<'c, T> {
    pub(crate) fn new(ctx: &'c mut Context) -> Self {
        Self {
            stored: Documents::new(ctx),
            storage_payer: T::STORAGE_PAYER,
        }
    }

    /// Has somebody else pay for the storage of what is written through this. See
    /// [`StoragePayer`].
    pub fn paid_by(mut self, storage_payer: StoragePayer) -> Self {
        self.storage_payer = storage_payer;
        self
    }

    /// Stores a new value. Platform chooses its id.
    pub fn insert(&mut self, value: T) -> Result<DocumentId> {
        if !value.document_id().is_unsaved() {
            return Err(Error::HOST_MANAGED);
        }
        id(&HostRequest::CreateDocument {
            document_type: T::COLLECTION.into(),
            properties: value.into_properties(),
            storage_payer: self.storage_payer,
        })
    }

    /// Loads a value, changes it, and stores it again if `change` returns `Ok`.
    pub fn edit<R>(
        &mut self,
        id: DocumentId,
        change: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        let (mut value, revision) = self.load_to_edit(id)?;
        let result = change(&mut value)?;
        self.replace(id, revision, value)?;
        Ok(result)
    }

    /// A value, and the revision it has.
    pub(crate) fn load_to_edit(&self, id: DocumentId) -> Result<(T, Option<u64>)> {
        let document = self.document(id)?.ok_or(Error::NOT_FOUND)?;
        let revision = document.revision;
        Ok((T::from_document(document)?, revision))
    }

    /// Stores a value again. With the revision it was read at, the host refuses to write over a
    /// change made since.
    pub(crate) fn replace(
        &mut self,
        id: DocumentId,
        revision: Option<u64>,
        value: T,
    ) -> Result<()> {
        if value.document_id() != id {
            return Err(Error::HOST_MANAGED);
        }
        tell(&HostRequest::ReplaceDocument {
            document_type: T::COLLECTION.into(),
            id: id.0,
            revision,
            properties: value.into_properties(),
            storage_payer: self.storage_payer,
        })
    }

    /// Deletes a value.
    pub fn delete(&mut self, id: DocumentId) -> Result<()> {
        tell(&HostRequest::DeleteDocument {
            document_type: T::COLLECTION.into(),
            id: id.0,
        })
    }

    /// Gives a value to an identity, which owns it from then on.
    pub fn transfer(&mut self, id: DocumentId, recipient: Identifier) -> Result<()> {
        tell(&HostRequest::TransferDocument {
            document_type: T::COLLECTION.into(),
            id: id.0,
            recipient: recipient.0,
            storage_payer: self.storage_payer,
        })
    }
}

/// The one stored value of a type, to read.
pub struct Singleton<'c, T>(Documents<'c, T>);

impl<'c, T: Single> Singleton<'c, T> {
    pub(crate) fn new(ctx: &'c Context) -> Self {
        Self(Documents::new(ctx))
    }

    /// The value, if one was stored.
    pub fn get(&self) -> Result<Option<T>> {
        self.0.query().first()
    }

    /// The value, or the default of the type before one is stored.
    pub fn load(&self) -> Result<T> {
        Ok(self.get()?.unwrap_or_default())
    }
}

/// The one stored value of a type, to write.
pub struct SingletonMut<'c, T>(DocumentsMut<'c, T>);

impl<'c, T: Single> SingletonMut<'c, T> {
    pub(crate) fn new(ctx: &'c mut Context) -> Self {
        Self(DocumentsMut::new(ctx))
    }

    /// Has somebody else pay for the storage of what is written through this. See
    /// [`StoragePayer`].
    pub fn paid_by(self, storage_payer: StoragePayer) -> Self {
        Self(self.0.paid_by(storage_payer))
    }

    /// Changes the value, or the default of the type before one is stored, and stores it if
    /// `change` returns `Ok`.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut T) -> Result<R>) -> Result<R> {
        let mut value = Singleton(Documents::<T> { ..self.0.stored }).load()?;
        let id = value.document_id();
        let result = change(&mut value)?;
        if id.is_unsaved() {
            self.0.insert(value)?;
        } else {
            self.0.replace(id, None, value)?;
        }
        Ok(result)
    }
}
