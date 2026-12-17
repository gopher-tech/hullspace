use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A kind of regenerable directory. Only directories that pass a marker check
/// (e.g. `node_modules` next to a `package.json`) are ever classified.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    NodeModules,
    NextBuild,
    JsCache,
    JsBuildOutput,
    RustTarget,
    MavenTarget,
    PythonVenv,
    #[serde(rename = "cocoapods", alias = "cocoa-pods")]
    CocoaPods,
    GradleBuild,
    SwiftBuild,
    DartTool,
    UnityLibrary,
    /// A kind written by a newer hullspace (for example in index.json). It is never classified, offered or
    /// acted on: `Index::load` drops these right after reading, so an older copy can still read a newer index.
    /// Not in [`Kind::ALL`].
    #[serde(other)]
    Unknown,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::NodeModules,
        Kind::NextBuild,
        Kind::JsCache,
        Kind::JsBuildOutput,
        Kind::RustTarget,
        Kind::MavenTarget,
        Kind::PythonVenv,
        Kind::CocoaPods,
        Kind::GradleBuild,
        Kind::SwiftBuild,
        Kind::DartTool,
        Kind::UnityLibrary,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Kind::NodeModules => "node-modules",
            Kind::NextBuild => "next-build",
            Kind::JsCache => "js-cache",
            Kind::JsBuildOutput => "js-build-output",
            Kind::RustTarget => "rust-target",
            Kind::MavenTarget => "maven-target",
            Kind::PythonVenv => "python-venv",
            Kind::CocoaPods => "cocoapods",
            Kind::GradleBuild => "gradle-build",
            Kind::SwiftBuild => "swift-build",
            Kind::DartTool => "dart-tool",
            Kind::UnityLibrary => "unity-library",
            Kind::Unknown => "unknown",
        }
    }

    pub fn from_slug(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.slug() == s)
    }

    /// What it is and why deleting it is (normally) safe.
    pub fn explain(self) -> &'static str {
        match self {
            Kind::NodeModules => "installed JS dependencies; reinstallable from package.json + lockfile",
            Kind::NextBuild => "Next.js build output and cache; recreated by `next dev` / `next build`",
            Kind::JsCache => "bundler/framework cache (turbo, parcel, svelte-kit, nuxt, expo, angular); recreated automatically",
            Kind::JsBuildOutput => "JS build output (dist/build); recreated by the project's build script. Check it isn't a hand-made deploy bundle",
            Kind::RustTarget => "Rust compiler output; recreated by `cargo build`",
            Kind::MavenTarget => "Maven build output; recreated by `mvn package`",
            Kind::PythonVenv => "Python virtualenv; recreatable from the project's dependency manifest",
            Kind::CocoaPods => "CocoaPods dependencies; reinstallable with `pod install`",
            Kind::GradleBuild => "Gradle build output/cache; recreated by the next Gradle build",
            Kind::SwiftBuild => "SwiftPM build output; recreated by `swift build`",
            Kind::DartTool => "Dart/Flutter tool cache; recreated by `flutter pub get`",
            Kind::UnityLibrary => "Unity import cache and PackageCache; rebuilt when the project is next opened (a full reimport can take a long time)",
            Kind::Unknown => "a kind of folder this version of hullspace doesn't know; update hullspace to see it",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub kind: Kind,
    /// Lockfile / manifest that makes the artifact reproducible (relative name or path).
    pub lockfile: Option<String>,
    pub package_manager: Option<String>,
    pub regenerate: String,
    pub pnpm_linked: bool,
}

const JS_CACHE_DIRS: [&str; 6] = [".turbo", ".parcel-cache", ".svelte-kit", ".nuxt", ".expo", ".angular"];

