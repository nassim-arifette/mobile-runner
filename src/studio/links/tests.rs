use super::*;

const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

/// The access list of `path`, as SDDL (`D:<flags>(<ace>)...`).
#[cfg(windows)]
fn file_dacl(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    let null = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; `descriptor` is freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null,
            null,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    assert_eq!(status, 0, "GetNamedSecurityInfoW");
    let mut text = std::ptr::null_mut();
    // SAFETY: `descriptor` is valid; `text` is freed below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(
        ok, 0,
        "ConvertSecurityDescriptorToStringSecurityDescriptorW"
    );
    // SAFETY: `text` is NUL-terminated, and both were allocated above.
    unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        LocalFree(descriptor);
        sddl
    }
}

#[test]
fn the_studio_link_file_is_private_and_replaces_what_was_there() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("runner home");
    let name = link_name("127.0.0.1:4100");
    let path = home.join(&name);
    let url = format!("http://127.0.0.1:4100/#{TEST_TOKEN}");
    // A missing home is created, and a stale link from a crash is replaced.
    save_link(&path, "http://127.0.0.1:4100/#stale").unwrap();
    save_link(&path, &url).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{url}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Only this user, whatever the folder allows: a protected access
    // list with one entry, kept by the rename. The entry is compared as
    // the system writes it back: the built-in Administrator (RID 500, as
    // on GitHub's Windows runners) comes back as `LA`, not as its SID.
    #[cfg(windows)]
    {
        let entries = |sddl: &str| {
            sddl.strip_prefix("D:")
                .and_then(|rest| rest.split_once('('))
                .map(|(flags, aces)| (flags.to_owned(), aces.to_owned()))
                .unwrap_or_else(|| panic!("unexpected access list {sddl}"))
        };
        let dacl = file_dacl(&path);
        let want = windows::expected_dacl().unwrap();
        let (flags, aces) = entries(&dacl);
        assert!(flags.contains('P'), "{dacl} is not protected");
        assert_eq!(aces, entries(&want).1, "{dacl}");
        assert!(!aces.contains(")("), "{dacl} has more than one entry");
    }
    // The check that runs before the link is written passes on it, and
    // refuses a file that others could open: here one made the usual
    // way, which takes its folder's access list (Windows) or mode 0644.
    assert_eq!(verify_private(&std::fs::File::open(&path).unwrap()), Ok(()));
    let open = dir.path().join("open.txt");
    let file = std::fs::File::create(&open).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let refused = verify_private(&file).unwrap_err();
    #[cfg(unix)]
    assert_eq!(refused, "its file system gives it mode 644");
    #[cfg(windows)]
    assert!(refused.starts_with("its access list is D:"), "{refused}");
    drop(file);
    std::fs::remove_file(&open).unwrap();
    let names = || -> Vec<String> {
        let entries = std::fs::read_dir(&home).unwrap();
        entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    assert_eq!(names(), [name.as_str()], "no temporary file is left");

    // A symbolic link in its place is replaced, not written through.
    // Windows needs Developer Mode or an administrator to create one.
    let target = dir.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    std::fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&target, &path).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&target, &path).is_ok();
    assert!(linked || cfg!(windows));
    if linked {
        save_link(&path, &url).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{url}\n"));
        assert_eq!(names(), [name.as_str()]);
    }
}

#[test]
fn the_studio_link_file_is_removed_only_while_it_holds_this_studio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(link_name("127.0.0.1:4100"));
    let ours = format!("http://127.0.0.1:4100/#{TEST_TOKEN}");
    let theirs = format!("http://127.0.0.1:4100/#{}", "cd".repeat(24));
    remove_link(&path, &ours);
    // A later Studio on the same port, after this one ended, saved its
    // link there.
    save_link(&path, &theirs).unwrap();
    remove_link(&path, &ours);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{theirs}\n")
    );
    // The same link with more after it is not this Studio's either.
    std::fs::write(&path, format!("{ours}\n\n")).unwrap();
    remove_link(&path, &ours);
    assert!(path.is_file());
    std::fs::remove_file(&path).unwrap();

    let mut saved = SavedLink::Pending;
    saved.save(&path, &ours).unwrap().unwrap();
    assert!(path.is_file());
    saved.forget();
    assert!(!path.exists());
    // Once Studio is closing (Ctrl+C came first), nothing is saved, as
    // nothing would remove it. Exit after Ctrl+C forgets a second time.
    assert!(saved.save(&path, &ours).is_none());
    assert!(!path.exists());
    saved.forget();
}

