//! Optional backups of build folders before `purge` deletes them.
//!
//! Each purged item is streamed as ONE `<name>@<time>.tar.zst` file to the backup target (a local
//! folder, or `host:/path` over ssh), its SHA-256 is checked on the far side, and only then is the
//! quarantined copy deleted. A backup that fails or doesn't verify keeps the item in quarantine.
//! One file per item (not a mirror of thousands of small files) is fast to copy and verify on a
//! NAS, and makes old backups cheap to prune.
//!
//! Records live in `~/.hullspace/backups.jsonl`; a copy of each line goes to `INDEX.tsv` on the target.

use crate::policy::Backup;
use crate::util::{hullspace_dir, home, now};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub at: u64,
    pub original: PathBuf,
    pub what: String,
    /// Size on disk before archiving.
    pub bytes: u64,
    /// `host:/path/file.tar.zst` or a local path.
    pub archive: String,
    pub archive_bytes: u64,
    pub sha256: String,
    /// Whether the original was a folder (older records lack it and fall back to guessing).
    #[serde(default)]
    pub is_dir: Option<bool>,
}

pub enum Target {
    Ssh { host: String, base: String },
    Local(PathBuf),
}

/// Only two forms are accepted, both absolute: `host:/abs/path` (ssh) or `/abs/path` (local, `~/` allowed).
/// Anything else (relative paths, `host:rel`, `host:~/x`) is refused rather than guessed at: a wrong guess
/// would put backups somewhere unexpected and then delete the originals.
pub fn parse_target(t: &str) -> Result<Target> {
    let t = t.trim();
    if t.is_empty() {
        bail!("no backup target set");
    }
    if let Some(rest) = t.strip_prefix("~/") {
        return Ok(Target::Local(home().join(rest)));
    }
    if t.starts_with('/') {
        return Ok(Target::Local(PathBuf::from(t)));
    }
    if let Some((host, path)) = t.split_once(':') {
        if host.is_empty() || host.starts_with('-') || host.contains('/') || host.chars().any(char::is_whitespace) {
            bail!("backup target {t:?}: {host:?} isn't a valid ssh host");
        }
        if !path.starts_with('/') {
            bail!("backup target {t:?}: the path on {host} must be absolute, like {host}:/volume1/backups/hullspace");
        }
        return Ok(Target::Ssh { host: host.into(), base: path.trim_end_matches('/').into() });
    }
    bail!("backup target {t:?} must be an absolute folder (/Volumes/Backup/hullspace) or host:/absolute/path")
}

/// Apps started from Finder get a minimal PATH, so look in the usual places too.
pub fn tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs.extend(["anaconda3/bin", "miniconda3/bin", "miniforge3/bin"].map(|d| home().join(d)));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn ssh(host: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "--", host]);
    c
}

/// Single-quote for a remote POSIX shell.
fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Is the target usable right now? Used before a purge starts, so an offline target is reported once
/// instead of failing every item. Creates nothing: it checks that the folder, or the nearest folder above
/// it that exists, is writable (archiving creates the rest).
pub fn check(cfg: &Backup) -> Result<()> {
    tool("zstd").context("zstd isn't installed (brew install zstd); backups need it")?;
    match parse_target(&cfg.target)? {
        Target::Ssh { host, base } => {
            let ok = ssh(&host)
                .arg(format!(
                    "d={b}; while [ ! -e \"$d\" ]; do d=$(dirname \"$d\"); done; test -d \"$d\" && test -w \"$d\" && command -v sha256sum >/dev/null",
                    b = q(&base)
                ))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                bail!("backup target {host}:{base} isn't reachable or writable (ssh, or sha256sum missing there)");
            }
        }
        Target::Local(p) => {
            let mut d = p.as_path();
            while !d.exists() {
                d = d.parent().context("backup folder has no existing parent")?;
            }
            let probe = d.join(format!(".hullspace-write-test-{}", unique()));
            std::fs::File::create(&probe).with_context(|| format!("backup folder {} isn't writable", d.display()))?;
            let _ = std::fs::remove_file(probe);
        }
    }
    Ok(())
}

pub fn wants(cfg: &Backup, what: &str) -> bool {
    !cfg.target.trim().is_empty() && cfg.kinds.iter().any(|k| k == what || k == "all")
}

