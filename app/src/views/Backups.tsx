import * as React from "react";
import { CheckCircle2, Loader2, PlugZap, Save, Undo2, XCircle } from "lucide-react";
import { api, KIND_LABEL, type BackupsView as BView, type Kind } from "@/lib/api";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Card, Checkbox, Input } from "@/components/ui";
import { human, tildify } from "@/lib/utils";

const label = (k: string) => (k === "worktree" ? "Worktrees" : KIND_LABEL[k as Kind] ?? k);

/** Where purged build folders are archived first, and the archives made so far. */
export function BackupsView({ version }: { version: number }) {
  const consent = useConsent();
  const [view, setView] = React.useState<BView | null>(null);
  const [target, setTarget] = React.useState("");
  const [kinds, setKinds] = React.useState<Set<string>>(new Set());
  const [check, setCheck] = React.useState<{ state: "idle" | "testing" | "ok" | "fail"; msg?: string }>({ state: "idle" });
  const [saved, setSaved] = React.useState<{ ok: boolean; msg: string } | null>(null);
  const [error, setError] = React.useState("");

  const load = React.useCallback(() => {
    api.backups().then((v) => {
      setView(v);
      setTarget(v.target);
      setKinds(new Set(v.kinds));
    }).catch((e) => setError(String(e)));
  }, []);
  React.useEffect(load, [load, version]);

  if (error) return <p className="selectable p-5 text-destructive">{error}</p>;
  if (!view) return <p className="p-5 text-muted-foreground">Loading…</p>;

  const dirty = target.trim() !== view.target || [...kinds].sort().join() !== [...view.kinds].sort().join();
  const test = async () => {
    setCheck({ state: "testing" });
    try {
      await api.backupCheck(target.trim());
      setCheck({ state: "ok", msg: "Reachable and writable." });
    } catch (e) {
      setCheck({ state: "fail", msg: String(e) });
    }
  };
  const save = async () => {
    try {
      await api.backupSave(target.trim(), [...kinds]);
      setSaved({ ok: true, msg: target.trim() ? "Saved. Purges will back these up first." : "Saved. Backups are off." });
      load();
    } catch (e) {
      setSaved({ ok: false, msg: `Not saved: ${e}` });
    }
  };
  const toggle = (k: string) => setKinds((s) => {
    const n = new Set(s);
    n.has(k) ? n.delete(k) : n.add(k);
    return n;
  });

  return (
    <div className="min-h-0 flex-1 space-y-4 overflow-auto p-5">
      <Card className="space-y-3 p-4">
        <div>
          <div className="font-medium">Back up before deleting</div>
          <div className="text-xs text-muted-foreground">
            When you purge quarantine, the kinds ticked below are first saved to this location as one compressed file each.
            Hullspace checks the copy before deleting the original; if the backup fails, the item stays in quarantine.
            Leave the location empty to turn backups off.
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Input
            className="font-mono text-xs"
            placeholder="nas:/volume1/backups/hullspace   or   /Volumes/External/hullspace"
            value={target}
            onChange={(e) => { setTarget(e.target.value); setCheck({ state: "idle" }); setSaved(null); }}
          />
          <Button variant="outline" size="sm" disabled={!target.trim() || check.state === "testing"} onClick={test}>
            {check.state === "testing" ? <Loader2 className="animate-spin" /> : <PlugZap />} Test
          </Button>
          <Button size="sm" disabled={!dirty} onClick={save}><Save /> Save</Button>
        </div>
        {check.state === "ok" && <div className="flex items-center gap-1 text-xs text-success"><CheckCircle2 className="size-3.5" /> {check.msg}</div>}
        {check.state === "fail" && <div className="selectable flex items-center gap-1 text-xs text-destructive"><XCircle className="size-3.5" /> {check.msg}</div>}
        {saved && <div className={`selectable text-xs ${saved.ok ? "text-muted-foreground" : "text-destructive"}`}>{saved.msg}</div>}
        <div className="text-xs text-muted-foreground">
          Use an absolute path: a network location is <code className="font-mono">host:/absolute/path</code>, reached over ssh (set up a key first; works over Tailscale).
          Needs <code className="font-mono">zstd</code> (<code className="font-mono">brew install zstd</code>).
        </div>
        <div className="grid grid-cols-3 gap-x-4 gap-y-1.5 pt-1">
          {view.all_kinds.map((k) => (
            <label key={k} className="flex cursor-pointer items-center gap-2 text-sm">
              <Checkbox checked={kinds.has(k)} onCheckedChange={() => toggle(k)} /> {label(k)}
            </label>
          ))}
        </div>
        <div className="text-xs text-muted-foreground">
          Dependency folders (node_modules, venvs, CocoaPods) reinstall from their lockfiles, so they're usually not worth backing up.
        </div>
      </Card>

      <div className="space-y-2">
        <div className="text-sm font-medium">{view.records.length} {view.records.length === 1 ? "backup" : "backups"} · {human(view.records.reduce((s, r) => s + r.archive_bytes, 0))} stored</div>
        {view.records.length === 0 && <p className="text-xs text-muted-foreground">None yet. They appear here after a purge.</p>}
        {view.records.map((r) => (
          <Card key={r.id} className="grid grid-cols-[1fr_110px_150px_110px] items-center gap-3 px-4 py-2">
            <div className="min-w-0">
              <div className="truncate font-mono text-xs">{tildify(r.original)}</div>
              <div className="selectable truncate text-[11px] text-muted-foreground">{r.archive}</div>
            </div>
            <Badge variant="outline" className="justify-self-start">{label(r.what)}</Badge>
            <span className="text-right text-xs tabular-nums text-muted-foreground">
              {human(r.bytes)} → {human(r.archive_bytes)} · {new Date(r.at * 1000).toLocaleDateString()}
            </span>
            <Button variant="ghost" size="sm" onClick={() => consent({ type: "restore-backup", id: r.id })}>
              <Undo2 /> Restore…
            </Button>
          </Card>
        ))}
      </div>
    </div>
  );
}
