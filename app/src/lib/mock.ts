// Sample data for previewing the UI in a plain browser (`pnpm dev`, no Tauri). Never used in the app.
import type { Action, ActionReport, Cache, Overview, PlanItem, Proposal, QuarantineView, SecurityReport, UpdateStatus, WorktreeRow } from "./api";

const GB = 1e9;
const now = Math.floor(Date.now() / 1000);

const plan: PlanItem[] = [
  ["webapp-deploy/apps/viewer/target", "rust-target", 3.6, 67, null],
  ["webapp-password-reset/target", "rust-target", 3.3, 67, null],
  ["shop/storefront/node_modules", "node-modules", 2.8, 64, null],
  ["blog/site/.next", "next-build", 2.6, 90, null],
  ["notebooks/venv", "python-venv", 2.1, 525, null],
  ["acme/analytics/node_modules", "node-modules", 3.0, 0, "used in the last 2 days"],
  ["research/ml-backend/venv", "python-venv", 1.6, 200, "no lockfile/manifest, so it might not rebuild identically"],
  ["dashboard/web/node_modules", "node-modules", 0.0004, 40, "frees < 1 MB (its files are shared with a package store)"],
].map(([rel, kind, gb, idle, prot]) => ({
  path: `/Users/me/dev/${rel}`,
  rel: rel as string,
  family: (rel as string).split("/")[0],
  kind: kind as PlanItem["kind"],
  allocated: (gb as number) * GB * 1.1,
  reclaimable: (gb as number) * GB,
  shared: (gb as number) * GB * 0.1,
  idle_days: idle as number,
  regenerate: kind === "rust-target" ? "cargo build" : kind === "node-modules" ? "npm ci" : kind === "next-build" ? "next dev / next build" : "pip install -r requirements.txt",
  package_manager: kind === "node-modules" ? "npm" : null,
  cautions: kind === "python-venv" && !prot ? ["venv has no exact lockfile; packages installed by hand would not come back"] : [],
  protected: prot as string | null,
}));

const overview: Overview = {
  root: "/Users/me/dev",
  scanned_at: now - 600,
  age_hours: 0,
  allocated: 202.5 * GB,
  reclaimable: 158.5 * GB,
  offered: 139.8 * GB,
  kinds: [
    { kind: "node-modules", count: 400, allocated: 86.7 * GB, reclaimable: 51.4 * GB },
    { kind: "rust-target", count: 50, allocated: 50 * GB, reclaimable: 42.1 * GB },
    { kind: "next-build", count: 145, allocated: 41.1 * GB, reclaimable: 41.1 * GB },
    { kind: "python-venv", count: 29, allocated: 16.2 * GB, reclaimable: 15.4 * GB },
    { kind: "cocoapods", count: 9, allocated: 4.6 * GB, reclaimable: 4.5 * GB },
  ],
  families: [["acme", 16.8], ["research", 9.4], ["webapp", 8.7], ["webapp-perf", 8.7], ["webapp-deploy", 8.6], ["webapp-password-reset", 7.4], ["game", 6], ["webapp-security-hardening", 5.8], ["dashboard", 5.2], ["shop", 4.8], ["blog", 3.9], ["notebooks", 2.4], ["video", 2.1], ["wallet", 1.9]].map(([n, g]) => [n as string, (g as number) * GB]),
  idle_buckets: [["< 2 weeks", 9.1], ["2–4 weeks", 10.9], ["1–3 months", 67.2], ["3–6 months", 31.6], ["> 6 months", 39.7]].map(([l, g]) => [l as string, (g as number) * GB]),
  worktrees: 336,
  worktrees_safe: 127,
  worktrees_orphaned: 3,
  package_managers: { pnpm: 252, npm: 137, yarn: 7, bun: 2 },
};

