use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::collections::HashMap;
use std::path::Path;
use walkdir::WalkDir;

/// Sizes of a directory tree.
///
/// `allocated` is what `du` reports (a hardlinked file counts once). `reclaimable` is what deleting
/// the tree would actually free. Blocks shared with files outside the tree are excluded: hardlinks
/// with a link elsewhere, and APFS clones (e.g. the pnpm or bun store). Hardlinks whose links are
/// all inside the tree do count, because deleting the tree frees them (cargo's `target/` is full of these).
/// Clones of each other within the tree are counted as shared, so the figure can run low, never high.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DirSize {
    pub files: u64,
    pub apparent: u64,
    pub allocated: u64,
    pub reclaimable: u64,
    pub shared: u64,
    /// Newest modification time of any file inside (unix seconds). The folder's own mtime only
    /// changes when its direct children do, so files written deep inside would otherwise be missed.
    #[serde(default)]
    pub newest: u64,
}

pub fn measure(path: &Path) -> DirSize {
    measure_filtered(path, |_| true)
}

/// Measure, skipping directories for which `descend` returns false.
pub fn measure_filtered(path: &Path, descend: impl Fn(&walkdir::DirEntry) -> bool) -> DirSize {
    let mut s = DirSize::default();
    // (device, inode) -> (links on disk, links seen in this tree, allocated, private)
    let mut linked: HashMap<(u64, u64), (u64, u64, u64, Option<u64>)> = HashMap::new();
    let walker = WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_type().is_dir() || descend(e));
    for entry in walker.filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(md) = entry.metadata() else { continue };
        s.newest = s.newest.max(md.mtime().max(0) as u64);
        let alloc = md.blocks() * 512;
        if md.nlink() > 1 {
            let e = linked.entry((md.dev(), md.ino())).or_insert_with(|| {
                s.files += 1;
                s.apparent += md.len();
                s.allocated += alloc;
                (md.nlink(), 0, alloc, private_size(entry.path()))
            });
            e.1 += 1;
            continue;
        }
        s.files += 1;
        s.apparent += md.len();
        s.allocated += alloc;
        match private_size(entry.path()) {
            Some(private) => {
                let private = private.min(alloc);
                s.reclaimable += private;
                s.shared += alloc - private;
            }
            None => s.reclaimable += alloc,
        }
    }
    for (nlink, seen, alloc, private) in linked.into_values() {
        // Only freed if every link is inside this tree; even then, clone-shared blocks stay.
        let frees = if seen >= nlink { private.unwrap_or(alloc).min(alloc) } else { 0 };
        s.reclaimable += frees;
        s.shared += alloc - frees;
    }
    s
}

#[cfg(target_os = "macos")]
fn private_size(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }
    extern "C" {
        fn getattrlist(
            path: *const libc::c_char,
            attr_list: *mut AttrList,
            attr_buf: *mut libc::c_void,
            attr_buf_size: libc::size_t,
            options: u32,
        ) -> libc::c_int;
    }
    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
    const FSOPT_NOFOLLOW: u32 = 0x0000_0001;
    const FSOPT_ATTR_CMN_EXTENDED: u32 = 0x0000_0020;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut list = AttrList {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: ATTR_CMNEXT_PRIVATESIZE,
    };
    let mut buf = [0u8; 32];
    let rc = unsafe {
        getattrlist(
            c_path.as_ptr(),
            &mut list,
            buf.as_mut_ptr().cast(),
            buf.len(),
            FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    if rc != 0 {
        return None;
    }
    // Layout: u32 total length, then off_t private size.
    let len = u32::from_ne_bytes(buf[0..4].try_into().ok()?);
    if len < 12 {
        return None;
    }
    let v = i64::from_ne_bytes(buf[4..12].try_into().ok()?);
    Some(v.max(0) as u64)
}

#[cfg(not(target_os = "macos"))]
fn private_size(_path: &Path) -> Option<u64> {
    None
}
