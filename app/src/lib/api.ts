// Typed wrappers over the Tauri commands in src-tauri/src/lib.rs.
import { invoke as tauriInvoke, isTauri } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";

// In a plain browser during `pnpm dev`, use sample data so the UI can be previewed. Stripped from builds.
const invoke: typeof tauriInvoke =
  import.meta.env.DEV && !isTauri() ? async (cmd, args) => (await import("./mock")).mockInvoke(cmd, args as Record<string, unknown>) : tauriInvoke;

export const listen: typeof tauriListen = (event, handler) => (isTauri() ? tauriListen(event, handler) : Promise.resolve(() => {}));

export type Kind =
  | "node-modules" | "next-build" | "js-cache" | "js-build-output" | "rust-target" | "maven-target"
  | "python-venv" | "cocoapods" | "gradle-build" | "swift-build" | "dart-tool" | "unity-library";

export interface Disk { total: number; free: number; purgeable: number }

export interface KindTotal { kind: Kind; count: number; allocated: number; reclaimable: number }

export interface Overview {
  root: string;
  scanned_at: number;
  age_hours: number;
  allocated: number;
  reclaimable: number;
  offered: number;
  kinds: KindTotal[];
  families: [string, number][];
  idle_buckets: [string, number][];
  worktrees: number;
  worktrees_safe: number;
  worktrees_orphaned: number;
  package_managers: Record<string, number>;
}

export interface PlanItem {
  path: string;
  rel: string;
  family: string;
  kind: Kind;
  allocated: number;
  reclaimable: number;
  shared: number;
  idle_days: number;
  regenerate: string;
  package_manager: string | null;
  cautions: string[];
  protected: string | null;
}

export interface WorktreeRow {
  path: string;
  name: string;
  main_repo: string | null;
  branch: string | null;
  idle_days: number;
  artifact_bytes: number;
  badges: string[];
  safe: boolean;
  reason: string;
  unpushed: number | null;
  has_remote: boolean;
  changed: number;
  untracked: number;
  stashes: number;
  upstream_gone: boolean;
  merged_into: string | null;
}

export type CacheAction =
  | { type: "command"; program: string; args: string[] }
  | { type: "quarantine" }
  | { type: "manual"; hint: string };

export interface Cache { id: string; name: string; path: string; why: string; action: CacheAction; size: number }

export type Severity = "high" | "medium" | "info";
export interface Finding { severity: Severity; path: string; title: string; detail: string }
export interface SecurityReport {
  npm_packages: number;
  npm_unique: number;
  pypi_packages: number;
  crates: number;
  npm_with_install_scripts: number;
  online: boolean;
  osv_queries: number;
  vulnerable_versions: number;
  findings: Finding[];
}

export interface MigrateProject { project: string; rel: string; package_manager: string | null; savings: number; notes: string[] }
export interface MigrateReport { projects_scanned: number; total_bytes: number; unique_bytes: number; pnpm_store: string | null; projects: MigrateProject[] }

export interface Entry { id: number; original: string; stored: string; what: string; bytes: number; reason: string; restored: boolean }
export interface Batch { id: string; created: number; entries: Entry[] }
export interface QuarantineView { batches: Batch[]; retention_days: number; live_bytes: number; unreadable: number }

export type Action =
  | { type: "quarantine-artifacts"; paths: string[] }
  | { type: "quarantine-worktrees"; paths: string[]; min_idle_days: number }
  | { type: "clean-caches"; ids: string[] }
  | { type: "restore"; batch: string; items: number[] | null }
  | { type: "purge"; batches: string[] }
  | { type: "prune-worktree-metadata"; mains: string[] }
  | { type: "restore-backup"; id: string }
  | { type: "migrate-pnpm"; project: string };

export interface BackupRecord {
  id: string;
  at: number;
  original: string;
  what: string;
  bytes: number;
  archive: string;
  archive_bytes: number;
  sha256: string;
}

export interface BackupsView {
  target: string;
  kinds: string[];
  all_kinds: string[];
  records: BackupRecord[];
}

export interface Proposal {
  token: string;
  title: string;
  lines: string[];
  warnings: string[];
  count: number;
  bytes: number;
  confirm_word: string;
  note: string;
  button: string;
  permanent: boolean;
  expires_at: number;
}

export interface ActionReport {
  batch_id: string | null;
  done: [string, number][];
  skipped: [string, string][];
  output: string[];
}

