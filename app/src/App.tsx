import * as React from "react";
import { Archive, ArchiveRestore, BarChart3, Boxes, Download, FolderGit2, Gauge, HardDrive, Loader2, Package, RefreshCw, RotateCw, ShieldAlert, Sparkles, Square, TriangleAlert } from "lucide-react";
import { api, listen, KIND_LABEL, type BusyStatus, type Disk, type StatsStatus, type Kind, type JobId, type Overview, type Savings } from "@/lib/api";
import { JOB_LABEL, JOB_TAB, JobsProvider, useJobs, useNow, eta, fmtDuration } from "@/lib/jobs";
import { Bar, JobProgress } from "@/components/JobProgress";
import { ConsentProvider } from "@/components/Consent";
import { Button, Tip, TooltipProvider } from "@/components/ui";
import { cn, human } from "@/lib/utils";
import { useUpdates } from "@/lib/updates";
import { OverviewView } from "@/views/Overview";
import { ArtifactsView } from "@/views/Artifacts";
import { WorktreesView } from "@/views/Worktrees";
import { CachesView } from "@/views/Caches";
import { SecurityView } from "@/views/Security";
import { MigrateView } from "@/views/Migrate";
import { QuarantineView } from "@/views/Quarantine";
import { BackupsView } from "@/views/Backups";

const TABS = [
  { id: "overview", label: "Overview", icon: Gauge },
  { id: "artifacts", label: "Artifacts", icon: Boxes },
  { id: "worktrees", label: "Worktrees", icon: FolderGit2 },
  { id: "caches", label: "Global caches", icon: HardDrive },
  { id: "migrate", label: "pnpm migration", icon: Package },
  { id: "security", label: "Security", icon: ShieldAlert },
  { id: "quarantine", label: "Quarantine", icon: Archive },
  { id: "backups", label: "Backups", icon: ArchiveRestore },
] as const;
type Tab = (typeof TABS)[number]["id"];

export default function App() {
  return (
    <JobsProvider>
      <Shell />
    </JobsProvider>
  );
}

