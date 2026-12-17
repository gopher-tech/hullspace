use hullspace_core::clean::{evaluate, Verdict};
use hullspace_core::policy::Policy;
use hullspace_core::scan::Index;
use hullspace_core::util::{days_since, display_path, human, now};
use hullspace_core::worktrees::removal_verdict;
use anyhow::Result;
use std::collections::BTreeMap;

pub fn cmd_report(json: bool, top: usize) -> Result<()> {
    let idx = Index::load()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&idx)?);
        return Ok(());
    }
    let policy = Policy::load(None)?;

    println!("hullspace report for {}  (scanned {}h ago)", display_path(&idx.root), now().saturating_sub(idx.scanned_at) / 3600);
    if !idx.extra_roots.is_empty() {
        let extra: Vec<String> = idx.extra_roots.iter().map(|p| display_path(p)).collect();
        println!("  plus projects listed by apps: {}", extra.join(", "));
    }
    println!();

    let mut by_kind: BTreeMap<&str, (usize, u64, u64)> = BTreeMap::new();
    for a in &idx.artifacts {
        let e = by_kind.entry(a.kind.slug()).or_default();
        e.0 += 1;
        e.1 += a.size.allocated;
        e.2 += a.size.reclaimable;
    }
    println!("{:<18} {:>6} {:>11} {:>13}", "kind", "count", "du size", "reclaimable");
    for (k, (n, alloc, recl)) in &by_kind {
        println!("{k:<18} {n:>6} {:>11} {:>13}", human(*alloc), human(*recl));
    }
    let alloc: u64 = idx.artifacts.iter().map(|a| a.size.allocated).sum();
    let recl: u64 = idx.artifacts.iter().map(|a| a.size.reclaimable).sum();
    println!("{:<18} {:>6} {:>11} {:>13}", "TOTAL", idx.artifacts.len(), human(alloc), human(recl));
    if alloc > recl {
        println!("  ({} of the du size is shared via pnpm/bun store clones or hardlinks; deleting it frees nothing)", human(alloc - recl));
    }

    let mut buckets = [0u64; 5];
    for a in &idx.artifacts {
        let d = days_since(a.last_activity);
        let i = match d {
            0..=13 => 0,
            14..=29 => 1,
            30..=89 => 2,
            90..=179 => 3,
            _ => 4,
        };
        buckets[i] += a.size.reclaimable;
    }
    println!("\nReclaimable by project idle time:");
    for (label, b) in ["< 2 weeks", "2–4 weeks", "1–3 months", "3–6 months", "> 6 months"].iter().zip(buckets) {
        println!("  {label:<11} {:>10}", human(b));
    }

    let mut fam: BTreeMap<String, u64> = BTreeMap::new();
    for a in &idx.artifacts {
        *fam.entry(idx.family(&a.path)).or_default() += a.size.reclaimable;
    }
    let mut fam: Vec<_> = fam.into_iter().collect();
    fam.sort_by(|a, b| b.1.cmp(&a.1));
    println!("\nTop projects by reclaimable artifacts (grouped by git checkout or top-level folder):");
    for (f, b) in fam.iter().take(top) {
        println!("  {:>10}  {f}", human(*b));
    }

    println!("\nLargest artifacts:");
    for a in idx.artifacts.iter().take(top) {
        let synced = a.synced.as_deref().map(|s| format!("  [{s}: never offered]")).unwrap_or_default();
        println!("  {:>10}  {:>4}d  {}{synced}", human(a.size.reclaimable), days_since(a.last_activity), idx.rel(&a.path));
    }

    let offered: u64 = idx
        .artifacts
        .iter()
        .filter(|a| matches!(evaluate(a, &idx, &policy), Verdict::Offer { .. }))
        .map(|a| a.size.reclaimable)
        .sum();
    let wts: Vec<_> = idx.repos.iter().filter(|r| r.is_worktree).collect();
    let removable = wts.iter().filter(|r| removal_verdict(r, 14).is_ok()).count();
    let orphaned = wts.iter().filter(|r| r.orphaned).count();
    let pm_counts = idx.artifacts.iter().filter(|a| a.kind == hullspace_core::detect::Kind::NodeModules).fold(
        BTreeMap::<String, usize>::new(),
        |mut m, a| {
            *m.entry(a.package_manager.clone().unwrap_or_else(|| "none".into())).or_default() += 1;
            m
        },
    );

    let synced: Vec<_> = idx.artifacts.iter().filter(|a| a.synced.is_some()).collect();

    println!("\nSummary");
    if !synced.is_empty() {
        println!(
            "  {} in {} artifacts inside cloud-synced folders: never offered (removing them would delete them on your other devices)",
            human(synced.iter().map(|a| a.size.reclaimable).sum()),
            synced.len()
        );
    }
    println!("  current policy would offer {} for cleanup        → hullspace clean", human(offered));
    println!("  {} linked worktrees, {removable} safe to remove, {orphaned} orphaned → hullspace worktrees", wts.len());
    println!(
        "  node_modules by package manager: {}  → hullspace migrate-check",
        pm_counts.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")
    );
    let offload = hullspace_core::offload::plan(&idx, &policy);
    let (n, b) = offload.iter().filter(|i| i.protected.is_none()).fold((0, 0), |(n, b), i| (n + 1, b + i.bytes));
    if n > 0 {
        println!("  {n} dormant projects / large old files ({}) could be archived to your NAS → hullspace offload", human(b));
    }
    for s in &idx.stores {
        println!("  {} in {} ({}): {}", human(s.bytes), s.name, display_path(&s.path), s.hint);
    }
    println!("  global caches (Docker, Xcode, npm/pnpm/yarn stores)    → hullspace caches");
    println!("  malware indicators in deps & projects                  → hullspace security");
    Ok(())
}
