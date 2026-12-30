//! Packing local files into one byte stream, and back.

use anyhow::{Context, Result, bail};
use sfs_core::index::{self, File as Entry};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// A local file and the path it is stored under.
#[derive(Debug, PartialEq)]
pub struct Input {
    pub local: PathBuf,
    pub path: String,
}

/// Lists all files at or below `roots`. Each root is stored under its own name,
/// below `prefix`.
pub fn collect(roots: &[PathBuf], prefix: &str) -> Result<Vec<Input>> {
    let prefix = prefix.trim_matches('/');
    let mut out = Vec::new();
    for root in roots {
        let full = root
            .canonicalize()
            .with_context(|| format!("cannot open {}", root.display()))?;
        let name = full
            .file_name()
            .context("cannot store the root directory")?;
        walk(&full, &join(prefix, utf8(name)?), &mut out)?;
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    if let Some(pair) = out.windows(2).find(|p| p[0].path == p[1].path) {
        bail!("two files would be stored as {}", pair[0].path);
    }
    for input in &out {
        index::check_path(&input.path)?;
    }
    Ok(out)
}

fn utf8(name: &std::ffi::OsStr) -> Result<&str> {
    name.to_str()
        .with_context(|| format!("{name:?} is not valid UTF-8"))
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_owned()
    } else {
        format!("{a}/{b}")
    }
}

fn walk(local: &Path, path: &str, out: &mut Vec<Input>) -> Result<()> {
    let kind = fs::symlink_metadata(local)?.file_type();
    if kind.is_dir() {
        for entry in fs::read_dir(local)? {
            let entry = entry?;
            let name = entry.file_name();
            walk(&entry.path(), &join(path, utf8(&name)?), out)?;
        }
    } else if kind.is_file() {
        out.push(Input {
            local: local.to_owned(),
            path: path.to_owned(),
        });
    } else {
        eprintln!("skipping {}: not a regular file", local.display());
    }
    Ok(())
}

/// Reads all inputs back to back and notes where each one ended up. Lengths are
/// taken from what was read, so a file that grows meanwhile does no harm.
pub struct Packer {
    inputs: std::vec::IntoIter<Input>,
    current: Option<File>,
    pub entries: Vec<(String, Entry)>,
    offset: u64,
}

impl Packer {
    pub fn new(inputs: Vec<Input>) -> Self {
        Self {
            inputs: inputs.into_iter(),
            current: None,
            entries: Vec::new(),
            offset: 0,
        }
    }
}

impl Read for Packer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if let (Some(file), Some((_, entry))) = (&mut self.current, self.entries.last_mut()) {
                let n = file.read(buf)?;
                if n > 0 {
                    entry.len += n as u64;
                    self.offset += n as u64;
                    return Ok(n);
                }
            }
            let Some(input) = self.inputs.next() else {
                return Ok(0);
            };
            let explain =
                |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", input.local.display()));
            let file = File::open(&input.local).map_err(explain)?;
            let mode = file.metadata()?.permissions().mode();
            self.entries.push((
                input.path,
                Entry {
                    object: 0,
                    offset: self.offset,
                    len: 0,
                    executable: mode & 0o100 != 0,
                },
            ));
            self.current = Some(file);
        }
    }
}

/// Where each file will be written. Fails before anything is written if a file
/// is in the way.
pub fn plan<'a>(
    files: impl Iterator<Item = (&'a str, &'a Entry)>,
    requested: &str,
    dest: &Path,
    force: bool,
) -> Result<Vec<(PathBuf, Entry)>> {
    // `get a/b` creates `b`, as a copy would.
    let requested = requested.trim_matches('/');
    let strip = requested.rfind('/').map_or(0, |i| i + 1);
    let mut out = Vec::new();
    for (path, entry) in files {
        index::check_path(path)?;
        let target = dest.join(&path[strip..]);
        if !force && target.symlink_metadata().is_ok() {
            bail!(
                "{} already exists, use --force to replace it",
                target.display()
            );
        }
        out.push((target, entry.clone()));
    }
    Ok(out)
}

/// Cuts files out of a decrypted object.
pub fn unpack(object: &mut File, files: &[(PathBuf, Entry)]) -> Result<()> {
    for (target, entry) in files {
        let dir = target.parent().context("no parent directory")?;
        fs::create_dir_all(dir)?;
        object.seek(SeekFrom::Start(entry.offset))?;
        let mut file = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(if entry.executable {
                0o777
            } else {
                0o666
            }))
            .tempfile_in(dir)?;
        let copied = io::copy(&mut object.take(entry.len), &mut file)?;
        if copied != entry.len {
            bail!("{} is cut short", target.display());
        }
        file.flush()?;
        file.persist(target)
            .with_context(|| format!("cannot write {}", target.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub/empty")).unwrap();
        fs::write(src.join("a"), b"hello").unwrap();
        fs::write(src.join("none"), b"").unwrap();
        fs::write(src.join("sub/run"), vec![9; 100_000]).unwrap();
        fs::set_permissions(src.join("sub/run"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", src.join("link")).unwrap();

        let inputs = collect(std::slice::from_ref(&src), "/backup/").unwrap();
        let paths: Vec<&str> = inputs.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            ["backup/src/a", "backup/src/none", "backup/src/sub/run"]
        );
        assert!(collect(&[src.clone(), src.clone()], "").is_err());

        let mut packer = Packer::new(inputs);
        let mut object = tempfile::tempfile().unwrap();
        assert_eq!(io::copy(&mut packer, &mut object).unwrap(), 100_005);
        let entries = packer.entries;

        let dest = tmp.path().join("out");
        let files = || entries.iter().map(|(p, e)| (p.as_str(), e));
        let planned = plan(files(), "backup/src", &dest, false).unwrap();
        unpack(&mut object, &planned).unwrap();
        assert_eq!(fs::read(dest.join("src/a")).unwrap(), b"hello");
        assert_eq!(fs::read(dest.join("src/none")).unwrap(), b"");
        let run = dest.join("src/sub/run");
        assert_eq!(fs::read(&run).unwrap(), vec![9; 100_000]);
        assert!(fs::metadata(&run).unwrap().permissions().mode() & 0o100 != 0);
        let a = fs::metadata(dest.join("src/a")).unwrap();
        assert!(a.permissions().mode() & 0o111 == 0);

        assert!(plan(files(), "backup/src", &dest, false).is_err());
        assert!(plan(files(), "backup/src", &dest, true).is_ok());
    }
}
