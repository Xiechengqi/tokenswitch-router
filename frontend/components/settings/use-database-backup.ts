import * as React from "react";
import { ApiError, getDatabaseBackup, startDatabaseBackup } from "@/lib/api";
import type { DatabaseBackup } from "@/lib/types";
import { backupState } from "./database-backup";

export function useDatabaseBackup(admin: string | undefined, revision: number) {
  const [result, setResult] = React.useState<{ admin: string; data: DatabaseBackup }>();
  const [posting, setPosting] = React.useState(false);
  const [error, setError] = React.useState<"failed" | "unavailable">();
  const data = admin && result?.admin === admin ? result.data : undefined;
  const state = backupState(data);

  React.useEffect(() => {
    if (!admin || posting) return;
    const controller = new AbortController();
    const { signal } = controller;
    let timer: number | undefined;
    const user = admin;
    async function load(retry: boolean) {
      try {
        const next = await getDatabaseBackup(signal);
        if (signal.aborted) return;
        setResult(backupState(next).visible ? { admin: user, data: next } : undefined);
        setError(current => current === "unavailable" ? undefined : current);
        if (!backupState(next).poll) return;
      } catch (err) {
        if (signal.aborted) return;
        if (err instanceof ApiError && [403, 404, 405].includes(err.status)) {
          setResult(undefined);
          setError(undefined);
          return;
        }
        setError("unavailable");
        if (!retry) return;
      }
      timer = window.setTimeout(() => void load(true), 3000);
    }
    void load(state.poll);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, [admin, revision, posting]);

  async function start() {
    if (!admin || !data || !state.local || posting || data.running) return;
    setPosting(true);
    setError(undefined);
    try {
      await startDatabaseBackup();
    } catch (err) {
      if (!(err instanceof ApiError && err.status === 409)) {
        setError("failed");
        return;
      }
    } finally {
      setPosting(false);
    }
    setResult({ admin, data: { ...data, running: true } });
  }

  return { ...state, data, error, start, busy: posting || !!data?.running };
}
