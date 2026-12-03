import { CircleCheck, CircleStop, Square } from "lucide-react";
import type { JobId } from "@/lib/api";
import { eta, fmtDuration, useJob, useNow, type JobState } from "@/lib/jobs";
import { Button } from "@/components/ui";
import { cn } from "@/lib/utils";

export function Bar({ j, className }: { j: JobState; className?: string }) {
  const pct = j.total ? Math.min(100, ((j.done ?? 0) / j.total) * 100) : null;
  return (
    <div className={cn("relative h-1.5 w-full overflow-hidden rounded-full bg-muted", className)}>
      {pct == null ? (
        <div className="absolute inset-y-0 w-1/3 animate-[indeterminate_1.4s_ease-in-out_infinite] rounded-full bg-primary/80" />
      ) : (
        <div className="h-full rounded-full bg-primary transition-[width] duration-300" style={{ width: `${pct}%` }} />
      )}
    </div>
  );
}

/** Live progress for one background job: step, n of total, elapsed, ETA, and Stop. */
export function JobProgress({ id, className }: { id: JobId; className?: string }) {
  const j = useJob(id);
  const now = useNow(j.running);
  if (j.status === "idle" || j.status === "done") return null;

  if (j.status === "stopped")
    return (
      <div className={cn("flex items-center gap-2 rounded-lg border px-4 py-2.5 text-xs text-muted-foreground", className)}>
        <CircleStop className="size-3.5" /> Stopped after {fmtDuration((j.finishedAt ?? now) - (j.startedAt ?? now))}. Nothing was changed
        {j.result ? "; showing the previous results." : "."}
      </div>
    );
  if (j.status === "error") return <div className={cn("selectable rounded-lg border border-destructive/40 bg-destructive/10 px-4 py-2.5 text-destructive", className)}>{j.error}</div>;

  const left = eta(j, now);
  return (
    <div className={cn("space-y-2 rounded-lg border bg-card px-4 py-3", className)}>
      <div className="flex items-center gap-3 text-xs">
        <span className="font-medium">{j.stepLabel || j.message}</span>
        {j.total ? (
          <span className="tabular-nums text-muted-foreground">
            {(j.done ?? 0).toLocaleString()} of {j.total.toLocaleString()}
          </span>
        ) : null}
        <span className="ml-auto tabular-nums text-muted-foreground">
          {fmtDuration(now - (j.startedAt ?? now))} elapsed{left != null && ` · about ${fmtDuration(left)} left in this step`}
        </span>
        <Button variant="outline" size="sm" onClick={j.stop} disabled={j.message === "Stopping…"}>
          <Square className="fill-current" /> {j.message === "Stopping…" ? "Stopping…" : "Stop"}
        </Button>
      </div>
      <Bar j={j} />
      <p className="text-[11px] text-muted-foreground">Read-only. Keeps running if you switch tabs; stopping is safe and changes nothing.</p>
    </div>
  );
}

/** Small "finished" note with time, for result headers. */
export function Finished({ id }: { id: JobId }) {
  const j = useJob(id);
  if (j.status !== "done" || !j.finishedAt) return null;
  return (
    <span className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap text-xs text-muted-foreground">
      <CircleCheck className="size-3.5 shrink-0 text-success" /> Updated {new Date(j.finishedAt).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}
      <span className="opacity-70">· took {fmtDuration(j.finishedAt - (j.startedAt ?? j.finishedAt))}</span>
    </span>
  );
}
