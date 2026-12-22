//! Starts a contract from the template.

use anyhow::{ensure, Context, Result};
use clap::Args;
use std::fs;
use std::path::{absolute, PathBuf};

/// The files of a new contract. `{{name}}` stands for its name, and `{{…}}` in a manifest for
/// where a crate of the SDK comes from.
const TEMPLATE: [(&str, &str); 7] = [
    ("Cargo.toml", include_str!("../template/Cargo.toml.txt")),
    (
        "rust-toolchain.toml",
        include_str!("../template/rust-toolchain.toml.txt"),
    ),
    (".gitignore", "/target\n"),
    (
        "counter/Cargo.toml",
        include_str!("../template/counter/Cargo.toml.txt"),
    ),
    (
        "counter/src/lib.rs",
        include_str!("../template/counter/src/lib.rs"),
    ),
    (
        "tests/Cargo.toml",
        include_str!("../template/tests/Cargo.toml.txt"),
    ),
    (
        "tests/src/lib.rs",
        include_str!("../template/tests/src/lib.rs"),
    ),
];

#[derive(Args)]
pub struct New {
    /// The directory to make
    path: PathBuf,
    /// What the generated clients call the contract [default: the name of the directory]
    #[arg(long)]
    name: Option<String>,
    /// The `packages` directory of a checkout of the Platform repository, to take the SDK from
    /// [default: the release this program is of]
    #[arg(long)]
    sdk: Option<PathBuf>,
}

impl New {
    pub fn run(self) -> Result<()> {
        ensure!(
            !self.path.exists(),
            "{} exists already",
            self.path.display()
        );
        let name = match self.name {
            Some(name) => name,
            None => self
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .context("the directory has no name, so give the contract one with --name")?
                .to_string(),
        };
        let sdk = self.sdk.map(absolute).transpose()?;
        let source = |package: &str| match &sdk {
            Some(packages) => format!("path = {:?}", packages.join(package)),
            None => format!(
                "git = \"https://github.com/dashpay/platform\", tag = \"v{}\"",
                env!("CARGO_PKG_VERSION")
            ),
        };
        for (file, text) in TEMPLATE {
            let text = text
                .replace("{{name}}", &name)
                .replace("{{sdk}}", &source("rs-dash-sdk-contract"))
                .replace("{{test}}", &source("rs-dash-contract-test"));
            let path = self.path.join(file);
            if let Some(directory) = path.parent() {
                fs::create_dir_all(directory)
                    .with_context(|| format!("{} cannot be made", directory.display()))?;
            }
            fs::write(&path, text)
                .with_context(|| format!("{} cannot be written", path.display()))?;
        }
        eprintln!(
            "made {}. `cargo dash-contract test` in it builds the contract and runs its tests",
            self.path.display()
        );
        Ok(())
    }
}
