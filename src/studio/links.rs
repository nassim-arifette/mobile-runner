//! Publish Studio's session URL privately and clean up expired links.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{private_file, verify_private};

#[cfg(test)]
mod tests;

/// Show the token only on a terminal. Log collectors get the path to a private file.
pub(super) fn announce(label: &str, host: &str, url: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("{label}  {url}");
        return;
    }
    let home = crate::proc::home();
    let home = std::path::absolute(&home).unwrap_or(home);
    let path = home.join(link_name(host));
    // Held while the file is saved and recorded, so that `forget_link`
    // (the Ctrl+C handler) either comes first and stops the save, or
    // finds the file recorded and removes it.
    let mut saved = SAVED_LINK.lock().unwrap_or_else(PoisonError::into_inner);
    prune_links(&home, &path);
    let result = saved.save(&path, url);
    drop(saved);
    match result {
        Some(Ok(())) => eprintln!("{}", link_notice(host, &path)),
        Some(Err(e)) => eprintln!(
            "Mobile Runner Studio is running on {host}, but its link could not be saved in {}: {e}",
            path.display()
        ),
        // Studio is closing.
        None => {}
    }
}

/// The name of the file in the runner home that holds the link of the Studio
/// at `host` (`127.0.0.1:<port>`) when stderr is not a terminal
/// (`Studio::announce`): `studio-url-<port>.txt`. Each running Studio has its
/// own port, so two Studios on one home never write or remove each other's
/// file.
fn link_name(host: &str) -> String {
    let port = host.rsplit(':').next().unwrap_or_default();
    format!("studio-url-{port}.txt")
}

/// The port in a name that `link_name` made: only as `link_name` writes it
/// (no sign, no leading zero), and never 0.
fn link_port(name: &str) -> Option<u16> {
    let digits = name.strip_prefix("studio-url-")?.strip_suffix(".txt")?;
    let port: u16 = digits.parse().ok()?;
    (port != 0 && port.to_string() == digits).then_some(port)
}

/// Whether `text` is the whole content of a link file that a Studio on
/// `port` saved: its link (`Studio::new`) and a newline.
fn is_link_for(text: &str, port: u16) -> bool {
    text.strip_prefix(&format!("http://127.0.0.1:{port}/#"))
        .and_then(|rest| rest.strip_suffix('\n'))
        .is_some_and(|token| {
            token.len() == 48
                && token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Publication and shutdown share one lock. A closed Studio cannot publish again.
enum SavedLink {
    Pending,
    Published {
        path: PathBuf,
        url: String,
        locked: std::fs::File,
    },
    Closed,
}

impl SavedLink {
    /// Record the file after a successful write. Shutdown suppresses later saves.
    fn save(&mut self, path: &Path, url: &str) -> Option<std::io::Result<()>> {
        if matches!(self, Self::Closed) {
            return None;
        }
        Some(save_link(path, url).map(|locked| {
            *self = Self::Published {
                path: path.to_owned(),
                url: url.to_owned(),
                locked,
            };
        }))
    }

    fn forget(&mut self) {
        if let Self::Published { path, url, locked } = std::mem::replace(self, Self::Closed) {
            remove_link(&path, &url);
            // Keep the lock until we have checked the contents and removed our link.
            drop(locked);
        }
    }
}

static SAVED_LINK: Mutex<SavedLink> = Mutex::new(SavedLink::Pending);

/// The stderr line for a saved link. It shows the address without the token,
/// then the file. The path comes last, so a script can take everything after
/// "saved in ".
fn link_notice(host: &str, path: &Path) -> String {
    format!(
        "Mobile Runner Studio is running on {host}. Open the private link saved in {}",
        path.display()
    )
}

/// Saves `url` in a new file with a random name, then renames it over
/// `path`, and returns the file, open and locked (shared) for as long as
/// Studio runs, which tells `prune_links` that this Studio is alive. Only
/// this user can read it: mode 0600 on Unix, and on Windows an access list of
/// its own, protected from inheritance, that allows only this user
/// (`private_file`), whatever the runner home allows. Both are checked on the
/// new file before the link is written into it (`verify_private`): a folder
/// whose file system does not keep them (FAT, exFAT, some network shares, a
/// macOS folder whose access list passes entries on to new files) gets no
/// link. A symbolic link or a stale file at `path` is replaced, never
/// written through.
fn save_link(path: &Path, url: &str) -> std::io::Result<std::fs::File> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".studio-url-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    let mut tmp = builder.make_in(dir, private_file)?;
    #[cfg(not(windows))]
    let mut tmp = builder.tempfile_in(dir)?;
    // Returning drops the temporary file, which deletes it.
    verify_private(tmp.as_file()).map_err(|reason| {
        std::io::Error::other(format!(
            "the file would not be private ({reason}). Run Studio in a terminal, or set \
             MOBILE_RUNNER_HOME to a private folder on a local disk"
        ))
    })?;
    tmp.write_all(format!("{url}\n").as_bytes())?;
    // A file system without locks leaves `prune_links` the port check alone.
    let _ = tmp.as_file().lock_shared();
    tmp.persist(path).map_err(|e| e.error)
}

/// Checks that only this account can open `file`, a new link file: it
/// belongs to this account and has no permission for its group or others,
/// and on macOS it has no access list (one inherited from its folder could
/// allow others despite the mode). A file system that ignores the mode shows
/// another one, so this also refuses it.
#[cfg(unix)]
fn verify_private(file: &std::fs::File) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err("it would belong to another account".into());
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "its file system gives it mode {:03o}",
            meta.mode() & 0o777
        ));
    }
    #[cfg(target_os = "macos")]
    if has_access_list(file) {
        return Err("it would get an access list from its folder".into());
    }
    Ok(())
}

