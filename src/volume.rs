//! Decide whether a data directory rests on an encrypted block device.
//!
//! Linux answers this from `/proc/self/mountinfo` (proc(5)) and the sysfs
//! block tree. The mount holding the path names a source device; device-mapper
//! and loop devices list the devices beneath them in `slaves/`, and a
//! device-mapper device whose `dm/uuid` starts with `CRYPT-` is dm-crypt
//! (LUKS or plain). Any `CRYPT-` device anywhere in that stack means the
//! bytes reaching the disk are encrypted, which covers LUKS on a partition,
//! LUKS inside a loop file, and LVM on LUKS.
//!
//! This is a startup decision: a volume unmounted or replaced while the broker
//! runs is not detected, which is also true of every other file the broker
//! owns.
use std::path::Path;

use anyhow::Result;

/// Only Linux can observe dm-crypt; `encryption` errors on other platforms
/// without constructing either variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum Encryption {
    Encrypted,
    Plaintext,
}

#[cfg(target_os = "linux")]
pub(crate) fn encryption(data_dir: &Path) -> Result<Encryption> {
    use anyhow::Context;
    let data_dir = std::fs::canonicalize(data_dir)
        .with_context(|| format!("canonicalize {}", data_dir.display()))?;
    let mountinfo =
        std::fs::read_to_string("/proc/self/mountinfo").context("read /proc/self/mountinfo")?;
    linux::encryption(&data_dir, &mountinfo, Path::new("/sys"))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn encryption(_data_dir: &Path) -> Result<Encryption> {
    anyhow::bail!("volume secret storage requires a Linux dm-crypt data directory")
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::{
        collections::HashSet,
        fs,
        path::{Path, PathBuf},
    };

    use anyhow::{Context, Result, bail};

    use super::Encryption;

    pub(super) fn encryption(data_dir: &Path, mountinfo: &str, sys: &Path) -> Result<Encryption> {
        // Mounts without a block device (tmpfs, overlay, network) have no
        // dm-crypt beneath them, so they are plaintext here.
        let mut pending = Vec::from_iter(block_device(sys, &mount_device(data_dir, mountinfo)?)?);
        let mut seen = HashSet::new();
        while let Some(block) = pending.pop() {
            if !seen.insert(block.clone()) {
                continue;
            }
            if let Ok(uuid) = fs::read_to_string(block.join("dm/uuid"))
                && uuid.starts_with("CRYPT-")
            {
                return Ok(Encryption::Encrypted);
            }
            if let Ok(slaves) = fs::read_dir(block.join("slaves")) {
                for slave in slaves {
                    let slave = slave?.path();
                    pending.push(
                        fs::canonicalize(&slave)
                            .with_context(|| format!("resolve {}", slave.display()))?,
                    );
                }
            }
            if let Ok(backing) = fs::read_to_string(block.join("loop/backing_file")) {
                let backing = PathBuf::from(backing.trim_end_matches('\n'));
                let backing = fs::canonicalize(&backing).unwrap_or(backing);
                pending.extend(block_device(sys, &mount_device(&backing, mountinfo)?)?);
            }
        }
        Ok(Encryption::Plaintext)
    }

    /// The canonical sysfs directory of the block device numbered `majmin`;
    /// `/sys/class/block/<name>/dev` holds each device's `major:minor`.
    fn block_device(sys: &Path, majmin: &str) -> Result<Option<PathBuf>> {
        for entry in fs::read_dir(sys.join("class/block")).context("list block devices")? {
            let path = entry?.path();
            if fs::read_to_string(path.join("dev")).is_ok_and(|dev| dev.trim_end() == majmin) {
                return fs::canonicalize(&path)
                    .map(Some)
                    .with_context(|| format!("resolve {}", path.display()));
            }
        }
        Ok(None)
    }

    /// The `major:minor` of the mount holding `path`, chosen by longest
    /// mount-point prefix. `path` must be absolute and canonical.
    fn mount_device(path: &Path, mountinfo: &str) -> Result<String> {
        let mut best: Option<(PathBuf, String)> = None;
        for line in mountinfo.lines() {
            let mut fields = line.split(' ');
            let (Some(_id), Some(_parent), Some(device), Some(_root), Some(mount_point)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                bail!("malformed /proc/self/mountinfo line");
            };
            let mount_point = PathBuf::from(unescape(mount_point));
            if path.starts_with(&mount_point)
                && best.as_ref().is_none_or(|(current, _)| {
                    mount_point.as_os_str().len() > current.as_os_str().len()
                })
            {
                best = Some((mount_point, device.to_owned()));
            }
        }
        best.map(|(_, device)| device)
            .with_context(|| format!("no mount holds {}", path.display()))
    }

    /// proc(5): space, tab, newline and backslash in mount points appear as
    /// `\040`, `\011`, `\012` and `\134`.
    fn unescape(field: &str) -> String {
        let mut out = String::with_capacity(field.len());
        let mut chars = field.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            let digits: String = chars.clone().take(3).collect();
            match u8::from_str_radix(&digits, 8) {
                Ok(byte) if digits.len() == 3 => {
                    out.push(byte as char);
                    chars.nth(2);
                }
                _ => out.push('\\'),
            }
        }
        out
    }

    #[cfg(test)]
    mod tests;
}
