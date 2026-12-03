import * as React from "react";
import { Hand, RefreshCw, ShieldCheck, Terminal } from "lucide-react";
import { useJob } from "@/lib/jobs";
import { JobProgress, Finished } from "@/components/JobProgress";
import { api, type Cache } from "@/lib/api";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Card, Checkbox } from "@/components/ui";
import { cn, human, tildify } from "@/lib/utils";

export function CachesView({ version }: { version: number }) {
  const consent = useConsent();
  const job = useJob<Cache[]>("caches");
  const caches = job.result;
  const [selected, setSelected] = React.useState<Set<string>>(new Set());

  // Measured in the background from app start; re-measured after any cleanup.
  React.useEffect(() => setSelected(new Set()), [version]);

  if (!caches)
    return (
      <div className="space-y-3 p-5">
        <p className="text-muted-foreground">Machine-wide caches outside your projects (npm, pnpm, Xcode, Docker…).</p>
        <JobProgress id="caches" />
        {job.status === "stopped" || job.status === "error" ? (
          <Button onClick={() => job.start(() => api.caches())}>
            <RefreshCw /> Measure caches
          </Button>
        ) : null}
      </div>
    );

  const toggle = (id: string) =>
    setSelected((s) => {
      const n = new Set(s);
      n.has(id) ? n.delete(id) : n.add(id);
      return n;
    });
  const total = caches.filter((c) => selected.has(c.id)).reduce((s, c) => s + c.size, 0);

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-3 border-b px-5 py-2.5">
        <span className="min-w-0 flex-1 truncate text-muted-foreground">
          Machine-wide caches outside your projects. Uses each tool's own cleanup command where one exists.
        </span>
        <Finished id="caches" />
        <Button variant="outline" size="sm" disabled={job.running} onClick={() => job.start(() => api.caches())}>
          <RefreshCw className={job.running ? "animate-spin" : ""} /> Re-measure
        </Button>
      </div>
      <div className="min-h-0 flex-1 space-y-2 overflow-auto p-5">
        <JobProgress id="caches" />
        {caches.map((c) => {
          const manual = c.action.type === "manual";
          return (
            <Card
              key={c.id}
              className={cn("grid grid-cols-[28px_1fr_auto_90px] items-center gap-3 px-4 py-3", !manual && "hover:bg-accent/40", selected.has(c.id) && "bg-accent/70")}
              onClick={() => !manual && toggle(c.id)}
            >
              {manual ? <Hand className="size-4 text-muted-foreground" /> : <Checkbox checked={selected.has(c.id)} onCheckedChange={() => toggle(c.id)} onClick={(e) => e.stopPropagation()} />}
              <div className="min-w-0">
                <div className="font-medium">{c.name}</div>
                <div className="truncate text-[11px] text-muted-foreground">{tildify(c.path)} — {c.why}</div>
                {c.action.type === "manual" && <div className="selectable mt-1 font-mono text-[11px]">{c.action.hint}</div>}
              </div>
              {c.action.type === "command" ? (
                <Badge variant="outline"><Terminal className="size-3" /> {c.action.program} {c.action.args.join(" ")}</Badge>
              ) : c.action.type === "quarantine" ? (
                <Badge variant="success">quarantine</Badge>
              ) : (
                <Badge>manual</Badge>
              )}
              <span className="text-right tabular-nums">{human(c.size)}</span>
            </Card>
          );
        })}
      </div>
      <div className="flex items-center gap-3 border-t bg-card px-5 py-2.5">
        <span className="text-muted-foreground">{selected.size ? `${selected.size} selected · ~${human(total)}` : "Select caches to review"}</span>
        <Button className="ml-auto" disabled={!selected.size} onClick={() => consent({ type: "clean-caches", ids: [...selected] })}>
          <ShieldCheck /> Review…
        </Button>
      </div>
    </div>
  );
}
