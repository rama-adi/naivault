//! Positioned file I/O and syncing: the only place the page layer talks to
//! the OS. Unix uses `preadv` for split reads; Windows falls back to one
//! read per buffer.

use std::fs::File;
use std::io::IoSliceMut;
use std::path::Path;

use crate::error::{Error, Result};
use crate::pages::SyncMode;

/// Reads into `bufs` back to back from `offset`, as one `preadv` per
/// `IOV_MAX` buffers. Bytes past the end of the file read as zero.
pub(crate) fn pread_vectored(
    file: &File,
    mut offset: u64,
    mut bufs: &mut [IoSliceMut<'_>],
) -> Result<()> {
    while !bufs.is_empty() {
        let read = read_vectored_at(file, bufs, offset)?;
        if read == 0 {
            for buf in bufs.iter_mut() {
                buf.fill(0);
            }
            break;
        }
        offset += read as u64;
        IoSliceMut::advance_slices(&mut bufs, read);
    }
    Ok(())
}

#[cfg(unix)]
fn read_vectored_at(
    file: &File,
    bufs: &mut [IoSliceMut<'_>],
    offset: u64,
) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    // IOV_MAX is 1024 on every unix this builds for.
    let count = bufs.len().min(1024) as libc::c_int;
    let offset = libc::off_t::try_from(offset)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    loop {
        // SAFETY: `IoSliceMut` is ABI compatible with `iovec` on unix, and
        // each of the `count` buffers is a live, exclusively borrowed slice.
        let read = unsafe { libc::preadv(file.as_raw_fd(), bufs.as_ptr().cast(), count, offset) };
        if read >= 0 {
            return Ok(read as usize);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(windows)]
fn read_vectored_at(
    file: &File,
    bufs: &mut [IoSliceMut<'_>],
    offset: u64,
) -> std::io::Result<usize> {
    let mut done = 0;
    for buf in bufs.iter_mut() {
        let read = read_at(file, buf, offset + done as u64)?;
        done += read;
        if read < buf.len() {
            break;
        }
    }
    Ok(done)
}

pub(crate) fn pread(file: &File, buf: &mut [u8], offset: u64) -> Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let read = read_at(file, &mut buf[done..], offset + done as u64)?;
        if read == 0 {
            buf[done..].fill(0);
            break;
        }
        done += read;
    }
    Ok(done)
}

pub(crate) fn pwrite(file: &File, buf: &[u8], offset: u64) -> Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let written = write_at(file, &buf[done..], offset + done as u64)?;
        if written == 0 {
            return Err(Error::Io(std::io::ErrorKind::WriteZero.into()));
        }
        done += written;
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.read_at(buf, offset) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(unix)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.write_at(buf, offset) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    match file.seek_read(buf, offset) {
        // Reading at or past the end of the file reports EOF as an error.
        Err(error) if error.raw_os_error() == Some(38) => Ok(0),
        result => result,
    }
}

#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

pub(crate) fn sync_file(file: &File, mode: SyncMode) -> Result<()> {
    // Rust's `sync_data` is `F_FULLFSYNC` on Apple platforms; plain fsync
    // is SQLite's default there.
    #[cfg(target_vendor = "apple")]
    if mode == SyncMode::Normal {
        use std::os::fd::AsRawFd;
        // SAFETY: fsync on a descriptor this File owns.
        if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        return Ok(());
    }
    let _ = mode;
    file.sync_data()?;
    Ok(())
}

/// Makes every write to `file` so far reach storage before any write that
/// follows, for a later sync in `mode` to make durable. In `Full` mode on
/// Apple platforms that is `F_BARRIERFSYNC`: a write barrier at the drive,
/// without the cache flush of `F_FULLFSYNC`. Elsewhere it is a sync.
pub(crate) fn order_file(file: &File, mode: SyncMode) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    if mode == SyncMode::Full {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl on a descriptor this File owns, no argument.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        return Ok(());
    }
    sync_file(file, mode)
}

/// Makes a directory entry change (create, delete, rename) durable.
pub(crate) fn sync_dir(path: &Path, mode: SyncMode) -> Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        sync_file(&File::open(dir)?, mode)?;
    }
    let _ = (path, mode);
    Ok(())
}