/// Whether `file` has an extended access list with at least one entry.
#[cfg(target_os = "macos")]
fn has_access_list(file: &std::fs::File) -> bool {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    // <sys/acl.h>: `acl_type_t` is an enum, `ACL_TYPE_EXTENDED` 0x100 and
    // `ACL_FIRST_ENTRY` 0; `acl_t` and `acl_entry_t` are pointers.
    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_free(object: *mut c_void) -> c_int;
    }
    // SAFETY: `file` is open. A null result means no access list (or a file
    // system without them).
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        return false;
    }
    let mut entry = std::ptr::null_mut();
    // SAFETY: `acl` is valid until it is freed right after.
    let any = unsafe { acl_get_entry(acl, ACL_FIRST_ENTRY, &mut entry) } == 0;
    // SAFETY: `acl` was allocated by `acl_get_fd_np`.
    unsafe { acl_free(acl) };
    any
}

/// Removes the link files of Studios that ended without removing theirs
/// (killed, or crashed). Their tokens open nothing. A file is removed only
/// if all of this holds, and kept otherwise:
/// - it is not `own`, and its name is one that `link_name` makes;
/// - it is a regular file that this account can open to read and write, and
///   on Unix it belongs to this account;
/// - no process holds its lock. Every running Studio keeps its own file
///   locked (`save_link`), also one in another container, or on another
///   computer that shares this folder through a file system that shares
///   locks, where its port may be free;
/// - it holds a Studio link for the port in its name, and nothing else;
/// - its port can be bound here.
///
/// The lock and the port are held while the file is removed, so no new
/// Studio can take that port and save its link there meanwhile.
fn prune_links(dir: &Path, own: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(port) = entry.file_name().to_str().and_then(link_port) else {
            continue;
        };
        if path == own {
            continue;
        }
        let Some(_locked) = dead_link(&path, port) else {
            continue;
        };
        if let Ok(_held) = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The link file at `path`, of a Studio on `port`, open and locked, if
/// `prune_links` may remove it (see there) as far as the file goes.
fn dead_link(path: &Path, port: u16) -> Option<std::fs::File> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    // Write access, as a lock over NFS needs it.
    options.read(true).write(true);
    // Something put there in the meantime must not be followed, and a FIFO
    // must not block the open.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        if meta.uid() != unsafe { libc::geteuid() } {
            return None;
        }
    }
    // Held by a running Studio, or locks fail on this file system.
    file.try_lock().ok()?;
    let mut text = String::new();
    (&file).take(128).read_to_string(&mut text).ok()?;
    is_link_for(&text, port).then_some(file)
}

/// Removes the link file that `Studio::announce` saved, if it still holds
/// this Studio's link, and saves no other. Called on exit: after the MCP
/// server of `mcp --studio` ends, in the Ctrl+C handler, and by `LinkGuard`.
/// A file left by a crash holds a token that opens nothing, and the next
/// Studio on the same home usually removes it (`prune_links`).
pub fn forget_link() {
    SAVED_LINK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .forget();
}

/// Calls `forget_link` when dropped, also when an error or a panic ends the
/// command that started Studio.
pub struct LinkGuard;

impl Drop for LinkGuard {
    fn drop(&mut self) {
        forget_link();
    }
}

fn remove_link(path: &Path, url: &str) {
    let line = format!("{url}\n");
    // Check the type and size first, so a FIFO is never opened, and read at
    // most one byte more than the link.
    let ours = std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() == line.len() as u64)
        && std::fs::File::open(path)
            .and_then(|file| {
                let mut bytes = Vec::new();
                file.take(line.len() as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
            })
            .is_ok_and(|bytes| bytes == line.as_bytes());
    if ours {
        let _ = std::fs::remove_file(path);
    }
}