#[test]
fn failed_publication_keeps_the_previous_link_tracked_for_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(link_name("127.0.0.1:4100"));
    let url = format!("http://127.0.0.1:4100/#{TEST_TOKEN}");
    let mut saved = SavedLink::Pending;
    saved.save(&path, &url).unwrap().unwrap();

    // A regular file cannot also be the parent directory of a second link.
    let invalid = path.join(link_name("127.0.0.1:4101"));
    assert!(saved.save(&invalid, &url).unwrap().is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{url}\n"));

    saved.forget();
    assert!(!path.exists());
}

#[test]
fn link_files_are_named_by_port_and_only_dead_studios_files_are_pruned() {
    assert_eq!(link_name("127.0.0.1:4100"), "studio-url-4100.txt");
    assert_eq!(link_port("studio-url-4100.txt"), Some(4100));
    for name in [
        "studio-url.txt",
        "studio-url-.txt",
        "studio-url-+4100.txt",
        "studio-url-04100.txt",
        "studio-url-0.txt",
        "studio-url-70000.txt",
        "studio-url-4100.txt.bak",
        ".studio-url-4100.txt",
        "studio-prefs.json",
    ] {
        assert_eq!(link_port(name), None, "{name}");
    }
    let token = "ab".repeat(24);
    let url = |port: u16| format!("http://127.0.0.1:{port}/#{token}");
    let link = |port: u16| format!("{}\n", url(port));
    assert!(is_link_for(&link(4100), 4100));
    for text in [
        link(4101),
        link(4100).trim_end().to_owned(),
        format!("{}\n", link(4100)),
        link(4100).to_uppercase().replace("HTTP", "http"),
        format!("http://127.0.0.1:4100/#{}\n", "ab".repeat(23)),
        "notes\n".to_owned(),
    ] {
        assert!(!is_link_for(&text, 4100), "{text}");
    }

    // Each port stays bound until its file is checked, so no other test
    // takes it meanwhile; `busy` stands for a Studio still listening.
    let dir = tempfile::tempdir().unwrap();
    let bind = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = |listener: &std::net::TcpListener| listener.local_addr().unwrap().port();
    let (own_port, busy) = (bind(), bind());
    let freed: Vec<_> = (0..4).map(|_| bind()).collect();
    let file = |port: u16| dir.path().join(link_name(&format!("127.0.0.1:{port}")));
    let own = file(port(&own_port));
    let alive = file(port(&busy));
    let [dead, locked, notes, folder] = [0, 1, 2, 3].map(|n| file(port(&freed[n])));
    for path in [&own, &alive, &dead, &locked] {
        let port = link_port(&path.file_name().unwrap().to_string_lossy()).unwrap();
        std::fs::write(path, link(port)).unwrap();
    }
    std::fs::write(&notes, "notes\n").unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(dir.path().join("studio-url.txt"), "other").unwrap();
    std::fs::write(dir.path().join("studio-prefs.json"), "{}").unwrap();
    // A Studio in another container, or on another computer that shares
    // this folder, holds the lock of its file, and its port is free here.
    let elsewhere = std::fs::File::open(&locked).unwrap();
    elsewhere.lock_shared().unwrap();
    drop(freed);
    prune_links(dir.path(), &own);
    // Only the file of a dead Studio goes: unlocked, its port free, and
    // holding a Studio link for it.
    assert!(!dead.exists());
    for kept in [&own, &alive, &locked, &notes] {
        assert!(kept.is_file(), "{}", kept.display());
    }
    assert!(folder.is_dir());
    assert!(dir.path().join("studio-url.txt").is_file());
    assert!(dir.path().join("studio-prefs.json").is_file());
    // Once those Studios end, their files go too; this Studio's own file
    // never does.
    drop((elsewhere, busy));
    prune_links(dir.path(), &own);
    assert!(!alive.exists() && !locked.exists());
    assert!(own.is_file() && notes.is_file());
    drop(own_port);

    // A Studio's own file is locked while it runs, and so never pruned.
    let held = bind();
    let path = file(port(&held));
    let saved = save_link(&path, &url(port(&held))).unwrap();
    drop(held);
    prune_links(dir.path(), &own);
    assert!(path.is_file());
    drop(saved);
    prune_links(dir.path(), &own);
    assert!(!path.exists());
}

#[test]
fn the_studio_link_notice_names_the_address_and_ends_with_the_file() {
    let path = Path::new("/home/someone/runner home/studio-url-4100.txt");
    let line = link_notice("127.0.0.1:4100", path);
    assert_eq!(
        line,
        "Mobile Runner Studio is running on 127.0.0.1:4100. Open the private link saved in /home/someone/runner home/studio-url-4100.txt"
    );
    assert_eq!(
        line.split_once(" saved in ").unwrap().1,
        path.display().to_string()
    );
}
