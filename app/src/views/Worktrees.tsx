import * as React from "react";
import { CircleAlert, CircleCheck, CircleHelp, GitBranch, Lock, ShieldCheck, Wrench } from "lucide-react";
import { api, type WorktreeRow } from "@/lib/api";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Card, Checkbox, Tip } from "@/components/ui";
import { ago, cn, human, tildify } from "@/lib/utils";

const MIN_IDLE = 14;

const COLS = "grid grid-cols-[28px_minmax(0,1.2fr)_minmax(0,1fr)_minmax(0,0.9fr)_72px_64px] items-center gap-3";
// Facts that now have their own columns; other badges (orphaned, locked, hidden edits...) still show by the name.
const COVERED = /changed|untracked|unpushed|no remote|merged|push state/;

function Status({ tone, children, tip }: { tone: "ok" | "bad" | "unknown"; children: React.ReactNode; tip: string }) {
  const Icon = tone === "ok" ? CircleCheck : tone === "bad" ? CircleAlert : CircleHelp;
  return (
    <Tip content={tip}>
      <span className={cn("inline-flex min-w-0 items-center gap-1.5 text-xs", tone === "ok" ? "text-success" : tone === "bad" ? "text-warning" : "text-muted-foreground")}>
        <Icon className="size-3.5 shrink-0" />
        <span className="truncate">{children}</span>
      </span>
    </Tip>
  );
}

function RemoteStatus({ r }: { r: WorktreeRow }) {
  if (!r.has_remote) return <Status tone="bad" tip="This repo has no remote. Its commits exist only on this machine.">No remote: only here</Status>;
  if (r.unpushed == null) return <Status tone="unknown" tip="git couldn't tell which commits are on a remote; treated as not pushed.">Couldn't check</Status>;
  if (r.unpushed > 0)
    return (
      <Status tone="bad" tip="These commits aren't on any remote branch your machine knows about. Removing the worktree keeps them in the main repo, but push first to be safe.">
        {r.unpushed} commit{r.unpushed === 1 ? "" : "s"} not pushed
      </Status>
    );
  return (
    <Status tone="ok" tip="Every commit on this branch exists on a remote branch, as of your last git fetch.">
      Pushed{r.merged_into ? ` · merged into ${r.merged_into}` : r.upstream_gone ? " · remote branch deleted" : ""}
    </Status>
  );
}

function LocalStatus({ r }: { r: WorktreeRow }) {
  // Stashes belong to the whole repository (not one worktree) and survive removal, so they aren't shown here.
  const parts = [r.changed && `${r.changed} changed`, r.untracked && `${r.untracked} untracked`].filter(Boolean);
  if (!parts.length) return <Status tone="ok" tip="git status is clean.">No local edits</Status>;
  return <Status tone="bad" tip="Uncommitted work. It would be lost if the worktree were deleted, so Hullspace won't offer it.">{parts.join(" · ")}</Status>;
}

function badgeVariant(b: string) {
  if (/changed|untracked|unpushed|no remote|orphaned|push state/.test(b)) return "warning" as const;
  if (/merged|gone/.test(b)) return "success" as const;
  return "outline" as const;
}

