//! The outer user namespace, with a subuid range mapped into it.
//!
//! bwrap maps a single uid when it creates a namespace itself, which leaves
//! containers unable to switch users (a `postgres` image cannot drop from root).
//! So the namespace is created first, with the whole `/etc/subuid` range mapped
//! through the setuid `newuidmap` helper, and bwrap is told to join it.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use nix::fcntl::{FdFlag, F_SETFD, fcntl};
use nix::unistd::{Gid, Uid, User};

use crate::error::{Error, Result};
use crate::idmap::{IdMap, Kind};

/// Written by the holder once its namespace exists.
const READY: u8 = b'1';

/// Keeps the outer namespace alive and owns a descriptor referring to it.
///
/// The descriptor alone keeps the namespace from being reaped, so the holder is
/// free to exit once bwrap has joined.
#[derive(Debug)]
pub struct OuterUserns {
    holder: Child,
    fd: OwnedFd,
}

impl OuterUserns {
    /// Spawn a holder into a fresh namespace and map the subuid range into it.
    pub fn create() -> Result<Self> {
        let exe = current_exe()?;

        // `unshare` drives the setuid newuidmap/newgidmap helpers for us:
        // --map-auto maps the /etc/subuid range, --map-current-user keeps our
        // own id identity-mapped so the harness does not run as root.
        let mut holder = Command::new("unshare")
            .args(["--user", "--map-auto", "--map-current-user", "--"])
            .arg(&exe)
            .arg("__hold")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| Error::io("spawning `unshare` to create the outer user namespace", e))?;

        let mut ready = [0u8; 1];
        let announced = holder
            .stdout
            .as_mut()
            .expect("stdout is piped")
            .read(&mut ready)
            .map_err(|e| Error::io("waiting for the outer user namespace", e))?;
        if announced != 1 || ready[0] != READY {
            let _ = holder.kill();
            return Err(Error::OuterNamespace);
        }

        let path = format!("/proc/{}/ns/user", holder.id());
        let fd = File::open(&path).map_err(|e| Error::read(&path, e))?.into();
        Ok(Self { holder, fd })
    }

    /// bwrap joins the namespace by descriptor number, which it inherits.
    /// Descriptors are close-on-exec by default, so that has to be undone.
    pub fn descriptor(&self) -> Result<i32> {
        fcntl(self.fd.as_fd(), F_SETFD(FdFlag::empty()))
            .map_err(|e| Error::syscall("clearing close-on-exec on the namespace descriptor", e))?;
        Ok(self.fd.as_raw_fd())
    }

    /// Write `/etc/subuid` and `/etc/subgid` as they must look *inside* the
    /// jail, and return their paths for binding.
    ///
    /// The host files name ids that do not exist in this namespace, so a
    /// runtime reading them would ask for a range it cannot be given.
    pub fn subid_files(&self) -> Result<(PathBuf, PathBuf)> {
        let pid = self.holder.id();
        // $USER is caller-controlled and often unset under a service manager;
        // the passwd entry is what the runtime looks up anyway.
        let user = User::from_uid(Uid::current())
            .ok()
            .flatten()
            .map_or_else(|| Uid::current().to_string(), |u| u.name);

        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from(format!("/tmp/belay-{}", Uid::current())), PathBuf::from)
            .join("belay");
        fs::create_dir_all(&dir).map_err(|e| Error::write(&dir, e))?;

        let uid = IdMap::read(IdMap::of_process(pid, Kind::Uid))?
            .subid_lines(&user, Uid::current().as_raw())?;
        let gid = IdMap::read(IdMap::of_process(pid, Kind::Gid))?
            .subid_lines(&user, Gid::current().as_raw())?;

        let uid_path = dir.join("subuid");
        let gid_path = dir.join("subgid");
        fs::write(&uid_path, uid).map_err(|e| Error::write(&uid_path, e))?;
        fs::write(&gid_path, gid).map_err(|e| Error::write(&gid_path, e))?;
        Ok((uid_path, gid_path))
    }
}

impl Drop for OuterUserns {
    fn drop(&mut self) {
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

/// `belay __hold`: announce the namespace, then idle until belay lets go.
pub fn hold() -> Result<()> {
    let mut stdout = std::io::stdout();
    stdout
        .write_all(&[READY])
        .and_then(|()| stdout.flush())
        .map_err(|e| Error::io("signalling that the namespace is ready", e))?;

    // Returns at end of file, which happens when belay execs bwrap and its end
    // of the pipe closes. By then bwrap holds a descriptor on the namespace.
    let mut sink = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut sink);
    Ok(())
}

pub fn current_exe() -> Result<PathBuf> {
    std::env::current_exe().map_err(|e| Error::io("locating the belay binary", e))
}
