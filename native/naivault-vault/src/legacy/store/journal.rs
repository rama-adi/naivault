//! Journal mode selection and clean-close handling.
//!
//! A vault on a local disk runs in WAL mode: commits append to `-wal` instead
//! of syncing a rollback journal and the main file, and readers never block
//! the writer. WAL needs a shared-memory index (`-shm`) that every connection
//! maps, which network filesystems (SMB, NFS, AFP, WebDAV, FUSE mounts, ...)
//! do not support reliably, so a vault there uses the rollback journal
//! (`journal_mode=DELETE`). The journal mode is stored in the database file,
//! so it is chosen again on every open: a vault moved from a laptop to a NAS
//! must leave WAL mode before anything else touches it.
//!
//! When a store closes cleanly it checkpoints the WAL and switches back to
//! `DELETE`, so a closed vault is always one self-contained file that can be
//! copied, synced or moved without its `-wal`/`-shm` sidecars. After a crash
//! the sidecars remain and SQLite replays the WAL on the next open.

use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

/// How long a closing store waits for other connections before giving up on
/// the final checkpoint. Another open connection keeps the vault in WAL mode;
/// the last one to close cleans up.
const CLOSE_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// WAL size that triggers an automatic checkpoint: 32 MiB at the default
/// 4 KiB page size (SQLite's default is 1000 pages, ~4 MiB).
const WAL_AUTOCHECKPOINT_PAGES: i64 = 8192;

#[cfg(test)]
thread_local! {
    /// Test hook: overrides filesystem detection for stores opened on this thread.
    pub(super) static FORCE_LOCAL_FILESYSTEM: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// The journal mode a store applied when it was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JournalMode {
    /// In-memory or temporary database: nothing to configure or clean up.
    Memory,
    Wal,
    Delete,
}