/// Classify a directory as a regenerable artifact, or None if it doesn't clearly qualify.
pub fn classify(dir: &Path) -> Option<Detection> {
    let name = dir.file_name()?.to_str()?;
    let parent = dir.parent()?;
    let has = |f: &str| parent.join(f).exists();
    let det = |kind, lockfile: Option<String>, regenerate: &str| Detection {
        kind,
        lockfile,
        package_manager: None,
        regenerate: regenerate.to_string(),
        pnpm_linked: false,
    };

    match name {
        "node_modules" if has("package.json") => {
            let (lock, pm) = find_js_lockfile(parent);
            let regenerate = match pm.as_deref() {
                Some("pnpm") => "pnpm install",
                Some("yarn") => "yarn install",
                Some("bun") => "bun install",
                Some("npm") => "npm ci",
                _ => "npm install (no lockfile: versions may differ)",
            };
            Some(Detection {
                kind: Kind::NodeModules,
                lockfile: lock.map(|p| p.display().to_string()),
                package_manager: pm,
                regenerate: regenerate.to_string(),
                pnpm_linked: dir.join(".pnpm").is_dir() || dir.join(".modules.yaml").exists(),
            })
        }
        ".next" if has("package.json") => Some(det(Kind::NextBuild, None, "next dev / next build")),
        n if JS_CACHE_DIRS.contains(&n) && has("package.json") => {
            Some(det(Kind::JsCache, None, "recreated automatically on next run"))
        }
        // Gradle writes build/, never dist/: a dist/ next to build.gradle may be a hand-made bundle.
        "build" if has("build.gradle") || has("build.gradle.kts") => {
            Some(det(Kind::GradleBuild, None, "./gradlew build"))
        }
        "dist" | "build" if has("package.json") => {
            Some(det(Kind::JsBuildOutput, None, "run the project's build script"))
        }
        ".gradle" if has("build.gradle") || has("build.gradle.kts") || has("settings.gradle") || has("settings.gradle.kts") => {
            Some(det(Kind::GradleBuild, None, "./gradlew build"))
        }
        "target" if has("Cargo.toml") => {
            let lock = find_upwards(parent, &["Cargo.lock"]).map(|p| p.display().to_string());
            Some(det(Kind::RustTarget, lock, "cargo build"))
        }
        "target" if has("pom.xml") => Some(det(Kind::MavenTarget, None, "mvn package")),
        "venv" | ".venv" | "env" if dir.join("pyvenv.cfg").is_file() => {
            let manifests = [
                ("uv.lock", "uv sync"),
                ("poetry.lock", "poetry install"),
                ("Pipfile.lock", "pipenv install"),
                ("requirements.txt", "python -m venv venv && pip install -r requirements.txt"),
                ("pyproject.toml", "python -m venv .venv && pip install -e ."),
                ("setup.py", "python -m venv .venv && pip install -e ."),
            ];
            let found = manifests.iter().find(|(f, _)| has(f));
            Some(match found {
                Some((f, cmd)) => det(Kind::PythonVenv, Some(f.to_string()), cmd),
                None => det(Kind::PythonVenv, None, "unknown: no requirements/pyproject/lockfile next to it"),
            })
        }
        "Pods" if has("Podfile") => {
            let lock = has("Podfile.lock").then(|| "Podfile.lock".to_string());
            Some(det(Kind::CocoaPods, lock, "pod install"))
        }
        ".build" if has("Package.swift") => Some(det(Kind::SwiftBuild, None, "swift build")),
        ".dart_tool" if has("pubspec.yaml") => Some(det(Kind::DartTool, None, "flutter pub get")),
        // A Unity project: Assets/ + ProjectSettings/ProjectVersion.txt beside it. Packages/manifest.json
        // (+ packages-lock.json) is what PackageCache is rebuilt from.
        "Library" if parent.join("Assets").is_dir() && parent.join("ProjectSettings/ProjectVersion.txt").is_file() => {
            let lock = ["Packages/packages-lock.json", "Packages/manifest.json"]
                .into_iter()
                .find(|f| has(f))
                .map(String::from);
            Some(det(Kind::UnityLibrary, lock, "open the project in Unity (reimports everything)"))
        }
        _ => None,
    }
}

/// Walk up from `start` (at most 6 levels, stopping at a git root) looking for any of `names`.
pub fn find_upwards(start: &Path, names: &[&str]) -> Option<PathBuf> {
    let mut dir = Some(start);
    for _ in 0..6 {
        let d = dir?;
        for n in names {
            let p = d.join(n);
            if p.exists() {
                return Some(p);
            }
        }
        if d.join(".git").exists() {
            return None;
        }
        dir = d.parent();
    }
    None
}

pub fn find_js_lockfile(project: &Path) -> (Option<PathBuf>, Option<String>) {
    let locks = [
        ("pnpm-lock.yaml", "pnpm"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("yarn.lock", "yarn"),
        ("package-lock.json", "npm"),
        ("npm-shrinkwrap.json", "npm"),
    ];
    let names: Vec<&str> = locks.iter().map(|(n, _)| *n).collect();
    match find_upwards(project, &names) {
        Some(p) => {
            let fname = p.file_name().and_then(|f| f.to_str()).unwrap_or_default().to_string();
            let pm = locks.iter().find(|(n, _)| *n == fname).map(|(_, pm)| pm.to_string());
            (Some(p), pm)
        }
        None => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn requires_markers() {
        let t = tempfile::tempdir().unwrap();
        let nm = t.path().join("node_modules");
        fs::create_dir(&nm).unwrap();
        assert!(classify(&nm).is_none(), "node_modules without package.json must not match");
        fs::write(t.path().join("package.json"), "{}").unwrap();
        fs::write(t.path().join("pnpm-lock.yaml"), "").unwrap();
        let d = classify(&nm).unwrap();
        assert_eq!(d.kind, Kind::NodeModules);
        assert_eq!(d.package_manager.as_deref(), Some("pnpm"));
    }

    #[test]
    fn target_needs_cargo_toml() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("target");
        fs::create_dir(&target).unwrap();
        assert!(classify(&target).is_none());
        fs::write(t.path().join("Cargo.toml"), "").unwrap();
        assert_eq!(classify(&target).unwrap().kind, Kind::RustTarget);
    }

    #[test]
    fn unity_library_needs_project_markers() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("Library");
        fs::create_dir(&lib).unwrap();
        assert!(classify(&lib).is_none(), "a bare Library folder is not a Unity artifact");
        fs::create_dir(t.path().join("Assets")).unwrap();
        assert!(classify(&lib).is_none(), "Assets alone is not enough");
        fs::create_dir(t.path().join("ProjectSettings")).unwrap();
        fs::write(t.path().join("ProjectSettings/ProjectVersion.txt"), "m_EditorVersion: 6000.0.0f1").unwrap();
        assert_eq!(classify(&lib).unwrap().kind, Kind::UnityLibrary);
    }

    #[test]
    fn venv_needs_pyvenv_cfg() {
        let t = tempfile::tempdir().unwrap();
        let v = t.path().join("venv");
        fs::create_dir(&v).unwrap();
        assert!(classify(&v).is_none());
        fs::write(v.join("pyvenv.cfg"), "").unwrap();
        let d = classify(&v).unwrap();
        assert_eq!(d.kind, Kind::PythonVenv);
        assert!(d.lockfile.is_none());
    }
}
