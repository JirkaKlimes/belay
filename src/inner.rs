//! The nested user namespace, built from inside the jail.
//!
//! bwrap has to grant capabilities so the harness can drive a container runtime,
//! but capabilities held in the namespace that *owns the mounts* let a process
//! clear `MS_RDONLY` and write straight through a read-only bind. So the harness
//! is dropped one namespace deeper: it keeps full capabilities there, yet that
//! namespace owns nothing, and mounts inherited from the outer one are locked by
//! the kernel and cannot be relaxed.
//!
//! Two belay processes cooperate. [`Supervisor`] defines the namespace and then
//! disarms itself; [`exec`] is the harness side, which creates the namespace and
//! waits to be mapped into it.

use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

use nix::sched::{CloneFlags, unshare};

use crate::error::{Error, Result};
use crate::idmap::{IdMap, Kind};
use crate::userns::current_exe;

/// Each side waits for a one-off transition the other performs at startup.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_micros(500);

/// bwrap's payload: it launches the harness and owns nothing else.
#[derive(Debug)]
pub struct Supervisor {
    harness: Child,
}

impl Supervisor {
    /// Start the harness and hand it a namespace of its own.
    pub fn launch(argv: &[String]) -> Result<Self> {
        if argv.is_empty() {
            return Err(Error::NoHarness);
        }

        // Stdio is inherited: the harness must reach the real terminal.
        let harness = Command::new(current_exe()?)
            .arg("__exec")
            .args(argv)
            .spawn()
            .map_err(|e| Error::io("starting the harness side of the jail", e))?;

        let mut supervisor = Self { harness };
        if let Err(err) = supervisor.define_namespace() {
            let _ = supervisor.harness.kill();
            let _ = supervisor.harness.wait();
            return Err(err);
        }
        Self::disarm()?;
        Ok(supervisor)
    }

    /// Report the harness's fate the way a shell would.
    pub fn wait(mut self) -> Result<u8> {
        let status = self
            .harness
            .wait()
            .map_err(|e| Error::io("waiting for the harness", e))?;
        let code = status
            .code()
            .or_else(|| status.signal().map(|s| 128 + s))
            .unwrap_or(1);
        Ok(u8::try_from(code).unwrap_or(1))
    }

    fn define_namespace(&mut self) -> Result<()> {
        self.await_nested_namespace()?;
        let pid = self.harness.id();

        // Each child extent must fall inside a single parent extent, so the
        // outer map's fragmentation is reproduced rather than collapsed.
        let uid = IdMap::read(IdMap::of_self(Kind::Uid))?.identity();
        let gid = IdMap::read(IdMap::of_self(Kind::Gid))?.identity();

        let proc = Path::new("/proc").join(pid.to_string());
        write(proc.join("uid_map"), &uid.to_string())?;
        // Must precede gid_map, and container runtimes need setgroups(2).
        write(proc.join("setgroups"), "allow\n")?;
        write(proc.join("gid_map"), &gid.to_string())
    }

    /// Wait until the harness has left our namespace for its own.
    fn await_nested_namespace(&mut self) -> Result<()> {
        let ours = fs::read_link("/proc/self/ns/user")
            .map_err(|e| Error::read("/proc/self/ns/user", e))?;
        let theirs = format!("/proc/{}/ns/user", self.harness.id());

        let deadline = Instant::now() + HANDOVER_TIMEOUT;
        loop {
            if fs::read_link(&theirs).is_ok_and(|link| link != ours) {
                return Ok(());
            }
            // Checked through the handle, so a recycled pid cannot be mistaken
            // for a harness that is still starting up.
            if self
                .harness
                .try_wait()
                .map_err(|e| Error::io("checking on the harness", e))?
                .is_some()
            {
                return Err(Error::HarnessDiedEarly);
            }
            if Instant::now() >= deadline {
                return Err(Error::Handover {
                    what: "the harness to create its user namespace",
                    timeout: HANDOVER_TIMEOUT,
                });
            }
            sleep(POLL_INTERVAL);
        }
    }

    /// The supervisor holds capabilities in the namespace that owns the mounts.
    /// It needs them only to write the id maps, so it gives them up right after.
    fn disarm() -> Result<()> {
        clear(caps::CapSet::Ambient)?;
        for cap in caps::all() {
            let _ = caps::drop(None, caps::CapSet::Bounding, cap);
        }
        clear(caps::CapSet::Effective)?;
        clear(caps::CapSet::Permitted)
    }
}

/// `belay __exec`: create the namespace, wait to be mapped into it, then exec.
pub fn exec(argv: &[String]) -> Result<()> {
    let Some((command, rest)) = argv.split_first() else {
        return Err(Error::NoHarness);
    };

    unshare(CloneFlags::CLONE_NEWUSER)
        .map_err(|e| Error::syscall("creating the nested user namespace", e))?;

    // An unmapped namespace has an empty uid_map, so content means the
    // supervisor has finished defining ours.
    let uid_map = IdMap::of_self(Kind::Uid);
    let deadline = Instant::now() + HANDOVER_TIMEOUT;
    while !IdMap::is_defined(&uid_map) {
        if Instant::now() >= deadline {
            return Err(Error::Handover {
                what: "belay to map our user namespace",
                timeout: HANDOVER_TIMEOUT,
            });
        }
        sleep(POLL_INTERVAL);
    }

    // Capabilities are dropped on exec unless they are ambient, and a
    // capability becomes ambient only once permitted and inheritable.
    let permitted = caps::read(None, caps::CapSet::Permitted)
        .map_err(|e| Error::capability("reading permitted capabilities", e))?;
    caps::set(None, caps::CapSet::Inheritable, &permitted)
        .map_err(|e| Error::capability("setting inheritable capabilities", e))?;
    for cap in permitted {
        caps::raise(None, caps::CapSet::Ambient, cap)
            .map_err(|e| Error::capability(format!("raising ambient {cap}"), e))?;
    }

    Err(Error::io(
        format!("exec {command}"),
        Command::new(command).args(rest).exec(),
    ))
}

fn clear(set: caps::CapSet) -> Result<()> {
    caps::clear(None, set).map_err(|e| Error::capability(format!("clearing {set:?}"), e))
}

fn write(path: PathBuf, contents: &str) -> Result<()> {
    fs::write(&path, contents).map_err(|e| Error::write(path, e))
}

