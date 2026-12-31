"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { contestClientReclaim, type ClientReclaimCompensation } from "@/lib/client-termination";
import { canContestReclaim, reclaimContestError, reclaimResultText } from "@/lib/client-reclaim-result";

/** The compensation after the seller took a Client back early: where it stands,
 * and the tenant's one chance to object to a claimed violation. */
export function ClientReclaimResult({ terminationId, value, note, buyer = false, onChanged }: {
  terminationId: string;
  value?: ClientReclaimCompensation | null;
  /** The seller's explanation, which the tenant already sees. */
  note?: string | null;
  buyer?: boolean;
  onChanged?: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  if (!value) return null;
  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await contestClientReclaim(terminationId);
      await onChanged?.();
    } catch (cause) {
      setError(reclaimContestError(cause, t));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-xs leading-5 text-slate-700" data-testid="client-reclaim-result" data-state={value.state}>
      {note ? <p className="whitespace-pre-wrap break-words">{t("clientMarket.mine.reclaimNote", { note })}</p> : null}
      <p role="status" className="font-medium text-slate-900">{reclaimResultText(value, buyer, locale, t)}</p>
      {buyer && canContestReclaim(value) ? (
        <Button size="sm" variant="outline" className="h-auto min-h-9 justify-self-start whitespace-normal py-1.5" isDisabled={busy} onPress={() => void submit()}>
          {t(busy ? "common.loading" : "clientTermination.reclaim.contest")}
        </Button>
      ) : null}
      {error ? <p role="alert" className="text-rose-800">{error}</p> : null}
    </section>
  );
}