function Shell() {
  const { jobs, start } = useJobs();
  const [tab, setTabState] = React.useState<Tab>(() => (TABS.find((t) => "#" + t.id === location.hash)?.id ?? "overview"));
  const setTab = (t: Tab) => {
    setTabState(t);
    history.replaceState(null, "", "#" + t);
  };
  React.useEffect(() => {
    api.trackView(tab).catch(() => {});
  }, [tab]);
  const [stats, setStats] = React.useState<StatsStatus | null>(null);
  React.useEffect(() => {
    api.stats().then(setStats).catch(() => {});
  }, []);
  const toggleStats = (on: boolean) => api.setStats(on).then(setStats).catch(() => {});
  const [disk, setDisk] = React.useState<DiskReading>({ data: null, at: 0, error: "", reading: false });
  const [overview, setOverview] = React.useState<Overview | null>(null);
  const [savings, setSavings] = React.useState<Savings | null>(null);
  const [root, setRoot] = React.useState(""); // home folder; the security scan still takes a folder
  const [error, setError] = React.useState("");
  // Bumped after any consented change so every view refetches.
  const [version, setVersion] = React.useState(0);
  const scanning = jobs.scan.status === "running";
  const updates = useUpdates();
  // A quit (menu, tray, window close) held because an action is running: what it is, until it ends.
  const [quitBlocked, setQuitBlocked] = React.useState<string | null>(null);
  React.useEffect(() => {
    const un = listen<{ label: string }>("quit-blocked", ({ payload }) => setQuitBlocked(payload.label));
    return () => {
      un.then((f) => f());
    };
  }, []);
  React.useEffect(() => {
    // An update install has no label but still holds the quit: keep the banner until it's done.
    if (updates.busy && !updates.busy.label && !updates.busy.updating) setQuitBlocked(null);
  }, [updates.busy]);

  // Every reading is timestamped; a failed one keeps the last good numbers but says so.
  const refreshDisk = React.useCallback(async () => {
    setDisk((d) => ({ ...d, reading: true }));
    try {
      const data = await api.disk();
      if (!data.total) throw new Error("macOS returned no size for this disk");
      setDisk({ data, at: Date.now(), error: "", reading: false });
    } catch (e) {
      setDisk((d) => ({ ...d, error: String(e), reading: false }));
    }
    api.savings().then(setSavings).catch(() => {});
  }, []);

  const measureCaches = React.useCallback(() => start("caches", () => api.caches()), [start]);

  const refresh = React.useCallback(async () => {
    await refreshDisk();
    setOverview(await api.overview());
    setVersion((v) => v + 1);
  }, [refreshDisk]);

  React.useEffect(() => {
    api.defaultRoot().then(setRoot).catch((e) => setError(String(e)));
    refresh().catch((e) => setError(String(e)));
    // Caches are slow to measure, so start in the background right away.
    measureCaches();
  }, [refresh, measureCaches]);

  // Disk: re-read every 10s while the window is visible, and straight away when you come back to it.
  React.useEffect(() => {
    const tick = () => !document.hidden && refreshDisk();
    const t = setInterval(tick, DISK_EVERY);
    const back = () => !document.hidden && refreshDisk();
    window.addEventListener("focus", back);
    document.addEventListener("visibilitychange", back);
    return () => {
      clearInterval(t);
      window.removeEventListener("focus", back);
      document.removeEventListener("visibilitychange", back);
    };
  }, [refreshDisk]);

  // After a cleanup, everything refetches; caches re-measure in the background (old numbers stay up meanwhile).
  const afterChange = React.useCallback(async () => {
    // A failed refresh must not leave old numbers up as if they were current.
    await refresh().catch((e) => setError(`Couldn't refresh after the change: ${e}`));
    measureCaches();
  }, [refresh, measureCaches]);

  const scan = async () => {
    setError("");
    const o = await start("scan", () => api.scan());
    if (o) {
      setOverview(o);
      await refreshDisk();
      setVersion((v) => v + 1);
    }
  };


  return (
    <TooltipProvider>
      <ConsentProvider onChanged={afterChange}>
        <div className="flex h-full">
          <aside className="flex w-64 shrink-0 flex-col overflow-y-auto border-r bg-muted/50 pt-3">
            <div className="flex items-center gap-2 px-4 pb-4 pt-2 text-[15px] font-semibold tracking-tight">
              <img src="/hullspace-small.svg" alt="" className="size-6" />Hullspace
            </div>
            <nav className="flex flex-col gap-0.5 px-2">
              {TABS.map((t) => (
                <button
                  key={t.id}
                  onClick={() => setTab(t.id)}
                  className={cn(
                    "flex items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-[13px] hover:bg-accent",
                    tab === t.id && "bg-accent font-medium",
                  )}
                >
                  <t.icon className="size-4 text-muted-foreground" />
                  {t.label}
                </button>
              ))}
            </nav>
            <div className="mt-auto">
              <UpdateRow u={updates} />
              <RunningJobs onOpen={(t) => setTab(t as Tab)} />
              <SavedPanel savings={savings} />
              <DiskPanel
                disk={disk}
                offered={overview?.offered ?? 0}
                scannedAt={overview?.scanned_at ? overview.scanned_at * 1000 : 0}
                scanning={scanning}
                onRefresh={refreshDisk}
                onRescan={() => {
                  setTab("overview");
                  scan();
                }}
                onReview={() => setTab("artifacts")}
              />
              {stats && <StatsToggle stats={stats} onToggle={toggleStats} />}
            </div>
          </aside>

          <main className="flex min-w-0 flex-1 flex-col">
            <header className="flex items-center gap-2 border-b px-5 py-2.5">
              <Button onClick={scan} disabled={scanning}>
                {scanning ? <Loader2 className="animate-spin" /> : <RefreshCw />}
                {scanning ? "Scanning…" : "Scan"}
              </Button>
              <span className="truncate text-xs text-muted-foreground">
                {overview
                  ? `Your home folder · last scan ${overview.age_hours === 0 ? "under an hour" : `${overview.age_hours}h`} ago · read-only`
                  : "Scans your whole home folder · read-only"}
              </span>
            </header>
            {jobs.scan.status !== "idle" && jobs.scan.status !== "done" && <JobProgress id="scan" className="mx-5 mt-3" />}
            {error && <div className="selectable border-b bg-destructive/10 px-5 py-2 text-destructive">{error}</div>}
            {quitBlocked && (
              <QuitBlockedBanner
                label={quitBlocked}
                quitWhenDone={!!updates.busy?.quit_when_done}
                onQuitWhenDone={() => api.quitWhenDone().catch(() => {})}
                onKeepRunning={() => {
                  setQuitBlocked(null);
                  api.keepRunning().catch(() => {});
                }}
              />
            )}
            {stats?.show_notice && (
              <div className="flex items-center gap-3 border-b bg-muted/60 px-5 py-2 text-xs text-muted-foreground">
                <BarChart3 className="size-4 shrink-0" />
                <span className="flex-1">
                  Hullspace sends anonymous usage stats (which features are used, counts and size ranges; never paths or names) to help improve it.
                </span>
                <Button variant="ghost" size="sm" onClick={() => toggleStats(false)}>Turn off</Button>
                <Button variant="ghost" size="sm" onClick={() => { setStats({ ...stats, show_notice: false }); api.dismissStatsNotice().catch(() => {}); }}>OK</Button>
              </div>
            )}
            <div className="min-h-0 flex-1 overflow-auto">
              {!overview && tab !== "caches" && tab !== "quarantine" && tab !== "security" ? (
                <EmptyState scanning={scanning} onScan={scan} />
              ) : (
                <>
                  {tab === "overview" && overview && <OverviewView overview={overview} onNavigate={(t) => setTab(t as Tab)} />}
                  {tab === "artifacts" && <ArtifactsView version={version} />}
                  {tab === "worktrees" && <WorktreesView version={version} />}
                  {tab === "caches" && <CachesView version={version} />}
                  {tab === "migrate" && <MigrateView />}
                  {tab === "security" && <SecurityView root={root} />}
                  {tab === "quarantine" && <QuarantineView version={version} />}
                  {tab === "backups" && <BackupsView version={version} />}
                </>
              )}
            </div>
          </main>
        </div>
      </ConsentProvider>
    </TooltipProvider>
  );
}

