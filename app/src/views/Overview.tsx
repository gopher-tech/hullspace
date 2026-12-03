import * as React from "react";
import { hierarchy, treemap, treemapSquarify } from "d3-hierarchy";
import { ArrowRight } from "lucide-react";
import { KIND_LABEL, type Overview } from "@/lib/api";
import { Button, Card, Tip } from "@/components/ui";
import { human } from "@/lib/utils";

export function OverviewView({ overview: o, onNavigate }: { overview: Overview; onNavigate: (tab: string) => void }) {
  const shared = o.allocated - o.reclaimable;
  const maxKind = Math.max(1, ...o.kinds.map((k) => k.reclaimable));
  const maxBucket = Math.max(1, ...o.idle_buckets.map(([, b]) => b));

  return (
    <div className="flex h-full min-h-[560px] flex-col gap-4 p-5">
      <div className="grid shrink-0 grid-cols-4 gap-3">
        <Stat label="Actually reclaimable" value={human(o.reclaimable)} sub={`du reports ${human(o.allocated)}; ${human(shared)} is shared with package stores`} />
        <Stat label="Offered by your policy" value={human(o.offered)} sub="idle, reproducible, not tracked by git" action={() => onNavigate("artifacts")} />
        <Stat label="Worktrees safe to remove" value={`${o.worktrees_safe} / ${o.worktrees}`} sub={`${o.worktrees_orphaned} orphaned`} action={() => onNavigate("worktrees")} />
        <Stat
          label="node_modules by manager"
          value={Object.entries(o.package_managers).sort((a, b) => b[1] - a[1]).slice(0, 2).map(([k, v]) => `${k} ${v}`).join(" · ")}
          sub="see pnpm migration estimate"
          action={() => onNavigate("migrate")}
        />
      </div>

      <Card className="flex min-h-[160px] flex-1 flex-col p-4">
        <h3 className="mb-3 font-medium">Where the reclaimable space is</h3>
        <Treemap data={o.families.slice(0, 40)} />
      </Card>

      <div className="grid shrink-0 grid-cols-2 gap-3">
        <Card className="p-4">
          <h3 className="mb-3 font-medium">By kind</h3>
          <div className="space-y-1.5">
            {[...o.kinds].sort((a, b) => b.reclaimable - a.reclaimable).map((k) => (
              <Bar key={k.kind} label={KIND_LABEL[k.kind] ?? k.kind} value={k.reclaimable} max={maxKind} note={`${k.count}`} />
            ))}
          </div>
        </Card>
        <Card className="p-4">
          <h3 className="mb-3 font-medium">By project idle time</h3>
          <div className="space-y-1.5">
            {o.idle_buckets.map(([label, b]) => (
              <Bar key={label} label={label} value={b} max={maxBucket} />
            ))}
          </div>
          <p className="mt-3 text-xs text-muted-foreground">Idle = no commits, index changes or manifest edits in the project.</p>
        </Card>
      </div>
    </div>
  );
}

function Stat({ label, value, sub, action }: { label: string; value: string; sub: string; action?: () => void }) {
  return (
    <Card className="flex flex-col gap-1 p-4">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="text-xl font-semibold tabular-nums">{value}</div>
      <div className="text-[11px] text-muted-foreground">{sub}</div>
      {action && (
        <Button variant="ghost" size="sm" className="mt-1 self-start px-0 text-primary hover:bg-transparent" onClick={action}>
          Review <ArrowRight />
        </Button>
      )}
    </Card>
  );
}

function Bar({ label, value, max, note }: { label: string; value: number; max: number; note?: string }) {
  return (
    <div className="grid grid-cols-[110px_1fr_96px] items-center gap-2">
      <span className="truncate">{label}</span>
      <div className="h-2 rounded-full bg-muted">
        <div className="h-2 rounded-full bg-primary" style={{ width: `${(value / max) * 100}%` }} />
      </div>
      <span className="whitespace-nowrap text-right tabular-nums text-muted-foreground">
        {human(value)}
        {note && <span className="ml-1 text-[10px]">×{note}</span>}
      </span>
    </div>
  );
}

function Treemap({ data }: { data: [string, number][] }) {
  const ref = React.useRef<HTMLDivElement>(null);
  const [width, setWidth] = React.useState(800);
  const [height, setHeight] = React.useState(200);
  React.useLayoutEffect(() => {
    if (!ref.current) return;
    setWidth(ref.current.clientWidth);
    setHeight(ref.current.clientHeight);
    const ro = new ResizeObserver(([e]) => {
      setWidth(e.contentRect.width);
      setHeight(e.contentRect.height);
    });
    ro.observe(ref.current);
    return () => ro.disconnect();
  }, []);
  const total = data.reduce((s, [, v]) => s + v, 0);
  const root = hierarchy<{ name: string; value: number; children?: { name: string; value: number }[] }>({
    name: "root",
    value: 0,
    children: data.filter(([, v]) => v > 0).map(([name, value]) => ({ name, value })),
  }).sum((d) => (d.children ? 0 : d.value));
  const leaves = treemap<typeof root.data>().tile(treemapSquarify).size([width, height]).paddingInner(2).round(true)(root).leaves();

  return (
    <div ref={ref} className="relative min-h-0 w-full flex-1">
      {leaves.map((l) => {
        const w = l.x1 - l.x0;
        const h = l.y1 - l.y0;
        const share = l.data.value / Math.max(1, total);
        return (
          <Tip key={l.data.name} content={`${l.data.name} — ${human(l.data.value)}`}>
            <div
              className="absolute overflow-hidden rounded-[4px] p-1.5 text-[11px] leading-tight text-white"
              style={{
                left: l.x0,
                top: l.y0,
                width: w,
                height: h,
                background: `color-mix(in oklch, var(--primary) ${Math.min(100, Math.round(45 + share * 200))}%, var(--muted))`,
              }}
            >
              {w > 60 && h > 28 && (
                <>
                  <div className="truncate font-medium">{l.data.name}</div>
                  <div className="opacity-80">{human(l.data.value)}</div>
                </>
              )}
            </div>
          </Tip>
        );
      })}
    </div>
  );
}