export function WorktreesView({ version }: { version: number }) {
  const consent = useConsent();
  const [rows, setRows] = React.useState<WorktreeRow[] | null>(null);
  const [error, setError] = React.useState("");
  const [selected, setSelected] = React.useState<Set<string>>(new Set());
  const [onlySafe, setOnlySafe] = React.useState(false);

  React.useEffect(() => {
    api.worktrees(MIN_IDLE).then(setRows).catch((e) => setError(String(e)));
    setSelected(new Set());
  }, [version]);

  const groups = React.useMemo(() => {
    const m = new Map<string, WorktreeRow[]>();
    for (const r of rows ?? []) {
      if (onlySafe && !r.safe) continue;
      const k = r.main_repo ?? "(unknown main repo)";
      m.set(k, [...(m.get(k) ?? []), r]);
    }
    return [...m.entries()].sort((a, b) => b[1].length - a[1].length);
  }, [rows, onlySafe]);

  if (error) return <p className="selectable p-5 text-destructive">{error}</p>;
  if (!rows) return <p className="p-5 text-muted-foreground">Loading…</p>;

  const toggle = (p: string) =>
    setSelected((s) => {
      const n = new Set(s);
      n.has(p) ? n.delete(p) : n.add(p);
      return n;
    });
  const mains = [...new Set(rows.map((r) => r.main_repo).filter(Boolean))] as string[];
  const safeCount = rows.filter((r) => r.safe).length;

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-3 border-b px-5 py-2.5">
        <span className="text-muted-foreground">
          {rows.length} linked worktrees · <span className="text-success">{safeCount} safe to remove</span> (clean, every commit on a remote, idle ≥{MIN_IDLE}d)
        </span>
        <label className="ml-auto flex items-center gap-1.5 text-xs text-muted-foreground">
          <Checkbox checked={onlySafe} onCheckedChange={(v) => setOnlySafe(!!v)} /> Only safe
        </label>
        <Tip content="Removes git's bookkeeping for worktrees whose folders were already deleted. No files are touched.">
          <Button variant="outline" size="sm" onClick={() => consent({ type: "prune-worktree-metadata", mains })}>
            <Wrench /> Tidy git metadata…
          </Button>
        </Tip>
      </div>

      <div className="min-h-0 flex-1 space-y-3 overflow-auto p-5">
        {groups.map(([main, wts]) => (
          <Card key={main} className="overflow-hidden">
            <div className="flex items-center gap-2 border-b bg-muted/40 px-4 py-2">
              <GitBranch className="size-4 text-muted-foreground" />
              <span className="font-mono text-xs">{tildify(main)}</span>
              <span className="text-xs text-muted-foreground">{wts.length} worktrees</span>
            </div>
            <div className={cn(COLS, "border-b px-4 py-1.5 text-[11px] uppercase tracking-wide text-muted-foreground")}>
              <span />
              <span>Worktree · branch</span>
              <span>On remote</span>
              <span>Local edits</span>
              <Tip content="Build output inside this worktree (node_modules, target, .next…). Removing the worktree frees this plus its source files."><span className="text-right">Build files</span></Tip>
              <span className="text-right">Idle</span>
            </div>
            {wts.map((r) => (
              <div
                key={r.path}
                className={cn(COLS, "border-b px-4 py-2 last:border-b-0", r.safe ? "hover:bg-accent/50" : "", selected.has(r.path) && "bg-accent/70")}
                onClick={() => r.safe && toggle(r.path)}
              >
                {r.safe ? (
                  <Checkbox checked={selected.has(r.path)} onCheckedChange={() => toggle(r.path)} onClick={(e) => e.stopPropagation()} />
                ) : (
                  <Tip content={`Protected: ${r.reason}`}><Lock className="size-3.5 text-muted-foreground" /></Tip>
                )}
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className={cn("truncate font-medium", !r.safe && "text-muted-foreground")}>{r.name}</span>
                    {r.badges.filter((b) => !COVERED.test(b)).map((b) => <Badge key={b} variant={badgeVariant(b)}>{b}</Badge>)}
                  </div>
                  <div className="truncate font-mono text-[11px] text-muted-foreground">{r.branch ?? "detached HEAD"}</div>
                </div>
                <RemoteStatus r={r} />
                <LocalStatus r={r} />
                <span className="text-right tabular-nums text-muted-foreground">{r.artifact_bytes ? human(r.artifact_bytes) : "—"}</span>
                <span className="text-right text-muted-foreground">{ago(r.idle_days)}</span>
              </div>
            ))}
          </Card>
        ))}
      </div>

      <div className="flex items-center gap-3 border-t bg-card px-5 py-2.5">
        <span className="text-muted-foreground">{selected.size ? `${selected.size} selected` : "Select safe worktrees to review"}</span>
        <span className="text-xs text-muted-foreground">The review re-checks each worktree live and lists files that exist only on this machine (like .env).</span>
        <Button className="ml-auto" disabled={!selected.size} onClick={() => consent({ type: "quarantine-worktrees", paths: [...selected], min_idle_days: MIN_IDLE })}>
          <ShieldCheck /> Review {selected.size || ""} worktrees…
        </Button>
      </div>
    </div>
  );
}