const worktrees: WorktreeRow[] = [
  { path: "/Users/me/dev/webapp-docs", name: "webapp-docs", main_repo: "/Users/me/dev/webapp", branch: "docs", idle_days: 80, artifact_bytes: 2.1 * GB, badges: ["merged→origin/main"], safe: true, reason: "merged into origin/main, clean, idle 80d", unpushed: 0, has_remote: true, changed: 0, untracked: 0, stashes: 0, upstream_gone: false, merged_into: "origin/main" },
  { path: "/Users/me/dev/webapp-password-reset", name: "webapp-password-reset", main_repo: "/Users/me/dev/webapp", branch: "password-reset", idle_days: 67, artifact_bytes: 5.5 * GB, badges: ["upstream gone"], safe: true, reason: "branch deleted upstream (likely merged via PR), clean, idle 67d", unpushed: 0, has_remote: true, changed: 0, untracked: 0, stashes: 0, upstream_gone: true, merged_into: null },
  { path: "/Users/me/dev/webapp-hotfix", name: "webapp-hotfix", main_repo: "/Users/me/dev/webapp", branch: "hotfix", idle_days: 3, artifact_bytes: 1.2 * GB, badges: ["4 changed", "2 unpushed"], safe: false, reason: "4 uncommitted changes", unpushed: 2, has_remote: true, changed: 4, untracked: 0, stashes: 0, upstream_gone: false, merged_into: null },
  { path: "/Users/me/dev/monorepo-feature-x", name: "monorepo-feature-x", main_repo: "/Users/me/dev/monorepo", branch: "feature-x", idle_days: 40, artifact_bytes: 0.8 * GB, badges: ["orphaned"], safe: false, reason: "orphaned (its git metadata is gone); can't verify, review by hand", unpushed: null, has_remote: true, changed: 0, untracked: 0, stashes: 0, upstream_gone: false, merged_into: null },
];

const caches: Cache[] = [
  { id: "docker", name: "Docker Desktop data", path: "/Users/me/Library/Containers/com.docker.docker", why: "images, containers AND volumes (volumes may hold databases)", action: { type: "manual", hint: "docker system df, then review docker image prune -a / docker builder prune" }, size: 52.1 * GB },
  { id: "simulators", name: "iOS Simulators", path: "/Users/me/Library/Developer/CoreSimulator", why: "removes only simulators for runtimes no longer installed", action: { type: "command", program: "xcrun", args: ["simctl", "delete", "unavailable"] }, size: 13.3 * GB },
  { id: "npm", name: "npm cache", path: "/Users/me/.npm/_cacache", why: "downloaded tarballs; re-downloaded on demand", action: { type: "command", program: "npm", args: ["cache", "clean", "--force"] }, size: 10.9 * GB },
  { id: "derived-data", name: "Xcode DerivedData", path: "/Users/me/Library/Developer/Xcode/DerivedData", why: "Xcode build products; rebuilt on next build", action: { type: "quarantine" }, size: 8.4 * GB },
];

const security: SecurityReport = {
  npm_packages: 80100, npm_unique: 11974, pypi_packages: 1075, crates: 4994, npm_with_install_scripts: 507, online: false, osv_queries: 0, vulnerable_versions: 0,
  findings: [{ severity: "info", path: "/Users/me/dev/acme/editor/.git/hooks", title: "14 git hooks run on git operations", detail: "commit-msg, pre-commit, … — fine if you installed them (husky/lefthook/pre-commit)" }],
};

const updateStatus: UpdateStatus = {
  enabled: false, reason: "Sample data · updates off", current: "0.0.0", phase: { phase: "off", reason: "Sample data · updates off" },
  auto_check: true, auto_locked: null, last_error: null, cli_skew: null,
};

const quarantine: QuarantineView = {
  unreadable: 0,
  retention_days: 7,
  live_bytes: 6.2 * GB,
  batches: [{ id: "1793157342", created: now - 2 * 86400, entries: [
    { id: 0, original: "/Users/me/dev/blog/site/.next", stored: "", what: "next-build", bytes: 2.6 * GB, reason: "next dev / next build", restored: false },
    { id: 1, original: "/Users/me/dev/webapp-docs", stored: "", what: "worktree", bytes: 3.6 * GB, reason: "LOCAL-ONLY: 1 ignored files (e.g. .env) exist nowhere else", restored: false },
  ] }],
};