function EmptyState({ scanning, onScan }: { scanning: boolean; onScan: () => void }) {
  return (
    <div className="mx-auto mt-24 max-w-md text-center">
      <h2 className="text-lg font-semibold">Scan your projects</h2>
      <p className="mt-2 text-muted-foreground">
        Hullspace reads your folder to find build artifacts, worktrees and caches. Scanning never changes anything. Every cleanup
        asks for your confirmation first, and anything moved to quarantine can be restored until you purge it.
      </p>
      <Button className="mt-5" size="lg" onClick={onScan} disabled={scanning}>
        {scanning ? <Loader2 className="animate-spin" /> : <RefreshCw />} Start scan
      </Button>
    </div>
  );
}

/** Every background job in progress, from any tab. */
function RunningJobs({ onOpen }: { onOpen: (tab: string) => void }) {
  const { jobs, stop } = useJobs();
  const running = (Object.keys(jobs) as JobId[]).filter((id) => jobs[id].status === "running");
  const now = useNow(running.length > 0);
  if (!running.length) return null;
  return (
    <div className="space-y-3 border-t px-4 py-3.5">
      <div className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">Running · {running.length}</div>
      {running.map((id) => {
        const j = jobs[id];
        const left = eta(j, now);
        return (
          <div key={id} className="group space-y-1.5">
            <div className="flex items-center gap-1.5 text-xs">
              <button className="truncate font-medium hover:underline" onClick={() => onOpen(JOB_TAB[id])}>{JOB_LABEL[id]}</button>
              <span className="ml-auto tabular-nums text-muted-foreground">{left != null ? `~${fmtDuration(left)}` : fmtDuration(now - (j.startedAt ?? now))}</span>
              <Tip content="Stop (read-only, nothing changes)">
                <button className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground" onClick={() => stop(id)} aria-label={`Stop ${JOB_LABEL[id]}`}>
                  <Square className="size-3 fill-current" />
                </button>
              </Tip>
            </div>
            <Bar j={j} className="h-1" />
            <div className="line-clamp-2 break-words text-[11px] leading-snug text-muted-foreground">{j.message}</div>
          </div>
        );
      })}
    </div>
  );
}

