import * as React from "react";
import { api, listen, type JobId } from "@/lib/api";

// Long read-only jobs run here, outside any one screen, so they keep going (and keep their
// results) when you switch tabs. Every job can be stopped; stopping never changes anything.

export type JobStatus = "idle" | "running" | "done" | "error" | "stopped";

export interface JobState {
  status: JobStatus;
  message: string;
  done?: number;
  total?: number;
  /** When the current n/total step started, for the ETA. */
  stepStartedAt?: number;
  stepLabel?: string;
  startedAt?: number;
  finishedAt?: number;
  error?: string;
  result?: unknown;
}

export const JOB_LABEL: Record<JobId, string> = {
  scan: "Scan",
  migrate: "pnpm estimate",
  security: "Security scan",
  caches: "Cache sizes",
};

export const JOB_TAB: Record<JobId, string> = {
  scan: "overview",
  migrate: "migrate",
  security: "security",
  caches: "caches",
};

const STOPPED = /^Stopped\./;

interface Ctx {
  jobs: Record<JobId, JobState>;
  start: <T>(id: JobId, run: () => Promise<T>) => Promise<T | undefined>;
  stop: (id: JobId) => void;
}

const JobsContext = React.createContext<Ctx | null>(null);
const idle = (): JobState => ({ status: "idle", message: "" });

/** "Measuring sizes 12/340" → label "Measuring sizes", 12, 340 */
function parse(message: string) {
  const m = message.match(/(\d+)\/(\d+)/);
  if (!m) return { label: message };
  return { label: message.slice(0, m.index).trim() || message, done: Number(m[1]), total: Number(m[2]) };
}

export function JobsProvider({ children }: { children: React.ReactNode }) {
  const [jobs, setJobs] = React.useState<Record<JobId, JobState>>({ scan: idle(), migrate: idle(), security: idle(), caches: idle() });
  const patch = React.useCallback((id: JobId, f: (j: JobState) => JobState) => setJobs((all) => ({ ...all, [id]: f(all[id]) })), []);

  React.useEffect(() => {
    const un = listen<{ job: JobId; message: string }>("job-progress", ({ payload: { job, message } }) =>
      patch(job, (j) => {
        if (j.status !== "running") return j;
        const p = parse(message);
        const newStep = p.label !== j.stepLabel;
        return {
          ...j,
          message,
          done: p.done,
          total: p.total,
          stepLabel: p.label,
          stepStartedAt: newStep || j.stepStartedAt == null ? Date.now() : j.stepStartedAt,
        };
      }),
    );
    return () => {
      un.then((f) => f());
    };
  }, [patch]);

  const start = React.useCallback(
    async <T,>(id: JobId, run: () => Promise<T>) => {
      patch(id, (j) => ({ ...idle(), result: j.result, status: "running", message: "Starting…", startedAt: Date.now() }));
      try {
        const result = await run();
        patch(id, (j) => ({ ...j, status: "done", result, finishedAt: Date.now(), message: "" }));
        return result;
      } catch (e) {
        const msg = String(e);
        // A stopped job keeps the previous result on screen.
        patch(id, (j) => ({ ...j, status: STOPPED.test(msg) ? "stopped" : "error", error: msg, finishedAt: Date.now() }));
        return undefined;
      }
    },
    [patch],
  );

  const stop = React.useCallback(
    (id: JobId) => {
      patch(id, (j) => ({ ...j, message: "Stopping…" }));
      api.stopJob(id).catch(() => {});
    },
    [patch],
  );

  return <JobsContext.Provider value={{ jobs, start, stop }}>{children}</JobsContext.Provider>;
}

export function useJobs() {
  const c = React.useContext(JobsContext);
  if (!c) throw new Error("useJobs outside JobsProvider");
  return c;
}

export function useJob<T>(id: JobId) {
  const { jobs, start, stop } = useJobs();
  const j = jobs[id];
  return {
    ...j,
    result: j.result as T | undefined,
    running: j.status === "running",
    start: (run: () => Promise<T>) => start(id, run),
    stop: () => stop(id),
  };
}

export function fmtDuration(ms: number) {
  if (ms < 1000) return "under 1s";
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** Ticks once a second while something is running, so elapsed/ETA stay live. */
export function useNow(active: boolean) {
  const [now, setNow] = React.useState(Date.now());
  React.useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [active]);
  return now;
}

/** ETA for the current step, once there's enough of it to extrapolate. */
export function eta(j: JobState, now: number): number | null {
  if (j.done == null || !j.total || !j.stepStartedAt || j.done < 2 || j.done >= j.total) return null;
  const spent = now - j.stepStartedAt;
  if (spent < 2000) return null;
  return (spent / j.done) * (j.total - j.done);
}
