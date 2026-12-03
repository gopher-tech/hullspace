use anyhow::Result;
use hullspace_core::security::{scan, Severity, HIGH_ADVICE};
use hullspace_core::util::display_path;
use std::path::Path;

pub fn cmd_security(root: &Path, online: bool) -> Result<()> {
    let root = root.canonicalize()?;
    let r = scan(&root, online, &|m| eprintln!("{m}"))?;
    println!(
        "\nChecked {} installed npm packages ({} unique), {} PyPI packages, {} crates; {} npm packages run install scripts.",
        r.npm_packages, r.npm_unique, r.pypi_packages, r.crates, r.npm_with_install_scripts
    );
    if r.online {
        println!(
            "Checked {} versions against OSV; {} have known (non-malicious) vulnerabilities — use `npm audit` / `pip-audit` / `cargo audit` for details.",
            r.osv_queries, r.vulnerable_versions
        );
    } else {
        println!("Tip: `hullspace security --online` also checks every version against OSV's known-malware list.");
    }
    println!(
        "\nFindings: {} high, {} medium, {} info\n",
        r.count(Severity::High),
        r.count(Severity::Medium),
        r.count(Severity::Info)
    );
    for sev in [Severity::High, Severity::Medium, Severity::Info] {
        let items: Vec<_> = r.findings.iter().filter(|f| f.severity == sev).collect();
        if items.is_empty() {
            continue;
        }
        println!("{sev:?}:");
        let limit = if sev == Severity::Info { 15 } else { usize::MAX };
        for f in items.iter().take(limit) {
            println!("  • {}\n    {}\n    {}", f.title, display_path(&f.path), f.detail);
        }
        if items.len() > limit {
            println!("  ... and {} more", items.len() - limit);
        }
        println!();
    }
    if r.count(Severity::High) > 0 {
        println!("HIGH findings: {HIGH_ADVICE}");
    }
    Ok(())
}
