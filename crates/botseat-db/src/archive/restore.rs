//! Exclusive publication of staged migration files. Roll back only paths created by this import.
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct RestoredFiles {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
}

impl Drop for RestoredFiles {
    fn drop(&mut self) {
        for file in self.files.drain(..) {
            let _ = fs::remove_file(file);
        }
        for dir in self.directories.drain(..).rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

impl RestoredFiles {
    pub fn commit(mut self) {
        self.files.clear();
        self.directories.clear();
    }

    fn ensure_dir(&mut self, path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
        if path.as_os_str().is_empty() {
            return Ok(());
        }
        if path.is_symlink() {
            return Err(io::Error::other("Destination is a symlink"));
        }
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            self.ensure_dir(parent, owner)?;
        }
        fs::create_dir(path)?;
        apply_owner(path, owner);
        self.directories.push(path.to_owned());
        Ok(())
    }

    pub fn restore(&mut self, src: &Path, dest: &Path) -> io::Result<u64> {
        let owner = destination_non_root_owner(dest);
        self.restore_with_owner(src, dest, owner)
    }

    fn restore_with_owner(
        &mut self,
        src: &Path,
        dest: &Path,
        owner: Option<(u32, u32)>,
    ) -> io::Result<u64> {
        if !src.try_exists()? {
            return Ok(0);
        }
        self.ensure_dir(dest, owner)?;
        let mut count = 0;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let target = dest.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                count += self.restore_with_owner(&entry.path(), &target, owner)?;
            } else if kind.is_file() {
                let mut source = File::open(entry.path())?;
                let mut file = File::create_new(&target)?;
                self.files.push(target.clone());
                io::copy(&mut source, &mut file)?;
                apply_owner(&target, owner);
                count += 1;
            } else {
                return Err(io::Error::other("Invalid migration file type"));
            }
        }
        Ok(count)
    }
}

#[cfg(unix)]
fn destination_non_root_owner(dest: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(dest).ok()?;
    let (uid, gid) = (meta.uid(), meta.gid());
    (uid != 0 || gid != 0).then_some((uid, gid))
}

#[cfg(not(unix))]
fn destination_non_root_owner(_dest: &Path) -> Option<(u32, u32)> {
    None
}

#[cfg(unix)]
fn apply_owner(path: &Path, owner: Option<(u32, u32)>) {
    if let Some((uid, gid)) = owner {
        let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
    }
}

#[cfg(not(unix))]
fn apply_owner(_path: &Path, _owner: Option<(u32, u32)>) {}

#[test]
fn conflict_rolls_back_created_files_and_directories_only() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(src.join("notes"), "source").unwrap();
    fs::write(dest.join("notes"), "keep").unwrap();
    {
        let mut guard = RestoredFiles::default();
        assert_eq!(guard.restore(&src, &dest.join("new/sub")).unwrap(), 1);
        assert_eq!(
            guard.restore(&src, &dest).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    assert!(!dest.join("new").exists());
    assert_eq!(fs::read_to_string(dest.join("notes")).unwrap(), "keep");
}