/// Picks WAL or DELETE for the database behind `conn` from where its file
/// lives. Failing to change the mode (another connection holds the file) is
/// not fatal: the vault stays in whatever mode that connection uses.
pub(super) fn configure_journal_mode(conn: &Connection) -> JournalMode {
    let Some(path) = conn.path().filter(|path| !path.is_empty()) else {
        return JournalMode::Memory;
    };
    let local = forced_locality().unwrap_or_else(|| is_local_filesystem(Path::new(path)));
    let requested = if local { "WAL" } else { "DELETE" };
    let applied = conn
        .query_row(&format!("PRAGMA journal_mode = {requested}"), [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap_or_default();
    if applied.eq_ignore_ascii_case("wal") {
        // NORMAL is durable against application crashes in WAL mode and only
        // risks the last commits on power loss, never corruption.
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        // Each checkpoint syncs the WAL and the main file and rewrites the
        // index leaves every insert scatters; at the default 1000 pages that
        // dominated insert time. The WAL is truncated on close regardless.
        let _ = conn.pragma_update(None, "wal_autocheckpoint", WAL_AUTOCHECKPOINT_PAGES);
        JournalMode::Wal
    } else {
        JournalMode::Delete
    }
}

#[cfg(test)]
fn forced_locality() -> Option<bool> {
    FORCE_LOCAL_FILESYSTEM.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn forced_locality() -> Option<bool> {
    None
}

/// Folds the WAL back into the main file and leaves WAL mode, so the closed
/// vault has no sidecar files. Best effort: closing never fails.
pub(super) fn close_cleanly(conn: &Connection) {
    let _ = conn.busy_timeout(CLOSE_BUSY_TIMEOUT);
    if checkpoint_truncate(conn) {
        let _ = conn.query_row("PRAGMA journal_mode = DELETE", [], |row| {
            row.get::<_, String>(0)
        });
    }
}

/// Runs `open` (the rest of opening a store) and cleans the journal up if it
/// fails, since no store will exist to do it on close.
pub(super) fn close_on_error<T, E>(
    conn: &Connection,
    mode: JournalMode,
    open: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let result = open();
    if result.is_err() && mode == JournalMode::Wal {
        close_cleanly(conn);
    }
    result
}

/// Copies every WAL frame into the main file and truncates the WAL, so the
/// main file alone holds the database (and its size is the vault's size).
/// Returns false when another connection prevented a complete checkpoint.
/// A no-op that returns true outside WAL mode.
pub(super) fn checkpoint_truncate(conn: &Connection) -> bool {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|busy| busy == 0)
    .unwrap_or(false)
}

/// Whether `path` (a file or directory) is on a filesystem that supports
/// SQLite's WAL shared memory: a local disk. Network and FUSE mounts, and any
/// path whose filesystem cannot be determined, count as not local.
pub(crate) fn is_local_filesystem(path: &Path) -> bool {
    // The vault file may not exist yet; its directory is on the same mount.
    let probe = if path.exists() {
        path
    } else {
        match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            Some(_) => Path::new("."),
            None => return false,
        }
    };
    platform::is_local(probe).unwrap_or(false)
}

/// macOS / BSD `statfs` type names of network or remote filesystems. MNT_LOCAL
/// is the primary signal; this list catches remote mounts that set it anyway.
const REMOTE_FS_TYPE_NAMES: &[&str] = &[
    "smbfs",
    "nfs",
    "afpfs",
    "webdav",
    "cifs",
    "ftp",
    "9p",
    "fuse",
    "macfuse",
    "osxfuse",
    "osxfusefs",
    "sshfs",
    "ncfs",
    "nwfs",
];

const MNT_LOCAL: u32 = 0x0000_1000;

/// BSD-family classification from `statfs.f_flags` and `statfs.f_fstypename`.
pub(crate) fn classify_bsd_statfs(flags: u32, fs_type_name: &str) -> bool {
    let name = fs_type_name.to_ascii_lowercase();
    flags & MNT_LOCAL != 0
        && !REMOTE_FS_TYPE_NAMES.contains(&name.as_str())
        && !name.contains("fuse")
}

/// Linux `statfs.f_type` magic numbers of network, cluster and FUSE filesystems.
#[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
const REMOTE_FS_MAGICS: &[u32] = &[
    0x0000_6969, // NFS_SUPER_MAGIC
    0x0000_517B, // SMB_SUPER_MAGIC
    0xFF53_4D42, // CIFS_MAGIC_NUMBER
    0xFE53_4D42, // SMB2_MAGIC_NUMBER
    0x6573_5546, // FUSE_SUPER_MAGIC (sshfs, rclone, gvfs, ...)
    0x7375_7245, // CODA_SUPER_MAGIC
    0x0102_1997, // V9FS_MAGIC (9p, WSL2 /mnt/* drives)
    0x00C3_6400, // CEPH_SUPER_MAGIC
    0x5346_414F, // AFS_SUPER_MAGIC
    0x6B41_4653, // AFS_FS_MAGIC (kAFS)
    0x0BD0_0BD0, // LUSTRE_SUPER_MAGIC
    0x0116_1970, // GFS2_MAGIC
    0x7461_636F, // OCFS2_SUPER_MAGIC
    0x0000_564C, // NCP_SUPER_MAGIC
    0x4734_5441, // GPFS_SUPER_MAGIC
    0x1373_6200, // BEEGFS (beegfs)
];

/// Linux classification from `statfs.f_type`. Every other filesystem (ext4,
/// btrfs, xfs, apfs, tmpfs, overlayfs, ...) is local.
#[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
pub(crate) fn classify_linux_magic(f_type: u32) -> bool {
    !REMOTE_FS_MAGICS.contains(&f_type)
}

#[cfg_attr(not(windows), allow(dead_code))]
const DRIVE_UNKNOWN: u32 = 0;
#[cfg_attr(not(windows), allow(dead_code))]
const DRIVE_NO_ROOT_DIR: u32 = 1;
#[cfg_attr(not(windows), allow(dead_code))]
const DRIVE_REMOTE: u32 = 4;

/// Whether a Windows path names a network share directly (`\\server\share`
/// or `\\?\UNC\server\share`), as opposed to a drive or device path.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_windows_unc_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    if let Some(rest) = path.strip_prefix("\\\\?\\") {
        return rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("UNC\\");
    }
    path.starts_with("\\\\") && !path.starts_with("\\\\.\\")
}

