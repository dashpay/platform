use dashvm_abi::Id;
use dashvm_validation::sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::NamedTempFile;
use wasmtime::Engine;

const CHECKSUM_BYTES: usize = 32;

/// The directory in which a node keeps the machine code it made of modules, so that it does not
/// compile them again after a restart. Everything in it can be made again from the code itself.
pub(crate) struct Artifacts {
    directory: PathBuf,
}

/// Tells an engine from every other whose machine code differs: another release, other settings,
/// another processor. An engine itself accepts the code of any release with its major version.
pub(crate) fn id_of(engine: &Engine) -> Id {
    struct Writer(Sha256);
    impl Hasher for Writer {
        fn write(&mut self, bytes: &[u8]) {
            self.0.update(bytes);
        }
        fn finish(&self) -> u64 {
            0
        }
    }
    let mut writer = Writer(Sha256::new());
    engine.precompile_compatibility_hash().hash(&mut writer);
    writer.0.finalize().into()
}

/// Names the machine code an engine makes of a module.
pub(crate) fn name_of(engine_id: &Id, wasm: &[u8]) -> Id {
    let mut digest = Sha256::new();
    digest.update(engine_id);
    digest.update(wasm);
    digest.finalize().into()
}

/// It is checked each time a call loads a module, so it is a fast one.
fn checksum_of(artifact: &[u8]) -> [u8; CHECKSUM_BYTES] {
    *blake3::hash(artifact).as_bytes()
}

impl Artifacts {
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        #[cfg(unix)]
        fs::set_permissions(
            directory,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        Ok(Self {
            directory: directory.to_path_buf(),
        })
    }

    /// What was kept under a name, unless it is missing or not what was written.
    pub(crate) fn read(&self, name: &Id) -> Option<Vec<u8>> {
        let mut artifact = fs::read(self.path(name)).ok()?;
        let (kept, checksum) = artifact.split_last_chunk::<CHECKSUM_BYTES>()?;
        let kept_bytes = (checksum_of(kept) == *checksum).then_some(kept.len())?;
        artifact.truncate(kept_bytes);
        Some(artifact)
    }

    /// Keeps machine code under a name. Whoever reads it finds all of it or none.
    pub(crate) fn save(&self, name: &Id, artifact: &[u8]) -> io::Result<()> {
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.write_all(artifact)?;
        file.write_all(&checksum_of(artifact))?;
        file.persist(self.path(name))?;
        Ok(())
    }

    /// Deletes what was kept before `time`, except under these names.
    pub(crate) fn retain(&self, names: &BTreeSet<Id>, time: SystemTime) -> io::Result<()> {
        let retained: BTreeSet<PathBuf> = names.iter().map(|name| self.path(name)).collect();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            if !retained.contains(&entry.path()) && entry.metadata()?.modified()? < time {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn path(&self, name: &Id) -> PathBuf {
        let name: String = name.iter().map(|byte| format!("{byte:02x}")).collect();
        self.directory.join(name)
    }
}