export type JobId = "scan" | "migrate" | "security" | "caches";

export interface SavingsRecord {
  at: number;
  action: string;
  items: number;
  predicted: number;
  measured: number | null;
  by_kind: Record<string, number>;
}

export interface Savings {
  predicted: number;
  measured: number;
  actions: number;
  items: number;
  since: number | null;
  by_kind: Record<string, number>;
  recent: SavingsRecord[];
}

export const api = {
  disk: () => invoke<Disk>("disk"),
  overview: () => invoke<Overview | null>("overview"),
  defaultRoot: () => invoke<string>("default_root"),
  /** Scans the whole home folder. */
  scan: () => invoke<Overview>("scan", { root: null }),
  plan: () => invoke<PlanItem[]>("plan"),
  worktrees: (minIdleDays: number) => invoke<WorktreeRow[]>("worktree_rows", { minIdleDays }),
  caches: () => invoke<Cache[]>("cache_list"),
  stopJob: (job: JobId) => invoke<void>("stop_job", { job }),
  savings: () => invoke<Savings>("savings"),
  security: (root: string, online: boolean) => invoke<SecurityReport>("security_scan", { root, online }),
  migrate: () => invoke<MigrateReport>("migrate"),
  quarantine: () => invoke<QuarantineView>("quarantine_view"),
  propose: (action: Action) => invoke<Proposal>("propose", { action }),
  execute: (token: string, typed: string) => invoke<ActionReport>("execute", { token, typed }),
  cancel: (token: string) => invoke<void>("cancel", { token }),
  backups: () => invoke<BackupsView>("backups_view"),
  backupCheck: (target: string) => invoke<void>("backup_check", { target }),
  backupSave: (target: string, kinds: string[]) => invoke<void>("backup_save", { target, kinds }),
  stats: () => invoke<StatsStatus>("telemetry_status"),
  setStats: (on: boolean) => invoke<StatsStatus>("telemetry_set", { on }),
  dismissStatsNotice: () => invoke<void>("telemetry_dismiss"),
  trackView: (view: string) => invoke<void>("track_view", { view }),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<UpdateStatus>("update_check"),
  updateRestart: () => invoke<void>("update_restart"),
  updateSetAuto: (on: boolean) => invoke<UpdateStatus>("update_set_auto", { on }),
  quitWhenDone: () => invoke<void>("quit_when_done"),
  keepRunning: () => invoke<void>("keep_running"),
  busyStatus: () => invoke<BusyStatus>("busy_status"),
};

/** Where an in-app update is at (src-tauri/src/update_rules.rs `Phase`). The update itself never leaves Rust. */
export type UpdatePhase =
  | { phase: "off"; reason: string }
  | { phase: "idle" }
  | { phase: "checking" }
  | { phase: "up_to_date" }
  | { phase: "downloading"; version: string; pct: number | null }
  | { phase: "vetting"; version: string }
  | { phase: "ready"; version: string; notes: string | null }
  | { phase: "blocked"; reason: string }
  | { phase: "error"; kind: string; msg: string };

export interface UpdateStatus {
  enabled: boolean;
  reason: string | null;
  current: string;
  phase: UpdatePhase;
  auto_check: boolean;
  /** Set when HULLSPACE_NO_UPDATE_CHECK turns background checks off. */
  auto_locked: string | null;
  last_error: string | null;
  /** The Homebrew CLI's version when it is older than this app. */
  cli_skew: string | null;
}

/** A consented action in progress (src-tauri/src/busy.rs). */
export interface BusyStatus { label: string | null; count: number; updating: boolean; quit_when_done: boolean }

/** Anonymous usage stats. `locked` names why there's no toggle (DO_NOT_TRACK, or a build with nowhere to send). */
export type StatsStatus = { enabled: boolean; locked: string | null; show_notice: boolean };

export const KIND_LABEL: Record<Kind, string> = {
  "node-modules": "node_modules",
  "next-build": ".next",
  "js-cache": "JS caches",
  "js-build-output": "dist / build",
  "rust-target": "Rust target",
  "unity-library": "Unity Library",
  "maven-target": "Maven target",
  "python-venv": "Python venv",
  cocoapods: "CocoaPods",
  "gradle-build": "Gradle",
  "swift-build": "SwiftPM .build",
  "dart-tool": ".dart_tool",
};
