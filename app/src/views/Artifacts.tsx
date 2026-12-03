import * as React from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { AlertTriangle, Lock, ShieldCheck } from "lucide-react";
import { api, KIND_LABEL, type Kind, type PlanItem } from "@/lib/api";
import { useConsent } from "@/components/Consent";
import { Badge, Button, Checkbox, Input, Tip } from "@/components/ui";
import { ago, cn, human } from "@/lib/utils";

export function ArtifactsView({ version }: { version: number }) {
  const consent = useConsent();
  const [items, setItems] = React.useState<PlanItem[] | null>(null);
  const [error, setError] = React.useState("");
  const [kind, setKind] = React.useState<Kind | "all">("all");
  const [query, setQuery] = React.useState("");
  const [showProtected, setShowProtected] = React.useState(false);
  const [selected, setSelected] = React.useState<Set<string>>(new Set());

  React.useEffect(() => {
    api.plan().then(setItems).catch((e) => setError(String(e)));
    setSelected(new Set());
  }, [version]);

  const kinds = React.useMemo(() => {
    const m = new Map<Kind, number>();
    for (const i of items ?? []) if (!i.protected) m.set(i.kind, (m.get(i.kind) ?? 0) + i.reclaimable);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  }, [items]);

  const visible = React.useMemo(() => {
    const q = query.toLowerCase();
    return (items ?? [])
      .filter((i) => (showProtected ? true : !i.protected))
      .filter((i) => kind === "all" || i.kind === kind)
      .filter((i) => !q || i.rel.toLowerCase().includes(q))
      .sort((a, b) => Number(!!a.protected) - Number(!!b.protected) || b.reclaimable - a.reclaimable);
  }, [items, kind, query, showProtected]);

  const offeredVisible = visible.filter((i) => !i.protected);
  const selectedItems = (items ?? []).filter((i) => selected.has(i.path));
  const selectedBytes = selectedItems.reduce((s, i) => s + i.reclaimable, 0);
  const allVisibleSelected = offeredVisible.length > 0 && offeredVisible.every((i) => selected.has(i.path));

  const toggle = (path: string) =>
    setSelected((s) => {
      const n = new Set(s);
      n.has(path) ? n.delete(path) : n.add(path);
      return n;
    });
  const toggleAllVisible = () =>
    setSelected((s) => {
      const n = new Set(s);
      offeredVisible.forEach((i) => (allVisibleSelected ? n.delete(i.path) : n.add(i.path)));
      return n;
    });

  const parentRef = React.useRef<HTMLDivElement>(null);
  const rows = useVirtualizer({ count: visible.length, getScrollElement: () => parentRef.current, estimateSize: () => 52, overscan: 12 });

  if (error) return <p className="selectable p-5 text-destructive">{error}</p>;
  if (!items) return <p className="p-5 text-muted-foreground">Loading…</p>;
  const protectedCount = items.filter((i) => i.protected).length;

  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b px-5 py-2.5">
        <Chip active={kind === "all"} onClick={() => setKind("all")}>All</Chip>
        {kinds.map(([k, b]) => (
          <Chip key={k} active={kind === k} onClick={() => setKind(k)}>
            {KIND_LABEL[k]} <span className="text-muted-foreground">{human(b)}</span>
          </Chip>
        ))}
        <Input className="ml-auto w-56" placeholder="Filter by path…" value={query} onChange={(e) => setQuery(e.target.value)} />
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <Checkbox checked={showProtected} onCheckedChange={(v) => setShowProtected(!!v)} />
          Show {protectedCount} protected
        </label>
      </div>

      <div className="grid grid-cols-[28px_1fr_120px_90px_90px] items-center gap-3 border-b px-5 py-1.5 text-[11px] uppercase tracking-wide text-muted-foreground">
        <Checkbox checked={allVisibleSelected} onCheckedChange={toggleAllVisible} aria-label="Select all shown" disabled={!offeredVisible.length} />
        <span>Path</span>
        <span>Kind</span>
        <span className="text-right">Frees</span>
        <span className="text-right">Idle</span>
      </div>

      <div ref={parentRef} className="min-h-0 flex-1 overflow-auto">
        <div style={{ height: rows.getTotalSize(), position: "relative" }}>
          {rows.getVirtualItems().map((v) => {
            const i = visible[v.index];
            const locked = !!i.protected;
            return (
              <div
                key={i.path}
                className={cn(
                  "absolute inset-x-0 grid grid-cols-[28px_1fr_120px_90px_90px] items-center gap-3 border-b px-5",
                  locked ? "opacity-55" : "hover:bg-accent/50",
                  selected.has(i.path) && "bg-accent/70",
                )}
                style={{ top: v.start, height: v.size }}
                onClick={() => !locked && toggle(i.path)}
              >
                {locked ? (
                  <Tip content={i.protected}>
                    <Lock className="size-3.5 text-muted-foreground" />
                  </Tip>
                ) : (
                  <Checkbox checked={selected.has(i.path)} onCheckedChange={() => toggle(i.path)} onClick={(e) => e.stopPropagation()} />
                )}
                <div className="min-w-0">
                  <div className="truncate font-mono text-xs">{i.rel}</div>
                  <div className="flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
                    {locked ? (
                      <span>{i.protected}</span>
                    ) : (
                      <>
                        <span>rebuild: {i.regenerate}</span>
                        {i.shared > 0 && <span>· {human(i.shared)} shared (not freed)</span>}
                        {i.cautions.length > 0 && (
                          <Tip content={i.cautions.join(" · ")}>
                            <span className="inline-flex items-center gap-0.5 text-warning"><AlertTriangle className="size-3" /> caution</span>
                          </Tip>
                        )}
                      </>
                    )}
                  </div>
                </div>
                <Badge variant="outline" className="justify-self-start">{KIND_LABEL[i.kind]}</Badge>
                <span className="text-right tabular-nums">{human(i.reclaimable)}</span>
                <span className="text-right text-muted-foreground">{ago(i.idle_days)}</span>
              </div>
            );
          })}
        </div>
      </div>

      <div className="flex items-center gap-3 border-t bg-card px-5 py-2.5">
        <span className="text-muted-foreground">
          {selected.size ? `${selected.size} selected · ${human(selectedBytes)}` : `${offeredVisible.length} offered · ${human(offeredVisible.reduce((s, i) => s + i.reclaimable, 0))}`}
        </span>
        {selected.size > 0 && <Button variant="ghost" size="sm" onClick={() => setSelected(new Set())}>Clear</Button>}
        <Button className="ml-auto" disabled={!selected.size} onClick={() => consent({ type: "quarantine-artifacts", paths: [...selected] })}>
          <ShieldCheck /> Review {selected.size || ""} items…
        </Button>
      </div>
    </div>
  );
}

export function Chip({ active, onClick, children }: { active: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button
      onClick={onClick}
      className={cn("rounded-full border px-2.5 py-0.5 text-xs", active ? "border-primary bg-primary/10 text-foreground" : "hover:bg-accent")}
    >
      {children}
    </button>
  );
}
