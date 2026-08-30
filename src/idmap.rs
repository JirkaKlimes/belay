//! Parsing and deriving `/proc/<pid>/{uid,gid}_map`.
//!
//! Both namespace layers need this: the nested namespace is defined from the
//! outer one's extents, and the container runtime inside needs the same range
//! expressed as `/etc/subuid` lines.

use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// One `inner outer count` row: `count` ids starting at `inner` inside the
/// namespace map to `count` ids starting at `outer` in its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub inner: u32,
    pub outer: u32,
    pub count: u32,
}

impl Extent {
    fn end(self) -> u32 {
        self.inner.saturating_add(self.count)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdMap {
    extents: Vec<Extent>,
}

impl IdMap {
    pub fn read(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| Error::read(path, e))?;
        Self::parse(&text, path)
    }

    fn parse(text: &str, path: &Path) -> Result<Self> {
        let extents = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| Self::parse_line(line, path))
            .collect::<Result<Vec<_>>>()?;

        if extents.is_empty() {
            return Err(Error::EmptyIdMap { path: path.to_path_buf() });
        }
        Ok(Self { extents })
    }

    fn parse_line(line: &str, path: &Path) -> Result<Extent> {
        let malformed = || Error::MalformedIdMap {
            path: path.to_path_buf(),
            line: line.to_owned(),
        };
        let mut fields = line.split_whitespace();
        let mut next = || fields.next().ok_or_else(malformed)?.parse().map_err(|_| malformed());
        Ok(Extent { inner: next()?, outer: next()?, count: next()? })
    }

    /// The same ranges, mapped onto themselves.
    ///
    /// A nested namespace must not collapse these into one line: the kernel
    /// requires each child extent to fall inside a single parent extent, and an
    /// outer map is usually fragmented around the launching user's own id.
    pub fn identity(&self) -> Self {
        Self {
            extents: self
                .extents
                .iter()
                .map(|e| Extent { inner: e.inner, outer: e.inner, count: e.count })
                .collect(),
        }
    }

    /// `/etc/subuid` lines for the range as it exists inside this namespace.
    ///
    /// `own` is excluded because a container runtime refuses a range holding the
    /// id it already runs as, and id 0 is dropped because mapping it buys
    /// nothing and some runtimes reject it.
    pub fn subid_lines(&self, user: &str, own: u32) -> Result<String> {
        let mut out = String::new();
        for extent in &self.extents {
            for (start, end) in [
                (extent.inner.max(1), extent.end().min(own)),
                (own.saturating_add(1).max(extent.inner), extent.end()),
            ] {
                if end > start {
                    writeln!(out, "{user}:{start}:{}", end - start)
                        .expect("writing to a String cannot fail");
                }
            }
        }
        if out.is_empty() {
            return Err(Error::NoUsableIdRange);
        }
        Ok(out)
    }

    /// True once the kernel has a mapping, which is how the harness learns the
    /// supervisor has defined its namespace.
    pub fn is_defined(path: impl AsRef<Path>) -> bool {
        fs::read_to_string(path).is_ok_and(|text| !text.trim().is_empty())
    }

    pub fn of_process(pid: u32, kind: Kind) -> PathBuf {
        Path::new("/proc").join(pid.to_string()).join(kind.file())
    }

    pub fn of_self(kind: Kind) -> PathBuf {
        PathBuf::from("/proc/self").join(kind.file())
    }
}

impl fmt::Display for IdMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for e in &self.extents {
            writeln!(f, "{} {} {}", e.inner, e.outer, e.count)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Uid,
    Gid,
}

impl Kind {
    fn file(self) -> &'static str {
        match self {
            Self::Uid => "uid_map",
            Self::Gid => "gid_map",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `unshare --map-auto --map-current-user` produces for uid 1000 with
    /// a 65536-wide subuid range: fragmented around the user's own id.
    const OUTER: &str = "      1000       1000          1\n\
                         \x20        0     100000       1000\n\
                         \x20     1001     101000      64535\n";

    fn map(text: &str) -> IdMap {
        IdMap::parse(text, Path::new("/proc/self/uid_map")).expect("valid map")
    }

    #[test]
    fn parses_fragmented_map() {
        let m = map(OUTER);
        assert_eq!(
            m.extents,
            vec![
                Extent { inner: 1000, outer: 1000, count: 1 },
                Extent { inner: 0, outer: 100_000, count: 1000 },
                Extent { inner: 1001, outer: 101_000, count: 64535 },
            ]
        );
    }

    #[test]
    fn identity_preserves_extent_boundaries() {
        // Collapsing these into `0 0 65536` is rejected by the kernel, because
        // the single extent would span three extents of the parent.
        assert_eq!(map(OUTER).identity().to_string(), "1000 1000 1\n0 0 1000\n1001 1001 64535\n");
    }

    #[test]
    fn subid_lines_exclude_own_id_and_zero() {
        let lines = map(OUTER).identity().subid_lines("alice", 1000).expect("range");
        assert_eq!(lines, "alice:1:999\nalice:1001:64535\n");
    }

    #[test]
    fn subid_lines_split_an_extent_containing_own_id() {
        let m = map("0 0 65536\n");
        assert_eq!(
            m.subid_lines("alice", 1000).expect("range"),
            "alice:1:999\nalice:1001:64535\n"
        );
    }

    #[test]
    fn a_single_id_map_leaves_no_usable_range() {
        // What bwrap builds on its own: one uid, so no room for containers.
        let m = map("1000 1000 1\n");
        assert!(matches!(m.subid_lines("alice", 1000), Err(Error::NoUsableIdRange)));
    }

    #[test]
    fn rejects_malformed_and_empty_maps() {
        let path = Path::new("/proc/self/uid_map");
        assert!(matches!(
            IdMap::parse("0 0\n", path),
            Err(Error::MalformedIdMap { .. })
        ));
        assert!(matches!(IdMap::parse("", path), Err(Error::EmptyIdMap { .. })));
    }
}