/// Windows classification from the path and `GetDriveTypeW` of its volume.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn classify_windows(unc_path: bool, drive_type: u32) -> bool {
    !unc_path && !matches!(drive_type, DRIVE_UNKNOWN | DRIVE_NO_ROOT_DIR | DRIVE_REMOTE)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod platform {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    pub(super) fn is_local(path: &Path) -> Option<bool> {
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::zeroed();
        // SAFETY: `c_path` is NUL-terminated and `stat` is writable storage
        // for one `statfs`, which the call fills in on success.
        let rc = unsafe { libc::statfs(c_path.as_ptr(), stat.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        // SAFETY: statfs returned 0, so it initialised the struct.
        let stat = unsafe { stat.assume_init() };
        // SAFETY: f_fstypename is a fixed array the kernel NUL-terminates.
        let name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
        // f_flags is u32 on Apple targets and u64 on FreeBSD; MNT_LOCAL is
        // in the low bits everywhere.
        #[allow(clippy::unnecessary_cast)]
        let flags = stat.f_flags as u32;
        Some(super::classify_bsd_statfs(flags, &name.to_string_lossy()))
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod platform {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    pub(super) fn is_local(path: &Path) -> Option<bool> {
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::zeroed();
        // SAFETY: `c_path` is NUL-terminated and `stat` is writable storage
        // for one `statfs`, which the call fills in on success.
        let rc = unsafe { libc::statfs(c_path.as_ptr(), stat.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        // SAFETY: statfs returned 0, so it initialised the struct.
        let stat = unsafe { stat.assume_init() };
        // f_type is a signed word whose width varies by target; the magic
        // numbers are its low 32 bits (CIFS's 0xFF534D42 is negative as i32).
        #[allow(clippy::unnecessary_cast)]
        let magic = stat.f_type as i64 as u32;
        Some(super::classify_linux_magic(magic))
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};

    pub(super) fn is_local(path: &Path) -> Option<bool> {
        let unc = super::is_windows_unc_path(&path.to_string_lossy());
        if unc {
            return Some(false);
        }
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>();
        // A volume root is at most a path's length (mount folders), plus NUL.
        let mut root = vec![0_u16; wide.len().max(260) + 1];
        // SAFETY: `wide` is NUL-terminated and `root` is writable for the
        // length passed.
        let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
        if ok == 0 {
            return None;
        }
        // SAFETY: GetVolumePathNameW succeeded, so `root` holds a
        // NUL-terminated volume path such as `C:\` or `\\server\share\`.
        let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
        let root_text = String::from_utf16_lossy(&root[..root.iter().position(|&c| c == 0)?]);
        Some(super::classify_windows(
            super::is_windows_unc_path(&root_text),
            drive_type,
        ))
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android",
    windows
)))]
mod platform {
    pub(super) fn is_local(_path: &std::path::Path) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsd_classification_requires_mnt_local_and_a_local_type() {
        assert!(classify_bsd_statfs(MNT_LOCAL, "apfs"));
        assert!(classify_bsd_statfs(MNT_LOCAL | 0x1, "hfs"));
        assert!(classify_bsd_statfs(MNT_LOCAL, "msdos"));
        assert!(!classify_bsd_statfs(0, "apfs"));
        for remote in [
            "smbfs", "nfs", "afpfs", "webdav", "cifs", "SMBFS", "macfuse",
        ] {
            assert!(!classify_bsd_statfs(MNT_LOCAL, remote), "{remote}");
            assert!(!classify_bsd_statfs(0, remote), "{remote}");
        }
        assert!(!classify_bsd_statfs(MNT_LOCAL, "fusefs.sshfs"));
    }

    #[test]
    fn linux_classification_rejects_network_and_fuse_magics() {
        for local in [0xEF53, 0x9123_683E, 0x5846_5342, 0x0102_1994, 0x794C_7630] {
            assert!(classify_linux_magic(local), "{local:#x}");
        }
        for remote in [
            0x6969,
            0x517B,
            0xFF53_4D42,
            0xFE53_4D42,
            0x6573_5546,
            0x7375_7245,
            0x0102_1997,
            0x00C3_6400,
            0x5346_414F,
        ] {
            assert!(!classify_linux_magic(remote), "{remote:#x}");
        }
        // A sign-extended i32 f_type truncates back to the same magic.
        assert!(!classify_linux_magic(
            (0xFF53_4D42_u32 as i32) as i64 as u32
        ));
    }

    #[test]
    fn windows_classification_rejects_unc_remote_and_unknown_drives() {
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_FIXED: u32 = 3;
        const DRIVE_RAMDISK: u32 = 6;
        assert!(classify_windows(false, DRIVE_FIXED));
        assert!(classify_windows(false, DRIVE_REMOVABLE));
        assert!(classify_windows(false, DRIVE_RAMDISK));
        assert!(!classify_windows(false, DRIVE_REMOTE));
        assert!(!classify_windows(false, DRIVE_UNKNOWN));
        assert!(!classify_windows(false, DRIVE_NO_ROOT_DIR));
        assert!(!classify_windows(true, DRIVE_FIXED));

        assert!(is_windows_unc_path(r"\\nas\share\vault.naivl"));
        assert!(is_windows_unc_path(r"\\?\UNC\nas\share\vault.naivl"));
        assert!(is_windows_unc_path("//nas/share/vault.naivl"));
        assert!(!is_windows_unc_path(r"\\?\C:\Users\me\vault.naivl"));
        assert!(!is_windows_unc_path(r"\\.\PhysicalDrive0"));
        assert!(!is_windows_unc_path(r"C:\Users\me\vault.naivl"));
        assert!(!is_windows_unc_path(r"Z:\vault.naivl"));
    }

    #[test]
    fn temp_dir_is_local_and_missing_paths_are_not() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_local_filesystem(dir.path()));
        // Not created yet: classified through its directory.
        assert!(is_local_filesystem(&dir.path().join("new.naivl")));
        assert!(!is_local_filesystem(Path::new(
            "/definitely/missing/naivault/dir/vault.naivl"
        )));
    }
}