/** A quit arrived while an action runs; the action keeps going. */
function QuitBlockedBanner({ label, quitWhenDone, onQuitWhenDone, onKeepRunning }: { label: string; quitWhenDone: boolean; onQuitWhenDone: () => void; onKeepRunning: () => void }) {
  return (
    <div className="flex items-center gap-3 border-b bg-warning/10 px-5 py-2 text-xs">
      <Loader2 className="size-4 shrink-0 animate-spin text-warning" />
      <div className="flex-1">
        <div className="font-medium">{quitWhenDone ? `Hullspace will quit when ${label} finishes.` : `Hullspace is finishing ${label}.`}</div>
        <div className="text-muted-foreground">Quit again to stop it now; the current batch may be left partial.</div>
      </div>
      {!quitWhenDone && <Button variant="outline" size="sm" onClick={onQuitWhenDone}>Quit when done</Button>}
      <Button variant="ghost" size="sm" onClick={onKeepRunning}>Keep running</Button>
    </div>
  );
}

/** App updates: what's happening, or a quiet "check" link. Restart is the only thing that installs. */
function UpdateRow({ u }: { u: ReturnType<typeof useUpdates> }) {
  const { jobs } = useJobs();
  const s = u.status;
  if (!s) return null;
  const p = s.phase;
  const runningJob = (Object.keys(jobs) as JobId[]).find((id) => jobs[id].status === "running");
  const blocker = blockerLabel(u.busy, runningJob);
  const skew = s.cli_skew && (
    <p className="mt-1 text-[11px] text-warning">The hullspace CLI is {s.cli_skew}; run brew upgrade hullspace</p>
  );
  let body: React.ReactNode;
  if (p.phase === "ready") {
    body = (
      <>
        <div className="flex items-center gap-2 text-xs">
          <Download className="size-3.5 shrink-0 text-primary" />
          <span className="flex-1 font-medium">Hullspace {p.version} is ready</span>
          <Tip content={blocker ? `Restart after ${blocker} finishes` : "Install the update and relaunch"}>
            {/* span: a disabled button gets no hover, so the tooltip hangs on the wrapper */}
            <span>
              <Button size="sm" className="h-6 px-2 text-xs" disabled={!!blocker || !!u.busy?.updating} onClick={u.restart}>
                <RotateCw className="size-3" /> Restart
              </Button>
            </span>
          </Tip>
        </div>
        {u.restartError && <p className="selectable mt-1 text-[11px] text-destructive">{u.restartError}</p>}
      </>
    );
  } else if (p.phase === "downloading" || p.phase === "vetting") {
    body = (
      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        <Loader2 className="size-3.5 shrink-0 animate-spin" />
        <span className="flex-1">
          {p.phase === "downloading" ? `Downloading Hullspace ${p.version}` : `Checking Hullspace ${p.version}`}
        </span>
        {p.phase === "downloading" && p.pct != null && <span className="tabular-nums">{p.pct}%</span>}
      </div>
    );
  } else if (p.phase === "blocked" || p.phase === "off") {
    body = <p className="text-[11px] text-muted-foreground">{p.reason}</p>;
  } else {
    body = (
      <div className="flex items-center gap-2 text-[11px] text-muted-foreground">
        <span className="flex-1 truncate">
          v{s.current} ·{" "}
          {u.note ? (
            <span className={u.note === "Up to date" ? "" : "text-warning"}>{u.note}</span>
          ) : (
            <button className="hover:text-foreground hover:underline disabled:opacity-60" disabled={u.checking || p.phase === "checking"} onClick={u.check}>
              {u.checking || p.phase === "checking" ? "Checking…" : "Check for updates"}
            </button>
          )}
        </span>
        {s.auto_locked ? (
          <Tip content={`Off because ${s.auto_locked} is set`}>
            <span>Auto-check off</span>
          </Tip>
        ) : (
          <Tip content={s.auto_check ? "Checks github.com about every 6 hours" : "Only when you click Check for updates"}>
            <button className="rounded px-1 hover:bg-accent hover:text-foreground" onClick={() => u.setAuto(!s.auto_check)}>
              Auto-check {s.auto_check ? "on" : "off"}
            </button>
          </Tip>
        )}
      </div>
    );
  }
  return (
    <div className="border-t px-4 py-2.5">
      {body}
      {skew}
    </div>
  );
}

/** What Restart has to wait for: a consented action (from Rust), or one of the background jobs. */
function blockerLabel(busy: BusyStatus | null, job: JobId | undefined): string | null {
  if (busy?.label) return busy.label;
  if (job) return `the ${JOB_LABEL[job].toLowerCase()}`;
  return null;
}

