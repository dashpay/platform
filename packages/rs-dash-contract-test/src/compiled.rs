//! Runs the built modules in the engine of the network.

use crate::memory::{MemoryHost, Refusal};
use dash_contract_build::Package;
use dash_sdk_contract::value::{ContractType, Value};
use dashvm::abi::codec::{decode, encode};
use dashvm::abi::host::{HostRequest, HostResponse};
use dashvm::abi::manifest::{Manifest, Method};
use dashvm::abi::predicate::{PredicateInput, PredicateOutput};
use dashvm::abi::Id;
use dashvm::validation::{prepare_module, Profile};
use dashvm::{
    Budget, CompiledModule, Host, NodeFault, Program, Refused, Runtime, RuntimeLimits, Stop,
};
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;
use std::sync::Arc;
use thiserror::Error;

/// The modules of a package, compiled for this machine.
pub struct Compiled {
    runtime: Runtime,
    modules: BTreeMap<Id, Arc<CompiledModule>>,
    manifest: Manifest,
    platform_version: &'static PlatformVersion,
}

/// What a call returned.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer<T> {
    /// The value.
    pub value: T,
    /// The computation units the code used. The network adds those of its reads and writes.
    pub units: u64,
}

/// Why a call failed.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum Failure {
    /// The manifest does not allow the call, so no code ran.
    #[error("the call is not allowed: {0}")]
    NotAllowed(&'static str),
    /// The contract refused it.
    #[error("{message} (code {code})")]
    Rejected {
        /// The code of the contract's error.
        code: u32,
        /// Its message.
        message: String,
    },
    /// The host refused something the code asked for.
    #[error("the host refuses: {0}")]
    Refused(Refusal),
    /// The code could not go on.
    #[error("{0}")]
    Stopped(dashvm::Failure),
}

struct Requests<'h> {
    host: &'h mut MemoryHost,
    read_only: bool,
    refusal: Option<Refusal>,
}

impl Host for Requests<'_> {
    fn request(&mut self, request: HostRequest, _: &mut Budget) -> Result<HostResponse, Refused> {
        let answer = if self.read_only && request.writes() {
            Err(ContractRequestRefusal::ReadOnly.into())
        } else {
            self.host.answer(request)
        };
        answer.map_err(|refusal| {
            self.refusal = Some(refusal);
            Refused
        })
    }
}

impl Compiled {
    /// Compiles a package.
    pub fn new(package: &Package) -> Self {
        let platform_version = PlatformVersion::get(package.protocol_version)
            .expect("expected the protocol version of a package");
        let profile = Profile::of(platform_version).expect("expected smart contracts to be active");
        let runtime = Runtime::new().expect("expected the engine to start");
        let modules = package
            .modules
            .values()
            .map(|module| {
                let prepared = prepare_module(&module.code, &profile)
                    .expect("expected a module to be admitted");
                let compiled = runtime
                    .compile(&prepared)
                    .expect("expected a module to compile");
                (module.hash, compiled)
            })
            .collect();
        Self {
            runtime,
            modules,
            manifest: package.manifest.clone(),
            platform_version,
        }
    }

    /// Calls a method, if its declaration lets this caller do so with these deposits. If the
    /// call fails, what it changed is undone.
    pub fn call<T: ContractType>(
        &self,
        host: &mut MemoryHost,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Answer<T>, Failure> {
        let method = self
            .manifest
            .method(method)
            .unwrap_or_else(|| panic!("the contract has no method {method}"));
        let called = allow(host, method).and_then(|()| {
            let mut state = host.begin_call(Some(method));
            let answer = self.answer(&mut state, method, arguments)?;
            Ok((answer, state))
        });
        let (answer, state) = match called {
            Ok((answer, state)) => (Ok(answer), Some(state)),
            Err(failure) => (Err(failure), None),
        };
        host.end_call(state);
        answer
    }

    fn answer<T: ContractType>(
        &self,
        host: &mut MemoryHost,
        method: &Method,
        arguments: Vec<Value>,
    ) -> Result<Answer<T>, Failure> {
        let units = self
            .platform_version
            .system_limits
            .smart_contracts
            .as_ref()
            .expect("expected smart contracts to be active")
            .call
            .max_units;
        let arguments = encode(&arguments).expect("expected arguments to encode");
        let requests = Requests {
            host,
            read_only: false,
            refusal: None,
        };
        let (returned, units) =
            self.run(requests, &method.module, &method.export, arguments, units)?;
        let value = decode(&returned)
            .ok()
            .and_then(|value| T::from_value(value).ok())
            .unwrap_or_else(|| panic!("{} returned a value of another type", method.name));
        Ok(Answer { value, units })
    }

    /// Asks the predicate that guards a write whether it may happen.
    pub fn judge(
        &self,
        host: &MemoryHost,
        write: &PredicateInput,
    ) -> Result<Answer<PredicateOutput>, Failure> {
        let predicate = self
            .manifest
            .predicate(&write.document_type, write.action)
            .unwrap_or_else(|| {
                panic!(
                    "nothing guards {:?} of {}",
                    write.action, write.document_type
                )
            });
        let input = encode(write).expect("expected a write to encode");
        let requests = Requests {
            host: &mut host.clone(),
            read_only: true,
            refusal: None,
        };
        let (answer, units) = self.run(
            requests,
            &predicate.module,
            &predicate.export,
            input,
            predicate.max_units,
        )?;
        let value = decode(&answer).expect("expected the answer of a predicate");
        Ok(Answer { value, units })
    }

    fn run(
        &self,
        mut requests: Requests,
        module: &str,
        export: &str,
        arguments: Vec<u8>,
        units: u64,
    ) -> Result<(Vec<u8>, u64), Failure> {
        let limits = RuntimeLimits::of(self.platform_version);
        let budget = Budget::of(self.platform_version, units);
        let (limits, mut budget) = limits
            .zip(budget)
            .expect("expected smart contracts to be active");
        let program = Program::new(&self.manifest, module, |hash| {
            Ok::<_, NodeFault>(self.modules[&hash].clone())
        })
        .expect("expected the modules of a package to belong together");
        let result = self.runtime.run(
            &Arc::new(program),
            module,
            export,
            arguments,
            &limits,
            &mut budget,
            &mut requests,
        );
        match (result, requests.refusal) {
            (Ok(returned), _) => Ok((returned, units - budget.units)),
            (Err(Stop::Failure(dashvm::Failure::Rejected { code, message })), _) => {
                Err(Failure::Rejected { code, message })
            }
            (Err(Stop::Failure(failure)), _) => Err(Failure::Stopped(failure)),
            (Err(Stop::Refused(_)), Some(refusal)) => Err(Failure::Refused(refusal)),
            (Err(stop), _) => panic!("the engine failed: {stop}"),
        }
    }
}

/// Holds a call to what the declaration of the method allows.
fn allow(host: &MemoryHost, method: &Method) -> Result<(), Failure> {
    if !method.callers.include(&host.context.caller) {
        return Err(Failure::NotAllowed("the method is not open to this caller"));
    }
    if host.frozen && !method.while_frozen {
        return Err(Failure::NotAllowed("the contract is frozen"));
    }
    let deposits = &host.context.deposits;
    if !deposits
        .iter()
        .all(|deposit| method.deposits.take(&deposit.asset))
    {
        return Err(Failure::NotAllowed("the method does not take the deposit"));
    }
    Ok(())
}
