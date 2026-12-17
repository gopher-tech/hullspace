//! What a scan covers when nobody picks a folder: the whole home folder, minus places that never hold
//! project artifacts or must never be touched, plus projects that apps know about outside it.

use std::path::{Path, PathBuf};

/// Folders directly under $HOME that hold tools' own data, not projects. Their `node_modules`,
/// virtualenvs and model blobs belong to the tool (global npm packages under ~/.nvm, conda's own
/// packages, Ollama models); global caches are covered by `hullspace caches` instead.
const HOME_TOOL_DIRS: &[&str] = &[
    "Library",
    ".Trash",
    "Applications",
    ".cache",
    ".cargo",
    ".rustup",
    ".npm",
    ".nvm",
    ".pnpm-store",
    ".bun",
    ".deno",
    ".yarn",
    ".gradle",
    ".m2",
    ".android",
    ".ollama",
    ".lmstudio",
    ".docker",
    ".orbstack",
    ".colima",
    ".lima",
    ".vscode",
    ".vscode-insiders",
    ".cursor",
    ".windsurf",
    ".pyenv",
    ".rbenv",
    ".local",
    ".conda",
    "anaconda3",
    "miniconda3",
    "miniforge3",
    "go",
    ".hullspace",
    ".expo",
];

/// Package-style folders that Finder shows as one file. Their insides belong to the app or library
/// (an Electron app's node_modules, a Photos library's caches); cleaning anything in them breaks it.
const BUNDLE_SUFFIXES: &[&str] = &[
    ".app",
    ".photoslibrary",
    ".musiclibrary",
    ".tvlibrary",
    ".photolibrary",
    ".fcpbundle",
    ".logicx",
    ".band",
    ".vmwarevm",
    ".pvm",
    ".utm",
    ".bundle",
    ".framework",
    ".xcframework",
    ".sparsebundle",
];

/// Why the walk should not go into this folder, if it shouldn't. `home` is the user's home folder.
pub fn prune(path: &Path, home: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy();
    if BUNDLE_SUFFIXES.iter().any(|s| name.len() > s.len() && name.ends_with(s)) {
        return Some("app or library bundle");
    }
    if path.parent() == Some(home) && HOME_TOOL_DIRS.contains(&name.as_ref()) {
        return Some("tool data or system folder");
    }
    None
}

/// A folder kept in sync by a cloud service. Anything moved out of it is deleted on every other
/// device too, so its artifacts are listed but never offered.
#[derive(Debug, Clone)]
pub struct SyncRoot {
    pub path: PathBuf,
    pub service: String,
}

pub fn sync_roots(home: &Path) -> Vec<SyncRoot> {
    let mut roots = Vec::new();
    let mut add = |path: PathBuf, service: &str| {
        let path = path.canonicalize().unwrap_or(path);
        if path.is_dir() && !roots.iter().any(|r: &SyncRoot| r.path == path) {
            roots.push(SyncRoot { path, service: service.to_string() });
        }
    };
    // Dropbox records its folders (personal and business) here; older installs use ~/Dropbox.
    if let Ok(s) = std::fs::read_to_string(home.join(".dropbox/info.json")) {
        if let Ok(serde_json::Value::Object(accounts)) = serde_json::from_str(&s) {
            for acct in accounts.values() {
                if let Some(p) = acct.get("path").and_then(|p| p.as_str()) {
                    add(PathBuf::from(p), "Dropbox");
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(home) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let service = if name.starts_with("Dropbox") || name.ends_with(" Dropbox") {
                "Dropbox"
            } else if name.starts_with("OneDrive") {
                "OneDrive"
            } else if name.starts_with("Google Drive") {
                "Google Drive"
            } else if name == "Box" || name == "Box Sync" || name == "pCloud Drive" {
                "cloud sync"
            } else {
                continue;
            };
            add(e.path(), service);
        }
    }
    // File-provider services (iCloud Drive, newer Dropbox/OneDrive/Google Drive).
    add(home.join("Library/Mobile Documents"), "iCloud Drive");
    if let Ok(entries) = std::fs::read_dir(home.join("Library/CloudStorage")) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let service = name.split('-').next().unwrap_or("cloud sync").to_string();
            add(e.path(), &service);
        }
    }
    // iCloud "Desktop & Documents" syncs those two folders in place.
    for dir in ["Desktop", "Documents"] {
        let p = home.join(dir);
        if icloud_synced(&p) {
            add(p, "iCloud Drive");
        }
    }
    roots
}

