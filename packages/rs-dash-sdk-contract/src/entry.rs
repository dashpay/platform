//! What stands between an exported function and the function a contract's author wrote.

use crate::context::Context;
use crate::declare::{ArgumentSpec, EntrySpec, MethodSpec, Type};
use crate::documents::{Documents, DocumentsMut, Persistent};
use crate::error::{Error, Result};
use crate::identifier::DocumentId;
use crate::value::ContractType;
use alloc::string::String;
use alloc::vec::{IntoIter, Vec};
use dashvm_abi::value::Value;

/// What an entry returns.
pub trait Outcome {
    /// The value of an entry that did not refuse its call.
    type Value: ContractType;
}

impl<T: ContractType, E: Into<Error>> Outcome for core::result::Result<T, E> {
    type Value = T;
}

/// The arguments of a call, in order.
pub struct Arguments(IntoIter<Value>);

impl Arguments {
    /// The arguments of a call.
    pub fn new(values: Vec<Value>) -> Self {
        Self(values.into_iter())
    }

    /// Takes the next argument. One that is missing has no value.
    pub fn take<T: ContractType>(&mut self) -> Result<T> {
        T::from_value(self.0.next().unwrap_or(Value::Null)).map_err(|_| Error::ARGUMENTS)
    }

    /// Refuses arguments the method does not take.
    pub fn end(mut self) -> Result<()> {
        match self.0.next() {
            None => Ok(()),
            Some(_) => Err(Error::ARGUMENTS),
        }
    }
}

/// Calls a method of a stored value. It is not written back.
pub fn read<T: Persistent, R>(
    ctx: &mut Context,
    id: DocumentId,
    method: impl FnOnce(&T, &mut Context) -> Result<R>,
) -> Result<R> {
    let receiver = Documents::<T>::new(ctx).load(id)?;
    method(&receiver, ctx)
}

/// Calls a method of a stored value, and writes the value back if it succeeds. The host refuses
/// that when the method changed the same stored value by its id as well.
pub fn edit<T: Persistent, R>(
    ctx: &mut Context,
    id: DocumentId,
    method: impl FnOnce(&mut T, &mut Context) -> Result<R>,
) -> Result<R> {
    let (mut receiver, revision) = DocumentsMut::<T>::new(ctx).load_to_edit(id)?;
    let result = method(&mut receiver, ctx)?;
    DocumentsMut::<T>::new(ctx).replace(id, revision, receiver)?;
    Ok(result)
}

/// Describes an entry.
pub fn describe(
    name: &str,
    method: Option<MethodSpec>,
    arguments: &[(&str, Type)],
    returns: Type,
    read_only: bool,
) -> EntrySpec {
    EntrySpec {
        name: String::from(name),
        method,
        arguments: arguments
            .iter()
            .map(|(name, ty)| ArgumentSpec {
                name: String::from(*name),
                ty: ty.clone(),
            })
            .collect(),
        returns,
        read_only,
    }
}

#[cfg(target_arch = "wasm32")]
pub use exported::{declare, run, Incoming};

#[cfg(target_arch = "wasm32")]
mod exported {
    use super::Arguments;
    use crate::context::Context;
    use crate::declare::Declaration;
    use crate::error::{Error, Result};
    pub use crate::host::transport::Incoming;
    use crate::host::transport::{answer, reject};
    use crate::value::ContractType;
    use bincode::Encode;
    use dashvm_abi::codec::{decode, encode};

    /// Runs an entry: decodes its arguments, and hands its result or its error to the host.
    pub fn run<T: ContractType>(
        arguments: Incoming,
        entry: impl FnOnce(&mut Context, Arguments) -> Result<T>,
    ) {
        let result = decode(&arguments.read())
            .map_err(|_| Error::ARGUMENTS)
            .and_then(|arguments| entry(&mut Context::new(), Arguments::new(arguments)));
        match result {
            Ok(value) => finish(&value.into_value()),
            Err(error) => reject(&error),
        }
    }

    /// Hands a declaration to the build tool.
    pub fn declare(declaration: Declaration) {
        finish(&declaration);
    }

    pub(crate) fn finish(value: &impl Encode) {
        match encode(value) {
            Ok(bytes) => answer(&bytes),
            Err(_) => reject(&Error::UNEXPECTED_VALUE),
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use exported::finish;
