use super::super::{sample_tree, tests::process};
use super::*;

const PAGE: u64 = 4096;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}

fn mapped(root: &Path, image: &Image, pid: u32, flags: &[u64]) -> (Source, Reading) {
    process(root, pid, 1, "");
    let dir = root.join(pid.to_string());
    let dev = format!("{:x}:{:x}", libc::major(image.dev), libc::minor(image.dev));
    let base = u64::from(pid) * PAGE;
    let record = |start, end| {
        format!(
            "{:x}-{:x} rw-p {start:08x} {dev} {} /some path/測試/ram.img\n",
            base + start,
            base + end,
            image.inode
        )
    };
    let mut maps = b"1000-2000 r--p 00000000 00:00 0 /path/\xFF\n".to_vec();
    maps.extend(record(0, PAGE).as_bytes());
    maps.extend(record(PAGE, image.bytes).as_bytes());
    fs::write(dir.join("maps"), maps).unwrap();
    let file = File::create(dir.join("pagemap")).unwrap();
    for (i, word) in flags.iter().enumerate() {
        file.write_all_at(&word.to_ne_bytes(), (pid as u64 + i as u64) * 8)
            .unwrap();
    }
    let mut source = Source::process(Some(pid));
    let Source::Process(owner) = &mut source else {
        unreachable!()
    };
    owner.snapshot = Some(Snapshot {
        path: root.join("ram.img"),
        started: 6677,
    });
    let reading = owner.read(|id| sample_tree(root, id, 100, PAGE));
    assert_eq!(reading.state, "ready");
    (source, reading)
}

#[test]
fn same_offsets_only_exclude_copied_swapped_and_exclusive_pages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("ram.img");
    File::create(&path).unwrap().set_len(PAGE * 7).unwrap();
    let image = Image::open(&path, PAGE).unwrap();
    let (a, r1) = mapped(
        root,
        &image,
        20,
        &[SHARED, SHARED, SHARED, SHARED, SHARED, 0, SHARED],
    );
    let (b, r2) = mapped(
        root,
        &image,
        51,
        &[
            SHARED,
            0,
            PRESENT,
            SHARED | SWAPPED,
            SHARED | EXCLUSIVE,
            SHARED,
            SHARED,
        ],
    );
    let rows = [r1, r2];
    let read = || overlap(root, &[&a, &b], &rows, PAGE, deadline());
    assert_eq!(read(), Some(2. / 256.));
    assert_eq!(overlap(root, &[&a, &a], &rows, PAGE, deadline()), None);
    assert_eq!(
        overlap(root, &[&a, &Source::Pending], &rows, PAGE, deadline()),
        None
    );
    assert_eq!(overlap(root, &[&a, &b], &rows, PAGE, Instant::now()), None);
    // A real zero requires complete page tables for every guest.
    fs::write(root.join("51/pagemap"), [0; 58 * 8]).unwrap();
    assert_eq!(read(), Some(0.));
    fs::write(root.join("51/pagemap"), [0; 58 * 8 - 1]).unwrap();
    assert_eq!(read(), None);
    fs::write(root.join("51/pagemap"), [0; 58 * 8]).unwrap();
    let stat = root.join("51/stat");
    fs::write(
        &stat,
        fs::read_to_string(&stat).unwrap().replace("6677", "6678"),
    )
    .unwrap();
    assert_eq!(read(), None);
}

#[test]
fn reject_incomplete_or_ambiguous_mappings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("ram.img");
    let file = File::create(&path).unwrap();
    assert!(Image::open(&path, PAGE).is_none());
    file.set_len(PAGE * 3 + 1).unwrap();
    assert!(Image::open(&path, PAGE).is_none());
    file.set_len(PAGE * 3).unwrap();
    let image = Image::open(&path, PAGE).unwrap();
    let _ = mapped(root, &image, 20, &[SHARED; 3]);
    let guest = root.join("20");
    let view = || image.view(&guest, PAGE, deadline());
    assert_eq!(view(), Some(20 * PAGE));
    let maps = guest.join("maps");
    let original = String::from_utf8_lossy(&fs::read(&maps).unwrap()).into_owned();
    for changed in [
        original.replace("00001000", "00002000"),
        original.replace("15000-17000", "16000-18000"),
        original.replace("rw-p", "rw-s"),
        original.replace(&format!(" {} /", image.inode), " 0 /"),
        original.replace("17000", "16000"),
        original.repeat(2),
    ] {
        fs::write(&maps, changed).unwrap();
        assert_eq!(view(), None);
    }
}

#[test]
fn offsets_span_multiple_chunks_without_counting_padding() {
    let file = tempfile::tempfile().unwrap();
    let pages = 8192 + 67;
    let mut raw = vec![0; pages * 8];
    for index in [0, 63, 64, 8191, 8192, pages - 1] {
        raw[index * 8..index * 8 + 8].copy_from_slice(&SHARED.to_ne_bytes());
    }
    file.write_all_at(&raw, 8).unwrap();
    let mut common = vec![u64::MAX; pages.div_ceil(64)];
    intersect(&file, 1, pages, &mut common, deadline()).unwrap();
    assert_eq!(common.iter().map(|n| n.count_ones()).sum::<u32>(), 6);
    assert_eq!(common.last(), Some(&4));
}