/// Where an item's archive goes: the original path (home-relative) as folders, then
/// `<name>@<time>-<unique>.tar.zst`. The suffix keeps two backups of the same path made in the same second
/// (the same folder quarantined twice, purged together) from sharing a name.
fn archive_rel(original: &Path, at: u64) -> String {
    let rel = original.strip_prefix(home()).unwrap_or(original);
    let mut parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().replace(['\'', '\n', '\t'], "_")),
            _ => None,
        })
        .collect();
    let name = parts.pop().unwrap_or_else(|| "item".into());
    parts.push(format!("{name}@{at}-{}.tar.zst", unique()));
    parts.join("/")
}

fn unique() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, N.fetch_add(1, Ordering::Relaxed))
}

fn wait_ok(mut c: Child, what: &str) -> Result<()> {
    let st = c.wait().with_context(|| format!("waiting for {what}"))?;
    if !st.success() {
        bail!("{what} failed ({st})");
    }
    Ok(())
}

/// Archive `stored` (the item's current location, e.g. inside quarantine), verify, and record it.
pub(crate) fn archive(stored: &Path, original: &Path, what: &str, bytes: u64, cfg: &Backup) -> Result<Record> {
    let zstd = tool("zstd").context("zstd isn't installed (brew install zstd)")?;
    let at = now();
    let rel = archive_rel(original, at);
    let target = parse_target(&cfg.target)?;

    // tar the folder's contents (or the single file) | zstd -> our hasher + the sink.
    let mut tar = Command::new("tar");
    if stored.is_dir() {
        tar.arg("-C").arg(stored).args(["-cf", "-", "."]);
    } else {
        tar.arg("-C").arg(stored.parent().unwrap_or(Path::new("/"))).args(["-cf", "-"]).arg(stored.file_name().unwrap_or_default());
    }
    let mut tar = tar.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting tar")?;
    let mut z = Command::new(&zstd)
        .args(["-q", "-T0", "-3", "-c"])
        .stdin(tar.stdout.take().unwrap())
        .stdout(Stdio::piped())
        .spawn()
        .context("starting zstd")?;
    let mut hasher = sha256_cmd().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().context("starting shasum")?;

    let (archive, mut sink, mut sink_child): (String, Box<dyn Write>, Option<Child>) = match &target {
        Target::Ssh { host, base } => {
            let f = format!("{base}/{rel}");
            let dir = Path::new(&f).parent().unwrap().to_string_lossy().to_string();
            let mut c = ssh(host)
                .arg(format!("mkdir -p {d} && cat > {p}", d = q(&dir), p = q(&format!("{f}.part"))))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .context("starting ssh")?;
            let w = Box::new(c.stdin.take().unwrap());
            (format!("{host}:{f}"), w, Some(c))
        }
        Target::Local(base) => {
            let f = base.join(&rel);
            std::fs::create_dir_all(f.parent().unwrap())?;
            let w = Box::new(std::fs::OpenOptions::new().write(true).create_new(true).open(f.with_extension("zst.part"))?);
            (f.display().to_string(), w, None)
        }
    };

    let mut out = z.stdout.take().unwrap();
    let mut hin = hasher.stdin.take().unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let mut archive_bytes = 0u64;
    let copy: Result<()> = (|| {
        loop {
            let n = out.read(&mut buf)?;
            if n == 0 {
                break;
            }
            archive_bytes += n as u64;
            hin.write_all(&buf[..n])?;
            sink.write_all(&buf[..n])?;
        }
        Ok(())
    })();
    drop(hin);
    drop(sink);
    let finished = copy
        .and_then(|()| wait_ok(tar, "tar"))
        .and_then(|()| wait_ok(z, "zstd"))
        .and_then(|()| sink_child.take().map_or(Ok(()), |c| wait_ok(c, "upload")));
    let hash_out = hasher.wait_with_output().context("shasum")?;
    let sha256 = String::from_utf8_lossy(&hash_out.stdout).split_whitespace().next().unwrap_or("").to_string();

    // Verify what actually landed, then move it into place. Any failure removes the partial file.
    let verified: Result<()> = finished.and_then(|()| {
        if sha256.len() != 64 {
            bail!("couldn't hash the archive");
        }
        match &target {
            Target::Ssh { host, base } => {
                let f = format!("{base}/{rel}");
                let part = format!("{f}.part");
                // sync first, so the checksum is read back from what's actually on the disk, not just in memory.
                let got = ssh(host).arg(format!("sync && sha256sum {}", q(&part))).stdin(Stdio::null()).output()?;
                let got = String::from_utf8_lossy(&got.stdout).split_whitespace().next().unwrap_or("").to_string();
                if got != sha256 {
                    bail!("the copy on {host} doesn't match (checksum {got:.12} vs {sha256:.12})");
                }
                let line = format!("{at}\t{sha256}\t{rel}\t{}\t{bytes}", original.display());
                let ok = ssh(host)
                    // `ln` refuses to replace an existing file, unlike `mv`.
                    .arg(format!("ln {p} {f} && rm {p} && printf '%s\\n' {l} >> {i} && sync", p = q(&part), f = q(&f), l = q(&line), i = q(&format!("{base}/INDEX.tsv"))))
                    .stdin(Stdio::null())
                    .status()?
                    .success();
                if !ok {
                    bail!("couldn't finalize the archive on {host}");
                }
            }
            Target::Local(base) => {
                let f = base.join(&rel);
                let part = f.with_extension("zst.part");
                let got = sha256_cmd().arg(&part).output()?;
                let got = String::from_utf8_lossy(&got.stdout).split_whitespace().next().unwrap_or("").to_string();
                if got != sha256 {
                    bail!("the local copy doesn't match its checksum");
                }
                std::fs::File::open(&part)?.sync_all()?;
                std::fs::hard_link(&part, &f).with_context(|| format!("{} already exists", f.display()))?;
                std::fs::remove_file(&part)?;
                if let Some(d) = f.parent() {
                    std::fs::File::open(d)?.sync_all()?;
                }
            }
        }
        Ok(())
    });
    if let Err(e) = verified {
        match &target {
            Target::Ssh { host, base } => {
                let _ = ssh(host).arg(format!("rm -f {}", q(&format!("{base}/{rel}.part")))).stdin(Stdio::null()).status();
            }
            Target::Local(base) => {
                let _ = std::fs::remove_file(base.join(&rel).with_extension("zst.part"));
            }
        }
        return Err(e);
    }

    let rec = Record {
        id: format!("{at}-{}", &sha256[..8]),
        at,
        original: original.to_path_buf(),
        what: what.to_string(),
        bytes,
        archive,
        archive_bytes,
        sha256,
        is_dir: Some(stored.is_dir()),
    };
    append(&rec)?;
    Ok(rec)
}