function propose(action: Action): Proposal {
  const permanent = action.type === "purge";
  // Same line format as the core's proposal: size, path, how to rebuild it.
  const picked = "paths" in action ? action.paths.map((p) => plan.find((i) => i.path === p)).filter((i): i is PlanItem => !!i) : [];
  const fmt = (b: number) => `${(b / GB).toFixed(1)} GB`.padStart(9);
  const lines = picked.length ? picked.map((i) => `${fmt(i.reclaimable)}  ${i.rel}  (rebuild: ${i.regenerate})`) : ["   6.2 GB  ~/dev/blog/site/.next"];
  const bytes = picked.length ? picked.reduce((s, i) => s + i.reclaimable, 0) : 6.2 * GB;
  return {
    token: "mock", title: permanent ? `PERMANENTLY delete ${lines.length} quarantined items (6.2 GB)` : `Move ${lines.length} items to quarantine`,
    lines, warnings: action.type === "quarantine-worktrees" ? ["~/dev/webapp-docs has 1 ignored files that exist only on this machine: .env"] : [],
    count: lines.length, bytes, confirm_word: permanent ? "delete-4821" : "yes", permanent, note: permanent ? "This permanently deletes files. It cannot be undone." : "Items are moved to quarantine, not deleted. You can restore them until you purge.", button: permanent ? "Delete permanently" : "Move to quarantine", expires_at: now + 600,
  };
}

export async function mockInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  await new Promise((r) => setTimeout(r, 250));
  const table: Record<string, unknown> = {
    disk: { total: 995 * GB, free: 52 * GB, purgeable: 3 * GB },
    overview, default_root: "/Users/me", scan: overview, plan, worktree_rows: worktrees, cache_list: caches,
    security_scan: security, quarantine_view: quarantine, cancel: null, stop_job: null,
    backups_view: { target: "nas:/volume1/backups/hullspace", kinds: ["rust-target", "unity-library"], all_kinds: ["node-modules", "rust-target", "unity-library", "worktree"], records: [{ id: "1796240000-ab12cd34", at: 1796240000, original: "/Users/me/dev/game/unity/Library", what: "unity-library", bytes: 11.8 * GB, archive: "nas:/volume1/backups/hullspace/dev/game/unity/Library@1796240000.tar.zst", archive_bytes: 4.1 * GB, sha256: "ab12cd34" }] },
    backup_check: null, backup_save: null,
    update_status: updateStatus, update_check: updateStatus, update_set_auto: updateStatus, update_restart: null,
    quit_when_done: null, keep_running: null, busy_status: { label: null, count: 0, updating: false, quit_when_done: false },
    telemetry_status: { enabled: true, locked: null, show_notice: false }, telemetry_set: { enabled: false, locked: null, show_notice: false }, telemetry_dismiss: null, track_view: null,
    savings: { predicted: 7.4e9, measured: 7.1e9, actions: 2, items: 9, since: 1762600000, by_kind: { "rust-target": 5.2e9, "next-build": 1.9e9 }, recent: [] },
    migrate: { projects_scanned: 146, total_bytes: 43.6 * GB, unique_bytes: 19.4 * GB, pnpm_store: "/Users/me/Library/pnpm/store/v3", projects: [{ project: "/Users/me/dev/acme/analytics", rel: "acme/analytics", package_manager: "npm", savings: 2.4 * GB, notes: ["13 deps run install scripts / native builds (@prisma/client, …); pnpm 10+ blocks these until approved via `pnpm approve-builds`"] }] },
  };
  if (cmd === "propose") return propose(args!.action as Action) as T;
  if (cmd === "execute") return { batch_id: "1793157399", done: [["/Users/me/dev/blog/site/.next", 2.6 * GB]], skipped: [], output: [] } satisfies ActionReport as T;
  return table[cmd] as T;
}