/** Running total of space hullspace has actually freed (purges and cache cleans). */
function SavedPanel({ savings }: { savings: Savings | null }) {
  if (!savings) return null;
  const kinds = Object.entries(savings.by_kind).sort((a, b) => b[1] - a[1]).slice(0, 4);
  return (
    <div className="border-t px-4 py-3.5">
      <div className="flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
        <Sparkles className="size-3" /> Freed by Hullspace
      </div>
      {savings.actions === 0 ? (
        <p className="mt-1 text-[11px] text-muted-foreground">Nothing yet. Space counts once quarantined items are purged.</p>
      ) : (
        <Tip
          content={
            <div className="space-y-0.5">
              {kinds.map(([k, v]) => <div key={k} className="flex justify-between gap-4"><span>{KIND_LABEL[k as Kind] ?? k}</span><span className="tabular-nums">{human(v)}</span></div>)}
              <div className="pt-1 opacity-70">Measured from free disk space before and after each purge (predicted size where it wasn't measured).</div>
            </div>
          }
        >
          <div className="mt-1.5 cursor-default">
            <div className="text-xl font-semibold leading-none tabular-nums text-success">{human(Math.max(0, savings.measured))}</div>
            <div className="mt-1 text-[11px] text-muted-foreground">{savings.items} items · {savings.actions} cleanup{savings.actions === 1 ? "" : "s"}</div>
          </div>
        </Tip>
      )}
    </div>
  );
}

const DISK_EVERY = 10_000;
/** A reading older than this (missed refreshes, app asleep) is flagged as out of date. */
const DISK_STALE = 45_000;
/** "Can free" comes from the last scan; past this it's flagged and a rescan is offered. */
const SCAN_STALE = 24 * 3600_000;

interface DiskReading {
  data: Disk | null;
  at: number;
  error: string;
  reading: boolean;
}

function since(ms: number) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 5) return "just now";
  if (s < 60) return `${s}s ago`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

function StatsToggle({ stats, onToggle }: { stats: StatsStatus; onToggle: (on: boolean) => void }) {
  return (
    <div className="flex items-center gap-2 border-t px-4 py-2.5 text-xs text-muted-foreground">
      <BarChart3 className="size-3.5" />
      <span className="flex-1">Anonymous usage stats</span>
      {stats.locked ? (
        <Tip content={stats.locked === "this build" ? "This build doesn't send stats" : `Off because ${stats.locked} is set`}>
          <span>Off</span>
        </Tip>
      ) : (
        <button className="rounded px-1.5 py-0.5 font-medium text-foreground hover:bg-accent" onClick={() => onToggle(!stats.enabled)} aria-label={stats.enabled ? "Turn usage stats off" : "Turn usage stats on"}>
          {stats.enabled ? "On" : "Off"}
        </button>
      )}
    </div>
  );
}

