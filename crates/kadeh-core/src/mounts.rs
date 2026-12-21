//! Host folders mounted into a bottle as Wine drives (`dosdevices/<letter>:` symlinks).
//!
//! The mounts live in `bottle.toml` (`mounts`, letter -> canonical host path). [`sync`]
//! makes the prefix match them; it runs on every change and before every launch, so a
//! `bottle reset` (which drops the links) heals on the next run. The sandbox profile allows
//! each mounted path read/write and nothing else outside the bottle.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::util;
use crate::{Error, Result};

/// Drive letter from `d`, `D`, `d:` or `D:`. `c` (the prefix) and `z` (the host root,
/// removed on purpose) are refused.
pub fn parse_drive(s: &str) -> Result<char> {
    let t = s.strip_suffix(':').unwrap_or(s);
    let mut chars = t.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(Error::InvalidArgument(format!("drive {s:?}: expected a letter such as D or D:")));
    };
    let c = c.to_ascii_lowercase();
    if !c.is_ascii_lowercase() {
        return Err(Error::InvalidArgument(format!("drive {s:?}: expected a letter such as D or D:")));
    }
    if c == 'c' || c == 'z' {
        return Err(Error::InvalidArgument(format!(
            "drive {}: is reserved (C: is the bottle, Z: would expose the whole Mac)",
            c.to_ascii_uppercase()
        )));
    }
    Ok(c)
}

/// The host path for a mount: absolute, existing directory, symlinks resolved (Seatbelt
/// matches real paths, e.g. `/private/tmp`, not `/tmp`). `/` is refused.
pub fn host_path(p: &Path) -> Result<PathBuf> {
    if !p.is_absolute() {
        return Err(Error::InvalidArgument(format!("mount path {} must be absolute", p.display())));
    }
    let real = fs::canonicalize(p)
        .map_err(|e| Error::InvalidArgument(format!("mount path {}: {e}", p.display())))?;
    if !real.is_dir() {
        return Err(Error::InvalidArgument(format!("mount path {} is not a directory", real.display())));
    }
    if real == Path::new("/") {
        return Err(Error::InvalidArgument("mounting / would expose the whole Mac".into()));
    }
    Ok(real)
}

/// Make `<prefix>/dosdevices` match `mounts`: create or retarget the listed letters, and
/// remove absolute links on any other letter (stale mounts; Wine's own links are relative,
/// and the template's absolute `z:` is already gone). Real files or directories on a
/// mounted letter are an error, never deleted.
pub fn sync(prefix: &Path, mounts: &BTreeMap<String, PathBuf>) -> Result<()> {
    let dev = prefix.join("dosdevices");
    fs::create_dir_all(&dev)?;
    for letter in 'a'..='y' {
        if letter == 'c' {
            continue;
        }
        let link = dev.join(format!("{letter}:"));
        let current = fs::read_link(&link).ok();
        match mounts.get(&letter.to_string()) {
            Some(target) => {
                if current.as_deref() == Some(target.as_path()) {
                    continue;
                }
                if current.is_some() {
                    fs::remove_file(&link)?;
                } else if fs::symlink_metadata(&link).is_ok() {
                    return Err(Error::InvalidArgument(format!(
                        "{} exists and is not a link; not replacing it",
                        link.display()
                    )));
                }
                std::os::unix::fs::symlink(target, &link)?;
            }
            None => {
                if current.is_some_and(|t| t.is_absolute()) && util::is_symlink(&link) {
                    fs::remove_file(&link)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("kadeh-mounts-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(fs::canonicalize(&dir).unwrap())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_drive_letters() {
        for (s, c) in [("d", 'd'), ("D", 'd'), ("e:", 'e'), ("Y:", 'y')] {
            assert_eq!(parse_drive(s).unwrap(), c, "{s}");
        }
        for bad in ["", "c", "C:", "z", "Z:", "dd", "1", ":", "d::"] {
            assert!(parse_drive(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn host_path_is_canonical_and_checked() {
        let s = Scratch::new("host");
        let dir = s.0.join("lib");
        fs::create_dir_all(&dir).unwrap();
        let link = s.0.join("alias");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert_eq!(host_path(&link).unwrap(), dir);
        assert!(host_path(Path::new("relative/dir")).is_err());
        assert!(host_path(Path::new("/")).is_err());
        assert!(host_path(&s.0.join("missing")).is_err());
        fs::write(s.0.join("file"), "x").unwrap();
        assert!(host_path(&s.0.join("file")).is_err());
    }

    #[test]
    fn sync_creates_retargets_and_removes_links() {
        let s = Scratch::new("sync");
        let prefix = s.0.join("prefix");
        let dev = prefix.join("dosdevices");
        fs::create_dir_all(&dev).unwrap();
        std::os::unix::fs::symlink("../drive_c", dev.join("c:")).unwrap();
        let (a, b) = (s.0.join("a"), s.0.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();

        let mut mounts = BTreeMap::from([("d".to_string(), a.clone())]);
        sync(&prefix, &mounts).unwrap();
        assert_eq!(fs::read_link(dev.join("d:")).unwrap(), a);

        mounts.insert("d".into(), b.clone());
        sync(&prefix, &mounts).unwrap();
        assert_eq!(fs::read_link(dev.join("d:")).unwrap(), b);

        sync(&prefix, &BTreeMap::new()).unwrap();
        assert!(fs::symlink_metadata(dev.join("d:")).is_err(), "stale mount removed");
        assert_eq!(fs::read_link(dev.join("c:")).unwrap(), Path::new("../drive_c"), "c: untouched");
    }

    #[test]
    fn sync_refuses_to_replace_a_real_directory() {
        let s = Scratch::new("real");
        let prefix = s.0.join("prefix");
        fs::create_dir_all(prefix.join("dosdevices/d:")).unwrap();
        let mounts = BTreeMap::from([("d".to_string(), s.0.clone())]);
        assert!(sync(&prefix, &mounts).is_err());
        assert!(prefix.join("dosdevices/d:").is_dir());
    }
}
