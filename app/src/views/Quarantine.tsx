import * as React from "react";
import { AlertTriangle, Trash2, Undo2 } from "lucide-react";
import { api, type QuarantineView as QView } from "@/lib/api";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Card } from "@/components/ui";
import { human, tildify } from "@/lib/utils";

export function QuarantineView({ version }: { version: number }) {
  const consent = useConsent();
  const [view, setView] = React.useState<QView | null>(null);
  const [error, setError] = React.useState("");

  React.useEffect(() => {
    api.quarantine().then(setView).catch((e) => setError(String(e)));
  }, [version]);

  if (error) return <p className="selectable p-5 text-destructive">{error}</p>;
  if (!view) return <p className="p-5 text-muted-foreground">Loading…</p>;

  const now = Date.now() / 1000;
  const ageDays = (created: number) => Math.floor((now - created) / 86400);
  const due = view.batches.filter((b) => ageDays(b.created) >= view.retention_days).map((b) => b.id);

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-3 border-b px-5 py-2.5">
        <span className="text-muted-foreground">
          {view.batches.length} {view.batches.length === 1 ? "batch" : "batches"} · {human(view.live_bytes)} held · kept {view.retention_days} days before purge is offered
        </span>
        <Button className="ml-auto" variant="outline" size="sm" disabled={!due.length} onClick={() => consent({ type: "purge", batches: due })}>
          <Trash2 /> Purge {due.length} due…
        </Button>
        <Button variant="destructive" size="sm" disabled={!view.batches.length} onClick={() => consent({ type: "purge", batches: view.batches.map((b) => b.id) })}>
          <Trash2 /> Purge all…
        </Button>
      </div>
      <div className="min-h-0 flex-1 space-y-3 overflow-auto p-5">
        {view.unreadable > 0 && (
          <div className="flex items-center gap-2 rounded-md border border-warning/30 bg-warning/10 px-3 py-2 text-xs">
            <AlertTriangle className="size-3.5 shrink-0 text-warning" />
            {view.unreadable} {view.unreadable === 1 ? "batch needs" : "batches need"} a newer hullspace. They are left untouched; update the app and the CLI (brew upgrade hullspace) to see them.
          </div>
        )}
        {view.batches.length === 0 && (
          <p className="text-muted-foreground">Quarantine is empty. Anything you clean lands here first, so you can restore it.</p>
        )}
        {[...view.batches].reverse().map((b) => {
          const live = b.entries.filter((e) => !e.restored);
          return (
            <Card key={b.id} className="overflow-hidden">
              <div className="flex items-center gap-2 border-b bg-muted/40 px-4 py-2">
                <span className="font-medium">{new Date(b.created * 1000).toLocaleString()}</span>
                <Badge variant="outline">{live.length} items</Badge>
                <span className="text-xs text-muted-foreground">{human(live.reduce((s, e) => s + e.bytes, 0))} · {ageDays(b.created)}d old</span>
                <Button className="ml-auto" variant="outline" size="sm" onClick={() => consent({ type: "restore", batch: b.id, items: null })}>
                  <Undo2 /> Restore batch…
                </Button>
              </div>
              {live.map((e) => (
                <div key={e.id} className="grid grid-cols-[1fr_100px_80px_90px] items-center gap-3 border-b px-4 py-1.5 last:border-b-0">
                  <div className="min-w-0">
                    <div className="truncate font-mono text-xs">{tildify(e.original)}</div>
                    {e.reason.startsWith("LOCAL-ONLY") && (
                      <div className="flex items-center gap-1 text-[11px] text-warning"><AlertTriangle className="size-3" /> {e.reason}</div>
                    )}
                  </div>
                  <Badge variant="outline" className="justify-self-start">{e.what}</Badge>
                  <span className="text-right tabular-nums text-muted-foreground">{human(e.bytes)}</span>
                  <Button variant="ghost" size="sm" onClick={() => consent({ type: "restore", batch: b.id, items: [e.id] })}>
                    <Undo2 /> Restore
                  </Button>
                </div>
              ))}
            </Card>
          );
        })}
      </div>
    </div>
  );
}
