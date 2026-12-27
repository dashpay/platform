use crate::block::block_info::BlockInfo;
use crate::data_contract::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Generation 3 (protocol version 16): the rules of generation 2, in its order, read from
    /// the typed definitions of the two contracts where both are held as definitions
    /// ([`DataContract::validate_update_from_definitions`]), with no JSON schema written.
    ///
    /// From protocol version 16 the contract an update carries is built from definitions, and
    /// a contract held as definitions is stored as them, so both are held as definitions for
    /// every contract registered or updated from that version on.
    ///
    /// A contract stored before protocol version 16 is read back holding JSON schemas, and is
    /// stored with them again by whatever stores it without an update (a token configuration
    /// update). Its update is judged by generation 2, as it was: against the schemas the
    /// definitions of the contract the update carries write back to, which are written here.
    /// Generation 2 also
    /// refuses an update of a stored schema that names a key twice, which only a stored
    /// schema can do. The stored schemas are read with each integer property naming the type
    /// it is stored as ([`DataContract::naming_integer_types`]), as the contract an update
    /// carries names it: an update keeps an integer property by naming the type it has. This case ends when the contracts stored before protocol version 16
    /// are rewritten as definitions, at which point generation 2 is no longer reached from
    /// here.
    ///
    /// # Which contract a client checks an update against
    ///
    /// The verdict depends on the form the receiver is held in. A contract fetched with a
    /// proof at protocol version 16 is held as definitions, as the node holds it, and is
    /// judged by the typed rules. The same contract rebuilt from JSON, or read from the format
    /// version 1 bytes a query without proof answers with, is held as schemas and judged by
    /// generation 2. The two verdicts can differ on updates generation 2 cannot judge as the
    /// node does, since it reads schemas where the node reads definitions. For a check before
    /// sending an update, the contract fetched with a proof is the authoritative receiver.
    #[inline(always)]
    pub(super) fn validate_update_v3(
        &self,
        new_data_contract: &DataContract,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match (
            self.held_definitions(),
            new_data_contract.held_definitions(),
        ) {
            (Some(definitions), Some(new_definitions)) => self.validate_update_from_definitions(
                definitions,
                new_data_contract,
                new_definitions,
                block_info,
                platform_version,
            ),
            // A node never holds the two this way: the contract an update carries is built
            // from definitions. A client does, checking a contract it built from JSON against
            // one it fetched before it sends the update. The transition it then builds carries
            // the definitions its schemas read as, so the check judges those, as the node
            // will. A schema that reads as no definition is one no transition carries, and is
            // left to generation 2 for a verdict on the schemas
            (Some(definitions), None) => {
                let carried = new_data_contract.holding_definitions(platform_version);
                match carried
                    .as_ref()
                    .and_then(|carried| Some((carried, carried.held_definitions()?)))
                {
                    Some((carried, new_definitions)) => self.validate_update_from_definitions(
                        definitions,
                        carried,
                        new_definitions,
                        block_info,
                        platform_version,
                    ),
                    None => {
                        self.validate_update_v2(new_data_contract, block_info, platform_version)
                    }
                }
            }
            // The stored schemas say `"type": "integer"` where the contract an update carries,
            // built from definitions, names the type each integer property is stored as. The
            // update is judged against the stored contract with those types named, so that a
            // property naming the type it has is the property unchanged, and one naming
            // another type is a change of type, refused as one always was. The names are
            // held to the types the stored contract's documents are stored as
            // (`naming_stored_integer_types`), so a name is never one a document was not
            // stored under. A stored contract whose integer types cannot be named so is
            // judged as it is stored, where a property that names any type is a change.
            //
            // The rewrite of stored contracts keeps a contract as schemas where naming would
            // give a range to a value that is never stored (a transient integer, a
            // `contains` reading a definition): nobody asked for that rewrite, so it changes
            // nothing a contract accepts. An update is the owner's own, and names those
            // types too, on purpose: a definition names every integer property, a transient
            // one included, so refusing the name here would leave such a contract with no
            // update it could ever make. No stored value is read otherwise for it
            (None, Some(_)) => match self.naming_stored_integer_types(platform_version) {
                Ok(named) => {
                    named.validate_update_v2(new_data_contract, block_info, platform_version)
                }
                Err(_) => self.validate_update_v2(new_data_contract, block_info, platform_version),
            },
            // Two contracts held as schemas, which a node never holds: a client checking one
            // it built from JSON against one it read as JSON. The transition it then builds
            // carries definitions, which name the type of each integer property, so both are
            // judged with those types named, as the node will judge them: a schema that
            // says `"type": "integer"` beside one that names the type the first is stored as
            // declares the same property. A contract whose integer types cannot be named is
            // judged as it is written
            (None, None) => {
                let named = self.naming_stored_integer_types(platform_version).ok();
                let new_named = new_data_contract
                    .naming_integer_types(platform_version)
                    .ok();
                named.as_ref().unwrap_or(self).validate_update_v2(
                    new_named.as_ref().unwrap_or(new_data_contract),
                    block_info,
                    platform_version,
                )
            }
        }
    }
}
