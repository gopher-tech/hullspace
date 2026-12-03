import * as React from "react";
import { Globe, Loader2, ShieldAlert, ShieldCheck } from "lucide-react";
import { api, type SecurityReport, type Severity } from "@/lib/api";
import { useJob } from "@/lib/jobs";
import { Finished, JobProgress } from "@/components/JobProgress";
import { Badge, Button, Card, Checkbox } from "@/components/ui";
import { tildify } from "@/lib/utils";

const SEV: Record<Severity, { label: string; variant: "destructive" | "warning" | "outline" }> = {
  high: { label: "High", variant: "destructive" },
  medium: { label: "Medium", variant: "warning" },
  info: { label: "Info", variant: "outline" },
};

export function SecurityView({ root }: { root: string }) {
  const job = useJob<SecurityReport>("security");
  const report = job.result;
  const running = job.running;
  const [online, setOnline] = React.useState(false);
  const [showInfo, setShowInfo] = React.useState(false);

  const run = () => job.start(() => api.security(root, online));

  const count = (s: Severity) => report?.findings.filter((f) => f.severity === s).length ?? 0;
  const shown = report?.findings.filter((f) => showInfo || f.severity !== "info") ?? [];

  return (
    <div className="space-y-4 p-5">
      <Card className="flex items-center gap-4 p-4">
        <ShieldAlert className="size-6 text-muted-foreground" />
        <div className="flex-1">
          <div className="font-medium">Malware indicators in dependencies and projects</div>
          <div className="text-xs text-muted-foreground">
            Shai-Hulud worm files and workflows, suspicious install scripts, auto-running VS Code tasks, Python .pth startup code, git hooks. Read-only.
          </div>
          <label className="mt-2 flex items-center gap-1.5 text-xs">
            <Checkbox checked={online} onCheckedChange={(v) => setOnline(!!v)} />
            <Globe className="size-3" /> Also check against OSV's known-malware database (sends package names + versions only; no code or paths)
          </label>
          <div className="mt-1"><Finished id="security" /></div>
        </div>
        <Button onClick={run} disabled={running || !root}>
          {running ? <Loader2 className="animate-spin" /> : <ShieldCheck />} {running ? "Scanning…" : report ? "Scan again" : "Run scan"}
        </Button>
      </Card>
      <JobProgress id="security" />

      {report && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant={count("high") ? "destructive" : "success"}>{count("high")} high</Badge>
            <Badge variant={count("medium") ? "warning" : "success"}>{count("medium")} medium</Badge>
            <Badge variant="outline">{count("info")} info</Badge>
            <span className="text-xs text-muted-foreground">
              {report.npm_packages.toLocaleString()} npm packages ({report.npm_unique.toLocaleString()} unique) · {report.pypi_packages} PyPI · {report.crates} crates ·{" "}
              {report.npm_with_install_scripts} run install scripts
              {report.online && ` · ${report.vulnerable_versions} versions with known vulnerabilities (use npm audit / pip-audit / cargo audit)`}
            </span>
            <label className="ml-auto flex items-center gap-1.5 text-xs text-muted-foreground">
              <Checkbox checked={showInfo} onCheckedChange={(v) => setShowInfo(!!v)} /> Show info
            </label>
          </div>
          {count("high") > 0 && (
            <Card className="border-destructive/50 bg-destructive/10 p-3 text-sm">
              Don't run installs or builds in affected projects. Rotate npm, GitHub and cloud tokens used on this machine, check GitHub for unknown
              repos/workflows, then remove the package and pin a clean version.
            </Card>
          )}
          {shown.length === 0 && <p className="text-muted-foreground">No high or medium findings.</p>}
          <div className="space-y-2">
            {shown.map((f, i) => (
              <Card key={i} className="p-3">
                <div className="flex items-center gap-2">
                  <Badge variant={SEV[f.severity].variant}>{SEV[f.severity].label}</Badge>
                  <span className="font-medium">{f.title}</span>
                </div>
                <div className="selectable mt-1 font-mono text-[11px] text-muted-foreground">{tildify(f.path)}</div>
                <div className="selectable mt-1 text-xs">{f.detail}</div>
              </Card>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
