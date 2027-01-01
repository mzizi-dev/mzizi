//! Project-only output ownership. A previous manifest is a list of the exact
//! generated paths and content identities; only unchanged stale generated
//! files are removed. Never traverse symlink children or arbitrary paths.

use super::{Package, RunError};
use crate::hash::sha256;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const MANIFEST: &str = "mz-manifest.txt";
const HEADER: &str = "mz-generated-files-v1";

fn digest(bytes: &[u8]) -> String {
    sha256(bytes).to_hex()
}

pub(super) fn render(files: &[(String, String)]) -> String {
    let mut sorted: Vec<_> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut text = format!("{HEADER}\n");
    for (path, contents) in sorted {
        text.push_str(&format!("{}\t{path}\n", digest(contents.as_bytes())));
    }
    text
}

fn fail(message: impl Into<String>) -> RunError {
    RunError::Io(message.into())
}

fn valid_generated_path(path: &str) -> bool {
    if matches!(
        path,
        "Cargo.toml" | "src/main.rs" | "src/lib.rs" | "src/modules/main.rs" | "src/modules/lib.rs"
    ) {
        return true;
    }
    let Some(name) = path
        .strip_prefix("src/")
        .and_then(|s| s.strip_suffix(".rs"))
    else {
        return false;
    };
    !name.is_empty()
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && name != "lib"
}

fn parse(text: &str) -> Result<BTreeMap<String, String>, RunError> {
    let mut result = BTreeMap::new();
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(fail(
            "unrecognized generated-file manifest; refusing to overwrite it",
        ));
    }
    for line in lines {
        let (hash, path) = line
            .split_once('\t')
            .ok_or_else(|| fail("malformed generated-file manifest"))?;
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !valid_generated_path(path)
            || result.insert(path.to_owned(), hash.to_owned()).is_some()
        {
            return Err(fail("invalid or duplicate generated-file manifest entry"));
        }
    }
    Ok(result)
}

/// The output root is explicitly selected by the caller. Its descendants
/// must be actual directories/files, never symlinks, devices or directories
/// at the final file path. This preflight does not mutate the file system.
fn checked_path(root: &Path, rel: &str) -> Result<PathBuf, RunError> {
    if rel != MANIFEST && !valid_generated_path(rel) {
        return Err(fail(format!("invalid generated path {rel}")));
    }
    let parts: Vec<_> = rel.split('/').collect();
    let mut current = root.to_owned();
    for (i, part) in parts.iter().enumerate() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                let good = if i + 1 == parts.len() {
                    metadata.file_type().is_file()
                } else {
                    metadata.file_type().is_dir()
                };
                if !good {
                    return Err(fail(format!(
                        "refusing nonregular generated output path {}",
                        current.display()
                    )));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail(format!("cannot inspect {}: {e}", current.display()))),
        }
    }
    Ok(current)
}
fn read(path: &Path) -> Result<Option<Vec<u8>>, RunError> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fail(format!("cannot read {}: {e}", path.display()))),
    }
}

fn write_changed(path: &Path, data: &[u8]) -> Result<(), RunError> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if read(path)?.as_deref() == Some(data) {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| fail("generated path has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|e| fail(format!("cannot create {}: {e}", parent.display())))?;
    // Replace the directory entry rather than modifying an existing inode:
    // an otherwise identical generated file may have an unrelated hard link.
    let (temp, mut output) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".mz-output-{}-{n}", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(format!("cannot create temporary output: {e}"))),
        }
    };
    let result = output.write_all(data).and_then(|()| output.sync_all());
    drop(output);
    let result = result.and_then(|()| fs::rename(&temp, path));
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(fail(format!("cannot write {}: {e}", path.display())));
    }
    Ok(())
}

/// Validate the old and new inventories before writing, and delete only
/// unmodified stale generated Rust files. Existing foreign/edited output
/// is never overwritten. No directory is recursively deleted.
pub(super) fn write_project(pkg: &Package, dir: &Path) -> Result<(), RunError> {
    let manifest_path = checked_path(dir, MANIFEST)?;
    let old = match read(&manifest_path)? {
        Some(bytes) => {
            parse(std::str::from_utf8(&bytes).map_err(|_| fail("invalid manifest encoding"))?)?
        }
        None => BTreeMap::new(),
    };
    let mut new_files = BTreeMap::new();
    let mut manifest = None;
    for (path, text) in &pkg.files {
        if path == MANIFEST {
            if manifest.replace(text.as_str()).is_some() {
                return Err(fail("duplicate generated manifest"));
            }
        } else if !valid_generated_path(path)
            || new_files.insert(path.as_str(), text.as_str()).is_some()
        {
            return Err(fail("invalid or duplicated generated file"));
        }
    }
    let manifest = manifest.ok_or_else(|| fail("missing generated manifest"))?;
    let new = parse(manifest)?;
    if new.len() != new_files.len()
        || new_files
            .iter()
            .any(|(path, text)| new.get(*path) != Some(&digest(text.as_bytes())))
    {
        return Err(fail("generated manifest does not match package contents"));
    }
    // Preflight every target, even stale ones: no partial writes on invalid
    // paths or edited files that would be overwritten.
    let mut writes = Vec::new();
    for (rel, text) in new_files {
        let path = checked_path(dir, rel)?;
        if let Some(existing) = read(&path)?
            && existing != text.as_bytes()
            && old.get(rel) != Some(&digest(&existing))
        {
            return Err(fail(format!(
                "refusing to overwrite unrelated or edited output {}",
                path.display()
            )));
        }
        writes.push((path, text));
    }
    let mut stale = Vec::new();
    for (rel, hash) in old {
        if !new.contains_key(&rel) {
            let path = checked_path(dir, &rel)?;
            if let Some(existing) = read(&path)?
                && existing.starts_with(b"// Generated by mz from ")
                && digest(&existing) == hash
            {
                stale.push(path);
            }
        }
    }
    for (path, text) in writes {
        write_changed(&path, text.as_bytes())?;
    }
    for path in stale {
        fs::remove_file(&path)
            .map_err(|e| fail(format!("cannot clean stale output {}: {e}", path.display())))?;
    }
    write_changed(&manifest_path, manifest.as_bytes())
}