fn path() -> Result<PathBuf> {
    Ok(hullspace_dir()?.join("backups.jsonl"))
}

fn append(r: &Record) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path()?)?;
    writeln!(f, "{}", serde_json::to_string(r)?)?;
    Ok(())
}

pub fn list() -> Vec<Record> {
    let Ok(p) = path() else { return vec![] };
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

pub fn find(id: &str) -> Result<Record> {
    list().into_iter().rev().find(|r| r.id == id).with_context(|| format!("no backup {id}; see `hullspace backups`"))
}

/// Unpack a backup to its original location. Refuses if anything is already there. The stream is
/// checksummed on the way in, and a mismatch removes what was unpacked.
pub(crate) fn restore(id: &str) -> Result<crate::quarantine::ActionReport> {
    crate::compat::guard_mutation()?;
    restore_record(&find(id)?)
}

fn restore_record(rec: &Record) -> Result<crate::quarantine::ActionReport> {
    if std::fs::symlink_metadata(&rec.original).is_ok() {
        bail!("{} already exists; move it away first", rec.original.display());
    }
    let zstd = tool("zstd").context("zstd isn't installed (brew install zstd)")?;
    let mut src: Child = match rec.archive.split_once(':').filter(|(h, p)| !h.contains('/') && p.starts_with('/')) {
        Some((host, f)) => ssh(host).arg(format!("cat {}", q(f))).stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?,
        None => Command::new("cat").arg(&rec.archive).stdout(Stdio::piped()).spawn()?,
    };
    let mut hasher = sha256_cmd().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut z = Command::new(&zstd).args(["-q", "-d", "-c"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let tmp = rec.original.with_file_name(format!(
        ".hullspace-restore-{}",
        rec.original.file_name().unwrap_or_default().to_string_lossy()
    ));
    // A leftover from an interrupted restore must not be merged into this one.
    if tmp.exists() {
        bail!("{} is left over from an earlier restore; move it away first", tmp.display());
    }
    if let Some(parent) = tmp.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir(&tmp)?;
    let tar = Command::new("tar").arg("-C").arg(&tmp).args(["-xf", "-"]).stdin(z.stdout.take().unwrap()).spawn()?;

    let mut out = src.stdout.take().unwrap();
    let mut zin = z.stdin.take().unwrap();
    let mut hin = hasher.stdin.take().unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let copy: Result<()> = (|| {
        loop {
            let n = out.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hin.write_all(&buf[..n])?;
            zin.write_all(&buf[..n])?;
        }
        Ok(())
    })();
    drop(zin);
    drop(hin);
    let done = copy
        .and_then(|()| wait_ok(src, "download"))
        .and_then(|()| wait_ok(z, "zstd"))
        .and_then(|()| wait_ok(tar, "tar"));
    let got = String::from_utf8_lossy(&hasher.wait_with_output()?.stdout).split_whitespace().next().unwrap_or("").to_string();
    let ok = done.and_then(|()| if got == rec.sha256 { Ok(()) } else { bail!("backup checksum mismatch; it may be damaged") });
    if let Err(e) = ok {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    // A folder archive was made from its contents ("."); a single file sits inside tmp by name.
    let single = rec.original.file_name().map(|n| tmp.join(n)).filter(|p| p.is_file());
    let is_file = match rec.is_dir {
        Some(d) => !d,
        None => single.is_some() && std::fs::read_dir(&tmp)?.count() == 1,
    };
    let placed: Result<()> = (|| {
        if is_file {
            let f = single.context("the archive doesn't contain the file")?;
            // hard_link fails if something appeared at the original path meanwhile; rename would replace it.
            std::fs::hard_link(&f, &rec.original).with_context(|| format!("{} appeared during the restore", rec.original.display()))?;
            std::fs::remove_dir_all(&tmp)?;
        } else {
            if std::fs::symlink_metadata(&rec.original).is_ok() {
                bail!("{} appeared during the restore", rec.original.display());
            }
            std::fs::rename(&tmp, &rec.original)?;
        }
        Ok(())
    })();
    if let Err(e) = placed {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    Ok(crate::quarantine::ActionReport {
        done: vec![(rec.original.clone(), rec.bytes)],
        output: vec![format!("restored from {}", rec.archive)],
        ..Default::default()
    })
}


/// A SHA-256 hasher command printing "<hex>  <name>": `shasum` ships with macOS, `sha256sum` with Linux
/// (shasum is a Perl script that minimal Linux systems lack).
fn sha256_cmd() -> Command {
    if cfg!(target_os = "linux") {
        Command::new("sha256sum")
    } else {
        let mut c = Command::new("shasum");
        c.args(["-a", "256"]);
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn round_trip_local_target() {
        if tool("zstd").is_none() {
            eprintln!("zstd not installed; skipping");
            return;
        }
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("ds"));
        let item = t.path().join("proj/target");
        fs::create_dir_all(item.join("release/deps")).unwrap();
        fs::write(item.join("release/deps/a.rlib"), vec![3u8; 200_000]).unwrap();
        fs::write(item.join("release/app"), b"binary").unwrap();
        let cfg = Backup { target: t.path().join("vault").display().to_string(), kinds: vec!["rust-target".into()] };
        check(&cfg).unwrap();
        assert!(wants(&cfg, "rust-target") && !wants(&cfg, "node-modules"));

        let rec = archive(&item, &item, "rust-target", 200_006, &cfg).unwrap();
        assert!(Path::new(&rec.archive).is_file(), "archive written");
        assert!(rec.archive.ends_with(".tar.zst"));

        // Original gone (as after a purge), then restore puts it back byte-for-byte.
        fs::remove_dir_all(&item).unwrap();
        restore_record(&rec).unwrap();
        assert_eq!(fs::read(item.join("release/app")).unwrap(), b"binary");
        assert_eq!(fs::read(item.join("release/deps/a.rlib")).unwrap().len(), 200_000);

        // Refuses to overwrite.
        assert!(restore_record(&rec).is_err());

        // A damaged archive is caught and nothing is left behind.
        fs::remove_dir_all(&item).unwrap();
        let mut bytes = fs::read(&rec.archive).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        fs::write(&rec.archive, bytes).unwrap();
        assert!(restore_record(&rec).is_err());
        assert!(!item.exists());
    }

    /// Two backups of the same path in the same second must get different file names, or the second
    /// would overwrite the first.
    #[test]
    fn same_path_twice_in_one_second_keeps_both() {
        if tool("zstd").is_none() {
            return;
        }
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("ds"));
        let cfg = Backup { target: t.path().join("vault").display().to_string(), kinds: vec!["all".into()] };
        let (a, b) = (t.path().join("q1/target"), t.path().join("q2/target"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("f"), b"first").unwrap();
        fs::write(b.join("f"), b"second").unwrap();
        let original = t.path().join("proj/target");
        let r1 = archive(&a, &original, "rust-target", 5, &cfg).unwrap();
        let r2 = archive(&b, &original, "rust-target", 6, &cfg).unwrap();
        assert_ne!(r1.archive, r2.archive);
        restore_record(&r1).unwrap();
        assert_eq!(fs::read(original.join("f")).unwrap(), b"first");
        fs::remove_dir_all(&original).unwrap();
        restore_record(&r2).unwrap();
        assert_eq!(fs::read(original.join("f")).unwrap(), b"second");
    }

    /// A single-file item, and a folder holding one file of the folder's own name, both come back as they were.
    #[test]
    fn file_vs_folder_restored_as_it_was() {
        if tool("zstd").is_none() {
            return;
        }
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("ds"));
        let cfg = Backup { target: t.path().join("vault").display().to_string(), kinds: vec!["all".into()] };
        let dir = t.path().join("p/build");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("build"), b"x").unwrap();
        let r = archive(&dir, &dir, "js-build-output", 1, &cfg).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        restore_record(&r).unwrap();
        assert!(dir.is_dir() && dir.join("build").is_file());
    }

    #[test]
    fn targets_must_be_absolute() {
        assert!(matches!(parse_target("nas:/volume1/b").unwrap(), Target::Ssh { .. }));
        assert!(matches!(parse_target("user@nas:/b/").unwrap(), Target::Ssh { .. }));
        assert!(matches!(parse_target("/Volumes/Backup").unwrap(), Target::Local(_)));
        match parse_target("~/backups").unwrap() {
            Target::Local(p) => assert_eq!(p, home().join("backups")),
            _ => panic!(),
        }
        for bad in ["backups", "nas:backups", "user@nas:~/b", "-oProxyCommand=x:/y", "~nas", ""] {
            assert!(parse_target(bad).is_err(), "{bad} should be refused");
        }
    }

    /// Real ssh target, opt-in: HULLSPACE_TEST_SSH_TARGET=host:/tmp/path cargo test -p hullspace-core ssh_
    #[test]
    fn ssh_round_trip() {
        let Ok(target) = std::env::var("HULLSPACE_TEST_SSH_TARGET") else { return };
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("ds"));
        let item = t.path().join("game/unity/Library");
        fs::create_dir_all(item.join("PackageCache/com.x")).unwrap();
        fs::write(item.join("PackageCache/com.x/big.bin"), vec![9u8; 3_000_000]).unwrap();
        fs::write(item.join("it's quoted.txt"), b"q").unwrap();
        let cfg = Backup { target, kinds: vec!["unity-library".into()] };
        check(&cfg).unwrap();
        let rec = archive(&item, &item, "unity-library", 3_000_001, &cfg).unwrap();
        assert!(rec.archive.contains(':'));
        fs::remove_dir_all(&item).unwrap();
        restore_record(&rec).unwrap();
        assert_eq!(fs::read(item.join("it's quoted.txt")).unwrap(), b"q");
        assert_eq!(fs::read(item.join("PackageCache/com.x/big.bin")).unwrap().len(), 3_000_000);
        println!("ssh round trip ok: {}", rec.archive);
    }
}
