use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::log::LogStore;

/// The log in a directory, with a file for each height.
pub struct FileLogs {
    directory: PathBuf,
    current: Option<File>,
    /// Whether the directory still has to be synced for the current file to be found again.
    is_new: bool,
}

impl FileLogs {
    /// Opens the log in a directory, which is made when it is not there.
    pub fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        Ok(Self {
            directory: directory.to_path_buf(),
            current: None,
            is_new: false,
        })
    }

    fn path(&self, height: i64) -> PathBuf {
        self.directory.join(format!("{height:020}.log"))
    }

    /// Where the log of a directory looks for [`LogStore::handover`].
    pub fn handover_path(directory: &Path, height: i64) -> PathBuf {
        directory.join(format!("{height:020}.handover"))
    }
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl LogStore for FileLogs {
    fn read(&mut self, height: i64) -> io::Result<Option<Vec<u8>>> {
        read(&self.path(height))
    }

    fn handover(&mut self, height: i64) -> io::Result<Option<Vec<u8>>> {
        read(&Self::handover_path(&self.directory, height))
    }

    fn create(&mut self, height: i64) -> io::Result<()> {
        self.current = Some(File::create(self.path(height))?);
        self.is_new = true;
        Ok(())
    }

    fn resume(&mut self, height: i64, length: usize) -> io::Result<()> {
        let file = OpenOptions::new().append(true).open(self.path(height))?;
        file.set_len(length as u64)?;
        self.current = Some(file);
        self.is_new = false;
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.current {
            Some(file) => file.write_all(bytes),
            None => Err(io::Error::other("no file of the log is open")),
        }
    }

    fn sync(&mut self) -> io::Result<()> {
        if let Some(file) = &self.current {
            file.sync_data()?;
        }
        if std::mem::take(&mut self.is_new) {
            File::open(&self.directory)?.sync_all()?;
        }
        Ok(())
    }

    fn remove_below(&mut self, height: i64) -> io::Result<()> {
        for entry in fs::read_dir(&self.directory)? {
            let path = entry?.path();
            let number = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split_once('.'))
                .filter(|(_, extension)| ["log", "handover"].contains(extension))
                .and_then(|(name, _)| name.parse::<i64>().ok());
            if number.is_some_and(|number| number < height) {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
