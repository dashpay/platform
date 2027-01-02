use crate::error::NodeFault;
use crate::runtime::CompiledModule;
use dashvm_abi::manifest::Manifest;
use dashvm_abi::Id;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Compiled modules of one version, bound the way its manifest binds them.
pub struct Program {
    pub(crate) modules: BTreeMap<String, ProgramModule>,
}

pub(crate) struct ProgramModule {
    pub(crate) code: Arc<CompiledModule>,
    pub(crate) exports: BTreeSet<String>,
    pub(crate) dependencies: BTreeSet<String>,
}

impl Program {
    /// Binds a module of a version, and those it can call directly or through others.
    ///
    /// # Parameters
    /// - `compiled`: finds a module by the hash of its canonical bytes.
    pub fn new<E: From<NodeFault>>(
        manifest: &Manifest,
        entry: &str,
        mut compiled: impl FnMut(Id) -> Result<Arc<CompiledModule>, E>,
    ) -> Result<Self, E> {
        let mut modules = BTreeMap::new();
        let mut waiting = vec![entry];
        while let Some(name) = waiting.pop() {
            if modules.contains_key(name) {
                continue;
            }
            let module = manifest
                .module(name)
                .ok_or_else(|| NodeFault(format!("the version has no module {name}")))?;
            let bound = ProgramModule {
                code: compiled(module.code_hash)?,
                exports: module.exports.iter().cloned().collect(),
                dependencies: module.dependencies.iter().cloned().collect(),
            };
            modules.insert(name.to_string(), bound);
            waiting.extend(module.dependencies.iter().map(String::as_str));
        }
        Ok(Self { modules })
    }
}