function DiskPanel({
  disk: reading,
  offered,
  scannedAt,
  scanning,
  onRefresh,
  onRescan,
  onReview,
}: {
  disk: DiskReading;
  offered: number;
  scannedAt: number;
  scanning: boolean;
  onRefresh: () => void;
  onRescan: () => void;
  onReview: () => void;
}) {
  const now = useNow(true);
  const disk = reading.data;
  if (!disk)
    return (
      <div className="border-t p-4 text-xs text-muted-foreground">
        {reading.error ? (
          <span className="text-destructive">Couldn't read the disk: {reading.error}</span>
        ) : (
          "Reading disk…"
        )}
      </div>
    );
  const age = now - reading.at;
  const stale = !!reading.error || age > DISK_STALE;
  const scanAge = scannedAt ? now - scannedAt : 0;
  const scanStale = scannedAt > 0 && scanAge > SCAN_STALE;
  const readAt = new Date(reading.at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit", second: "2-digit" });
  // Headline = what Finder, About This Mac and DaisyDisk call free: free blocks plus space macOS
  // will purge on demand. The purgeable part is shown on its own row so it's never hidden.
  const purgeable = disk.purgeable ?? 0;
  const available = disk.free + purgeable;
  const used = disk.total - available;
  const freeable = Math.min(offered, used);
  const pct = (n: number) => `${(n / disk.total) * 100}%`;
  const freePct = (available / disk.total) * 100;
  const critical = freePct < 3;
  const low = freePct < 10;
  return (
    <div className="space-y-2.5 border-t px-4 py-3.5">
      <div className="flex items-baseline justify-between">
        <span className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">Disk · {human(disk.total)}</span>
        <Tip
          content={
            reading.error
              ? `Last read failed: ${reading.error}. Showing the reading from ${readAt}.`
              : `Read from macOS at ${readAt}. Re-reads every ${DISK_EVERY / 1000}s and whenever you come back to the window.`
          }
        >
          <button
            onClick={onRefresh}
            className={cn(
              "flex items-center gap-1 rounded px-1 text-[11px] tabular-nums hover:bg-accent",
              stale ? "text-warning" : "text-muted-foreground",
            )}
          >
            {stale ? (
              <TriangleAlert className="size-3" />
            ) : (
              <span className="size-1.5 rounded-full bg-success" />
            )}
            {reading.error ? "Read failed" : stale ? `Out of date · ${since(age)}` : `Read ${since(age)}`}
            <RefreshCw className={cn("size-3", reading.reading && "animate-spin")} />
          </button>
        </Tip>
      </div>
      <Tip content="Same figure as Finder and DaisyDisk.">
        <div className="flex items-baseline gap-1.5">
          <span className={cn("text-xl font-semibold leading-none tabular-nums", stale && "opacity-60", critical ? "text-destructive" : low ? "text-warning" : "")}>{human(available)}</span>
          <span className="text-xs text-muted-foreground">free · {freePct < 1 ? freePct.toFixed(1) : Math.round(freePct)}%</span>
        </div>
      </Tip>
      <Tip content={`${human(used - freeable)} used · ${human(freeable)} Hullspace can free · ${human(purgeable)} purgeable · ${human(disk.free)} free now`}>
        <div className="flex h-2 w-full overflow-hidden rounded-full bg-muted ring-1 ring-inset ring-border">
          <div className="h-full bg-foreground/35" style={{ width: pct(used - freeable) }} />
          <div
            className="h-full bg-primary/70"
            style={{ width: pct(freeable), backgroundImage: "repeating-linear-gradient(135deg, transparent 0 3px, rgb(255 255 255 / 0.18) 3px 6px)" }}
          />
          <div className="h-full bg-foreground/15" style={{ width: pct(purgeable) }} />
        </div>
      </Tip>
      <div className="grid grid-cols-[auto_1fr] gap-x-2 gap-y-1 text-[11px]">
        <span className="flex items-center gap-1.5 text-muted-foreground"><i className="block h-2 w-3 rounded-[2px] bg-foreground/35" /> Used</span>
        <span className="text-right tabular-nums">{human(used - freeable)}</span>
        <Tip content={scannedAt ? `From the scan ${since(scanAge)} (${new Date(scannedAt).toLocaleString()}). Folders that changed since then are re-checked before anything moves.` : "Not scanned yet"}>
          <span className="flex items-center gap-1.5 text-muted-foreground"><i className="block h-2 w-3 rounded-[2px] bg-primary/70" /> Hullspace can free</span>
        </Tip>
        <span className={cn("text-right tabular-nums", scanStale && "text-warning")}>{human(freeable)}</span>
        {purgeable > 0 && (
          <>
            <Tip content="Local Time Machine snapshots and caches macOS deletes by itself when space runs out. Counted as free, like Finder does.">
              <span className="flex items-center gap-1.5 text-muted-foreground"><i className="block h-2 w-3 rounded-[2px] bg-foreground/15" /> Purgeable (in free)</span>
            </Tip>
            <span className="text-right tabular-nums">{human(purgeable)}</span>
          </>
        )}
      </div>
      {scannedAt > 0 && (
        <div className={cn("flex items-center justify-between gap-2 text-[11px]", scanStale ? "text-warning" : "text-muted-foreground")}>
          <span className="truncate">{scanning ? "Scanning…" : `Scanned ${since(scanAge)}`}</span>
          {scanStale && !scanning && (
            <button onClick={onRescan} className="shrink-0 rounded px-1 font-medium hover:bg-accent">
              Rescan
            </button>
          )}
        </div>
      )}
      {critical && (
        <div className="flex items-center gap-2 whitespace-nowrap rounded-md border border-destructive/25 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
          <TriangleAlert className="size-3.5 shrink-0" /> Almost full: builds may fail
        </div>
      )}
      {freeable > 0 && (
        <Button size="sm" className="w-full" onClick={onReview}>
          Review {human(freeable)} you can free
        </Button>
      )}
    </div>
  );
}
