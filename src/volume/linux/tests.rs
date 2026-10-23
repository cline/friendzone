use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{Encryption, encryption, unescape};

/// A fake sysfs block tree. Each device carries `dev`; device-mapper devices
/// carry `dm/uuid`; `slaves` lists lower devices; loop devices carry
/// `loop/backing_file`. Real sysfs links `slaves/<name>` to the lower
/// device; the production code canonicalizes those, so a copy of the lower
/// device's `dev` file in a plain directory is enough here.
struct Sys(PathBuf);
impl Sys {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("fz-sys-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("class/block")).unwrap();
        Self(root)
    }
    fn device(&self, name: &str, majmin: &str) -> PathBuf {
        let dir = self.0.join("class/block").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dev"), format!("{majmin}\n")).unwrap();
        dir
    }
    fn dm(&self, name: &str, majmin: &str, uuid: &str, slaves: &[&str]) {
        let dir = self.device(name, majmin);
        fs::create_dir_all(dir.join("dm")).unwrap();
        fs::write(dir.join("dm/uuid"), uuid).unwrap();
        for slave in slaves {
            let lower = self.0.join("class/block").join(slave);
            copy_tree(&lower, &dir.join("slaves").join(slave));
        }
    }
    fn loop_device(&self, name: &str, majmin: &str, backing: &str) {
        let dir = self.device(name, majmin);
        fs::create_dir_all(dir.join("loop")).unwrap();
        fs::write(dir.join("loop/backing_file"), format!("{backing}\n")).unwrap();
    }
}
impl Drop for Sys {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Mount points live under the fixture root so the same absolute paths work
/// on every development platform; `R` stands for that root, proc(5)-escaped.
const MOUNTS: &str = "\
22 1 8:1 / R rw,relatime - ext4 /dev/sda1 rw
40 22 254:0 / R/var/lib/friendzone rw,relatime - ext4 /dev/mapper/friendzone-data rw
41 22 254:2 / R/srv/lvm rw,relatime - ext4 /dev/mapper/vg-data rw
42 22 8:1 / R/mnt/plain\\040dir rw,relatime - ext4 /dev/sda1 rw
43 22 7:1 / R/mnt/loop rw,relatime - ext4 /dev/loop1 rw
";

struct Stack {
    sys: Sys,
    mounts: String,
}
impl Stack {
    fn new() -> Self {
        let sys = Sys::new();
        let root = sys.0.to_str().unwrap().replace(' ', "\\040").replace('\\', "\\134");
        let mounts = MOUNTS.replace('R', &root);
        sys.device("sda1", "8:1");
        // LUKS inside a loop file on the root filesystem.
        sys.loop_device("loop0", "7:0", &sys.0.join("var/lib/friendzone.luks").to_string_lossy());
        sys.dm("dm-0", "254:0", "CRYPT-LUKS2-abcd-friendzone-data", &["loop0"]);
        // LVM on LUKS: the logical volume's slave is the crypt device.
        sys.dm("dm-1", "254:1", "CRYPT-LUKS2-ef01-pv", &["sda1"]);
        sys.dm("dm-2", "254:2", "LVM-xyz", &["dm-1"]);
        // A loop device over a plain file.
        sys.loop_device("loop1", "7:1", &sys.0.join("plain.img").to_string_lossy());
        Self { sys, mounts }
    }
    fn encryption(&self, path: &str) -> anyhow::Result<Encryption> {
        encryption(&self.sys.0.join(path), &self.mounts, &self.sys.0)
    }
}

#[test]
fn dm_crypt_anywhere_in_the_stack_is_encrypted() {
    let stack = Stack::new();
    for path in ["var/lib/friendzone", "var/lib/friendzone/secrets.json", "srv/lvm/x"] {
        assert_eq!(stack.encryption(path).unwrap(), Encryption::Encrypted, "{path}");
    }
}

#[test]
fn plain_filesystems_and_plain_loop_files_are_plaintext() {
    let stack = Stack::new();
    for path in ["", "var/lib/friendzone-other", "mnt/plain dir/x", "mnt/loop"] {
        assert_eq!(stack.encryption(path).unwrap(), Encryption::Plaintext, "{path}");
    }
}

#[test]
fn unknown_mounts_and_malformed_lines_are_errors() {
    let stack = Stack::new();
    assert!(encryption(&stack.sys.0, "1 2 3", &stack.sys.0).is_err());
    assert!(encryption(&stack.sys.0, "", &stack.sys.0).is_err());
    assert!(encryption(Path::new("/elsewhere"), &stack.mounts, &stack.sys.0).is_err());
}

#[test]
fn mount_point_escapes_follow_proc_5() {
    assert_eq!(unescape("/a\\040b\\011c\\012d\\134e"), "/a b\tc\nd\\e");
    assert_eq!(unescape("/trailing\\04"), "/trailing\\04");
    assert_eq!(unescape("/x\\y"), "/x\\y");
}
