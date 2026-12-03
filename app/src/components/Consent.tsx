// The single place the app changes anything. It shows the core's proposal verbatim and only
// executes after the user types the proposal's confirmation word.
import * as React from "react";
import { AlertTriangle, CheckCircle2, Loader2, ShieldCheck, Trash2, Undo2 } from "lucide-react";
import { api, type Action, type ActionReport, type Proposal } from "@/lib/api";
import { Button, Dialog, Input } from "@/components/ui";
import { human, tildify } from "@/lib/utils";

type State =
  | { step: "closed" }
  | { step: "proposing" }
  | { step: "review"; proposal: Proposal }
  | { step: "running"; proposal: Proposal }
  | { step: "done"; action: Action; proposal: Proposal; report: ActionReport }
  | { step: "error"; message: string; changed: boolean };

const ConsentContext = React.createContext<(action: Action) => void>(() => {});

export function useConsent() {
  return React.useContext(ConsentContext);
}

export function ConsentProvider({ onChanged, children }: { onChanged: () => void; children: React.ReactNode }) {
  const [state, setState] = React.useState<State>({ step: "closed" });
  const [typed, setTyped] = React.useState("");
  const action = React.useRef<Action | null>(null);
  // Bumped whenever the dialog closes or a new request starts, so a late proposal can't reopen it.
  const seq = React.useRef(0);

  const request = React.useCallback(async (a: Action) => {
    const id = ++seq.current;
    action.current = a;
    setTyped("");
    setState({ step: "proposing" });
    try {
      const proposal = await api.propose(a);
      if (id !== seq.current) return void api.cancel(proposal.token);
      setState({ step: "review", proposal });
    } catch (e) {
      if (id === seq.current) setState({ step: "error", message: String(e), changed: false });
    }
  }, []);

  const close = () => {
    if (state.step === "running") return; // can't dismiss while acting
    if (state.step === "review") api.cancel(state.proposal.token);
    seq.current++;
    setState({ step: "closed" });
  };

  const run = async () => {
    if (state.step !== "review" || !action.current) return;
    const proposal = state.proposal;
    const a = action.current;
    setState({ step: "running", proposal });
    try {
      const report = await api.execute(proposal.token, typed);
      setState({ step: "done", action: a, proposal, report });
    } catch (e) {
      // A failure can come part-way through (some caches cleaned, some items purged), so don't
      // claim nothing changed; refresh so the screens show the real state.
      setState({ step: "error", message: String(e), changed: true });
    }
    onChanged();
  };

  const open = state.step !== "closed";
  const proposal = "proposal" in state ? state.proposal : null;
  const matches = proposal ? typed.trim() === proposal.confirm_word : false;
  const failed = state.step === "done" && state.report.done.length === 0 && state.report.skipped.length > 0;
  const migrate = state.step === "done" && state.action.type === "migrate-pnpm";
  const undoable = state.step === "done" && !state.proposal.permanent && !!state.report.batch_id
    && state.report.done.length > 0 && !migrate && state.action.type !== "restore";

  return (
    <ConsentContext.Provider value={request}>
      {children}
      <Dialog
        open={open}
        onOpenChange={(o) => !o && close()}
        title={
          state.step === "proposing" ? "Checking current state…" :
          state.step === "error" ? (state.changed ? "Something went wrong" : "Couldn't prepare this") :
          state.step === "done" ? (failed ? "Not done" : "Done") :
          proposal?.title
        }
        description={
          state.step === "review" || state.step === "running"
            ? proposal?.note
            : undefined
        }
      >
        {state.step === "proposing" && (
          <div className="flex items-center gap-2 py-6 text-muted-foreground">
            <Loader2 className="size-4 animate-spin" /> Re-checking every item against your disk…
          </div>
        )}

        {state.step === "error" && (
          <>
            <p className="selectable rounded-md bg-destructive/10 p-3 text-destructive">{state.message}</p>
            {state.changed && (
              <p className="text-muted-foreground">
                Some items may have been handled before the error. The lists are refreshed; anything moved is in the Quarantine tab.
              </p>
            )}
            <div className="flex justify-end">
              <Button variant="outline" onClick={() => setState({ step: "closed" })}>Close</Button>
            </div>
          </>
        )}

        {(state.step === "review" || state.step === "running") && proposal && (
          <>
            <div className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-2 font-mono text-[11.5px] leading-5 selectable">
              {proposal.lines.map((l, i) => (
                <div key={i} className="whitespace-pre">{tildify(l)}</div>
              ))}
            </div>
            {proposal.warnings.length > 0 && (
              <div className="space-y-1 rounded-md border border-warning/40 bg-warning/10 p-3">
                {proposal.warnings.map((w, i) => (
                  <div key={i} className="flex gap-2">
                    <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-warning" />
                    <span className="selectable">{tildify(w)}</span>
                  </div>
                ))}
              </div>
            )}
            <label className="mt-1 text-muted-foreground">
              Type <span className="font-mono font-semibold text-foreground">{proposal.confirm_word}</span> to confirm
            </label>
            <Input
              autoFocus
              value={typed}
              disabled={state.step === "running"}
              onChange={(e) => setTyped(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && matches && run()}
              placeholder={proposal.confirm_word}
              spellCheck={false}
              autoCorrect="off"
              autoCapitalize="off"
            />
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">{proposal.count} items · {human(proposal.bytes)}</span>
              <div className="flex gap-2">
                <Button variant="outline" onClick={close} disabled={state.step === "running"}>Cancel</Button>
                <Button variant={proposal.permanent ? "destructive" : "default"} disabled={!matches || state.step === "running"} onClick={run}>
                  {state.step === "running" ? <Loader2 className="animate-spin" /> : proposal.permanent ? <Trash2 /> : <ShieldCheck />}
                  {proposal.button}
                </Button>
              </div>
            </div>
          </>
        )}

        {state.step === "done" && (
          <>
            <div className="flex items-center gap-2">
              {failed ? <AlertTriangle className="size-5 text-warning" /> : <CheckCircle2 className="size-5 text-success" />}
              <span>
                {state.report.done.length} done · {human(state.report.done.reduce((s, [, b]) => s + b, 0))}
                {state.report.skipped.length > 0 && ` · ${state.report.skipped.length} skipped`}
              </span>
            </div>
            {state.report.skipped.length > 0 && (
              <div className="max-h-40 overflow-auto rounded-md border p-2 text-xs selectable">
                {state.report.skipped.map(([p, why], i) => (
                  <div key={i}><span className="font-mono">{tildify(p)}</span> — {why}</div>
                ))}
              </div>
            )}
            {state.report.output.length > 0 && (
              <div className="max-h-56 overflow-auto rounded-md border bg-muted/40 p-2 font-mono text-[11.5px] leading-5 selectable">
                {state.report.output.map((l, i) => (
                  <div key={i} className="whitespace-pre-wrap">{tildify(l)}</div>
                ))}
              </div>
            )}
            {undoable && (
              <p className="text-muted-foreground">Space is freed when you purge quarantine (Quarantine tab).</p>
            )}
            <div className="flex justify-end gap-2">
              {undoable && (
                <Button variant="outline" onClick={() => request({ type: "restore", batch: state.report.batch_id!, items: null })}>
                  <Undo2 /> Undo
                </Button>
              )}
              <Button onClick={() => setState({ step: "closed" })}>Close</Button>
            </div>
          </>
        )}
      </Dialog>
    </ConsentContext.Provider>
  );
}