/// iCloud Desktop & Documents marks the synced folders with a file-provider extended attribute.
fn icloud_synced(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false };
    let mut buf = vec![0u8; 4096];
    // SAFETY: valid NUL-terminated path and a buffer of the length we pass.
    #[cfg(target_os = "macos")]
    let n = unsafe { libc::listxattr(c.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), libc::XATTR_NOFOLLOW) };
    #[cfg(not(target_os = "macos"))]
    let n = unsafe { libc::listxattr(c.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    if n <= 0 {
        return false;
    }
    buf.truncate(n as usize);
    buf.split(|b| *b == 0).any(|a| a.starts_with(b"com.apple.file-provider-domain-id"))
}

/// Why nothing at `path` may ever be offered, whatever the policy: inside a cloud-synced folder or
/// inside an app/library bundle. Checked at scan time and again right before anything moves.
/// `in_checkout`: the artifact sits inside a git checkout.
pub fn never_offer(path: &Path, home: &Path, in_checkout: bool, sync: &[SyncRoot]) -> Option<String> {
    // The home folder isn't a project, even with a stray package.json in it: `~/node_modules` or
    // `~/.expo` there are global installs or a tool's own state.
    if path.parent() == Some(home) {
        return Some("directly in your home folder, which isn't a project".into());
    }
    never_offer_item(path, home, in_checkout, sync)
}

/// The same rules for a whole project or a single file, which may well live directly in home.
pub fn never_offer_item(path: &Path, home: &Path, in_checkout: bool, sync: &[SyncRoot]) -> Option<String> {
    // Hidden folders in home belong to tools: editor extensions, installed drivers, plugins. Their
    // node_modules can't be rebuilt by you. Git checkouts in them (agent worktrees) are projects.
    if !in_checkout {
        if let Some(top) = path.strip_prefix(home).ok().and_then(|r| r.components().next()) {
            let name = top.as_os_str().to_string_lossy();
            if name.starts_with('.') {
                return Some(format!("inside ~/{name}, a tool's own folder rather than a project"));
            }
        }
    }
    if let Some(r) = synced_by(path, sync) {
        return Some(format!(
            "inside {} ({}): removing it would delete it on your other devices too",
            r.service,
            crate::util::display_path(&r.path)
        ));
    }
    let in_bundle = path.ancestors().skip(1).any(|a| {
        a.file_name()
            .map(|n| n.to_string_lossy())
            .is_some_and(|n| BUNDLE_SUFFIXES.iter().any(|s| n.len() > s.len() && n.ends_with(s)))
    });
    in_bundle.then(|| "inside an app or library bundle".to_string())
}

/// The cloud service that syncs `path`, if any.
pub fn synced_by<'a>(path: &Path, roots: &'a [SyncRoot]) -> Option<&'a SyncRoot> {
    roots.iter().find(|r| path.starts_with(&r.path))
}

/// Projects that apps know about, wherever they live (e.g. Unity Hub's list). Used to also scan
/// projects outside the main root.
pub fn known_projects(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let hub = home.join("Library/Application Support/UnityHub/projects-v1.json");
    if let Ok(s) = std::fs::read_to_string(hub) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
            if let Some(data) = v.get("data").and_then(|d| d.as_object()) {
                for (k, p) in data {
                    let path = p.get("path").and_then(|x| x.as_str()).unwrap_or(k);
                    let path = PathBuf::from(path);
                    if path.is_dir() {
                        out.push(path);
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_bundles_anywhere_and_tool_dirs_only_at_home() {
        let home = Path::new("/Users/me");
        assert!(prune(Path::new("/Users/me/dev/x/dist/Foo.app"), home).is_some());
        assert!(prune(Path::new("/Users/me/Pictures/Photos Library.photoslibrary"), home).is_some());
        assert!(prune(Path::new("/Users/me/Library"), home).is_some());
        assert!(prune(Path::new("/Users/me/.nvm"), home).is_some());
        // Only directly under home: a project's own `go` or `Library` folder is still scanned.
        assert!(prune(Path::new("/Users/me/dev/go"), home).is_none());
        assert!(prune(Path::new("/Users/me/dev/game/Library"), home).is_none());
        assert!(prune(Path::new("/Users/me/dev"), home).is_none());
        // ".app" alone isn't a bundle name.
        assert!(prune(Path::new("/Users/me/dev/.app"), home).is_none());
    }

    #[test]
    fn finds_dropbox_folders_from_info_json_and_names() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        std::fs::create_dir_all(home.join(".dropbox")).unwrap();
        std::fs::create_dir_all(home.join("Work Files")).unwrap();
        std::fs::create_dir_all(home.join("Dropbox (Personal)")).unwrap();
        std::fs::create_dir_all(home.join("dev")).unwrap();
        let info = serde_json::json!({"business": {"path": home.join("Work Files")}});
        std::fs::write(home.join(".dropbox/info.json"), info.to_string()).unwrap();
        let roots = sync_roots(&home);
        assert!(synced_by(&home.join("Work Files/proj/node_modules"), &roots).is_some_and(|r| r.service == "Dropbox"));
        assert!(synced_by(&home.join("Dropbox (Personal)/x"), &roots).is_some());
        assert!(synced_by(&home.join("dev/x"), &roots).is_none());
    }

    #[test]
    fn never_offers_synced_or_bundled() {
        let sync = vec![SyncRoot { path: PathBuf::from("/Users/me/Dropbox"), service: "Dropbox".into() }];
        let home = Path::new("/Users/me");
        assert!(never_offer(Path::new("/Users/me/Dropbox/p/node_modules"), home, true, &sync).unwrap().contains("Dropbox"));
        assert!(never_offer(Path::new("/Users/me/Apps/X.app/Contents/Resources/app/node_modules"), home, false, &sync).is_some());
        assert!(never_offer(Path::new("/Users/me/node_modules"), home, false, &sync).is_some());
        assert!(never_offer(Path::new("/Users/me/dev/p/node_modules"), home, false, &sync).is_none());
        // Tool folders: an editor extension's deps are never offered; an agent worktree there is.
        assert!(never_offer(Path::new("/Users/me/.kiro/extensions/x/node_modules"), home, false, &sync).is_some());
        assert!(never_offer(Path::new("/Users/me/.config/agent/worktrees/w/node_modules"), home, true, &sync).is_none());
    }

    #[test]
    fn reads_unity_hub_projects() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let proj = home.join("Games/Ezcape");
        std::fs::create_dir_all(&proj).unwrap();
        let hub = home.join("Library/Application Support/UnityHub");
        std::fs::create_dir_all(&hub).unwrap();
        let json = serde_json::json!({"schema_version": "v1", "data": {
            proj.to_string_lossy(): {"path": proj},
            "/nowhere/gone": {"path": "/nowhere/gone"},
        }});
        std::fs::write(hub.join("projects-v1.json"), json.to_string()).unwrap();
        assert_eq!(known_projects(home), vec![proj]);
    }
}
