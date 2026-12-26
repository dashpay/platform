use std::io;
use std::path::PathBuf;

/// Generates the types of Tenderdash v3.0.0-dev.1's messages from the files `proto/update.py` copied.
fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=proto");
    let files: Vec<PathBuf> = [
        "abci",
        "blocksync",
        "consensus",
        "crypto",
        "libs/bits",
        "mempool",
        "p2p",
        "state",
        "statesync",
        "types",
        "version",
    ]
    .iter()
    .map(|package| std::fs::read_dir(format!("proto/tendermint/{package}")))
    .collect::<io::Result<Vec<_>>>()?
    .into_iter()
    .flatten()
    .map(|entry| entry.map(|entry| entry.path()))
    .collect::<io::Result<_>>()?;
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(io::Error::other)?);
    prost_build::Config::new()
        .include_file("tenderdash.rs")
        .enable_type_names()
        .file_descriptor_set_path(out.join("descriptors.bin"))
        .compile_protos(&files, &["proto"])
}
