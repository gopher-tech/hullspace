// In-app updates, as Rust reports them. Checking, downloading, verifying and installing all happen in Rust
// (src-tauri/src/updates.rs); the page only shows the state and sends clicks. There is no updater plugin in
// the page and no updater permission in its capabilities.
import * as React from "react";
import { api, listen, type BusyStatus, type UpdateStatus } from "@/lib/api";

/** How long "Up to date" / "Couldn't check: …" stays after a manual check. */
const NOTE_MS = 5000;

export function useUpdates() {
  const [status, setStatus] = React.useState<UpdateStatus | null>(null);
  const [busy, setBusy] = React.useState<BusyStatus | null>(null);
  const [note, setNote] = React.useState<string | null>(null);
  const [checking, setChecking] = React.useState(false);
  const [restartError, setRestartError] = React.useState<string | null>(null);

  React.useEffect(() => {
    api.updateStatus().then(setStatus).catch(() => {});
    api.busyStatus().then(setBusy).catch(() => {});
    const a = listen<UpdateStatus>("update-state", ({ payload }) => setStatus(payload));
    const b = listen<BusyStatus>("busy-changed", ({ payload }) => setBusy(payload));
    return () => {
      a.then((f) => f());
      b.then((f) => f());
    };
  }, []);

  React.useEffect(() => {
    if (!note) return;
    const t = setTimeout(() => setNote(null), NOTE_MS);
    return () => clearTimeout(t);
  }, [note]);

  const check = React.useCallback(async () => {
    setChecking(true);
    setNote(null);
    try {
      const s = await api.updateCheck();
      setStatus(s);
      const p = s.phase;
      if (p.phase === "up_to_date") setNote("Up to date");
      else if (p.phase === "error") setNote(`Couldn't check: ${p.msg}`);
    } catch (e) {
      setNote(`Couldn't check: ${e}`);
    } finally {
      setChecking(false);
    }
  }, []);

  const restart = React.useCallback(async () => {
    setRestartError(null);
    try {
      await api.updateRestart();
    } catch (e) {
      setRestartError(String(e));
    }
  }, []);

  const setAuto = React.useCallback((on: boolean) => {
    api.updateSetAuto(on).then(setStatus).catch(() => {});
  }, []);

  return { status, busy, note, checking, check, restart, restartError, setAuto };
}
