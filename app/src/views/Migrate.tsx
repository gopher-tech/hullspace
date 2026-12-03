import { ArrowRightLeft, Loader2, Package, RefreshCw } from "lucide-react";
import { api, type MigrateReport } from "@/lib/api";
import { useJob } from "@/lib/jobs";
import { Finished, JobProgress } from "@/components/JobProgress";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Card } from "@/components/ui";
import { human, tildify } from "@/lib/utils";

export function MigrateView() {
  const job = useJob<MigrateReport>("migrate");
  const consent = useConsent();
  const report = job.result;
  const run = () => job.start(() => api.migrate());

  return (
    <div className="space-y-4 p-5">
      <Card className="flex items-center gap-4 p-4">
        <Package className="size-6 text-muted-foreground" />
        <div className="flex-1">
          <div className="font-medium">npm / yarn → pnpm estimate</div>
          <div className="text-xs text-muted-foreground">
            pnpm stores each package version once and clones it into projects. This estimates the savings per project.
            Migrate moves one project at a time on a new git branch, checks its build and tests, and undoes everything if they fail.
          </div>
          <div className="mt-1"><Finished id="migrate" /></div>
        </div>
        <Button onClick={run} disabled={job.running}>
          {job.running ? <Loader2 className="animate-spin" /> : <RefreshCw />} {job.running ? "Running…" : report ? "Run again" : "Estimate"}
        </Button>
      </Card>
      <JobProgress id="migrate" />
      {report && (
        <>
          <div className="grid grid-cols-3 gap-3">
            <Card className="p-4"><div className="text-xs text-muted-foreground">npm/yarn projects</div><div className="text-xl font-semibold">{report.projects_scanned}</div></Card>
            <Card className="p-4"><div className="text-xs text-muted-foreground">installed → unique</div><div className="text-xl font-semibold">{human(report.total_bytes)} → {human(report.unique_bytes)}</div></Card>
            <Card className="p-4"><div className="text-xs text-muted-foreground">estimated savings</div><div className="text-xl font-semibold text-success">{human(report.total_bytes - report.unique_bytes)}</div></Card>
          </div>
          <div className="space-y-2">
            {report.projects.slice(0, 50).map((p) => (
              <Card key={p.project} className="p-3">
                <div className="flex items-center gap-2">
                  <span className="font-mono text-xs">{tildify(p.rel)}</span>
                  <Badge variant="outline">{p.package_manager ?? "no lockfile"}</Badge>
                  <span className="ml-auto tabular-nums text-success">{human(p.savings)}</span>
                  {p.package_manager && (
                    <Button variant="outline" size="sm" onClick={() => consent({ type: "migrate-pnpm", project: p.project })}>
                      <ArrowRightLeft /> Migrate…
                    </Button>
                  )}
                </div>
                <ul className="mt-1.5 list-disc space-y-0.5 pl-5 text-xs text-muted-foreground">
                  {p.notes.map((n, i) => <li key={i} className="selectable">{n}</li>)}
                </ul>
              </Card>
            ))}
          </div>
          <p className="text-xs text-muted-foreground">
            Migrating keeps the same versions and npm's flat folder layout, so code keeps working. It runs the project's own install, build and
            test scripts, needs a clean git repo, and commits only on its own branch (never merges or pushes). The old node_modules stays in Quarantine.
          </p>
        </>
      )}
    </div>
  );
}
