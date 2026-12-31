"use client";
import * as React from "react";
import { Button, Checkbox, Modal, TextArea } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { onlineMarketError, reclaimOnlineLease, type ClientReclaimEstimate, type ReclaimReason, type ReclaimRequest } from "@/lib/online-client-market";
import { priceDate, reclaimChoices } from "./price-changes";
import { reclaimCostText, reclaimEffectText } from "./seller-record";
import { cn } from "@/lib/utils";

/** `escalate`: a notice is already running; only an immediate reclaim is left. */
export type ClientReclaimTarget = {
  leaseId: string;
  name: string;
  paidThrough?: number | null;
  withdrawsPrice?: boolean;
  escalate?: boolean;
  canReclaimUnused?: boolean;
  /** Not yet opened: there is no workspace to hand over, so it ends at once. */
  starting?: boolean;
  /** When the rental would end without the seller; null while it is open-ended. */
  ownEnd?: number | null;
  /** Early reclaims now on the seller's public record. */
  reclaimed?: number;
  /** What ending the paid month early pays the tenant. */
  compensation?: ClientReclaimEstimate | null;
};

export function ClientReclaimDialog({
  target,
  onClose,
  onDone,
}: {
  target: ClientReclaimTarget | null;
  onClose: () => void;
  onDone: () => void;
}) {
  const { locale, t } = useLocaleText();
  const now = Math.floor(Date.now() / 1000);
  const choices = reclaimChoices(target?.paidThrough, now);
  type Choice = ReclaimRequest["mode"] | "unused";
  const [choice, setMode] = React.useState<Choice | null>(null);
  const selected = choice ?? (target?.canReclaimUnused ? "unused" : target?.escalate ? "immediate" : choices[0]);
  const unused = selected === "unused";
  const mode = selected === "unused" ? "immediate" : selected;
  const [reason, setReason] = React.useState<ReclaimReason>("need_machine");
  const [note, setNote] = React.useState("");
  const [deny, setDeny] = React.useState(false);
  const [unlist, setUnlist] = React.useState<boolean>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  React.useEffect(() => {
    setMode(null);
    setReason("need_machine");
    setNote("");
    setDeny(false);
    setUnlist(undefined);
    setBusy(false);
    setError("");
  }, [target?.leaseId, target?.escalate, target?.canReclaimUnused]);
  const immediate = mode === "immediate";
  const effectiveReason: ReclaimReason = unused ? "idle" : immediate ? "tenant_violation" : reason;
  const onRecord = target && !unused ? reclaimEffectText(target, mode, now, t) : "";
  const noteLength = [...note.trim()].length;
  const valid = unused ? target?.canReclaimUnused === true : choices.includes(mode) && noteLength <= 2000 && (!immediate || noteLength > 0);
  async function submit() {
    if (!target || busy || !valid) return;
    setBusy(true);
    setError("");
    try {
      await reclaimOnlineLease(target.leaseId, {
        mode,
        reason: effectiveReason,
        note: unused ? "" : note.trim(),
        denyFutureAccess: !unused && deny,
        unlistAfter: unlist ?? !unused,
      });
      onDone();
      onClose();
    } catch (cause) {
      setError(onlineMarketError(cause, t));
    } finally {
      setBusy(false);
    }
  }
  const cost = (value: Choice) => (target && value !== "unused" ? reclaimCostText(target, value, reason, now, locale, t) : "");
  const option = (value: Choice, label: string, hint: string) => (
    <label
      key={value}
      className={cn(
        "grid min-h-11 cursor-pointer content-start gap-0.5 rounded-xl border px-3 py-2.5 transition-colors duration-200 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-accent has-[:focus-visible]:ring-inset",
        selected === value
          ? value === "immediate"
            ? "border-rose-300 bg-rose-50"
            : "border-accent bg-accent/5"
          : "border-input hover:border-slate-400",
        busy && "cursor-not-allowed opacity-60",
      )}
    >
      <input
        type="radio"
        className="sr-only"
        name="client-reclaim-mode"
        value={value}
        checked={selected === value}
        disabled={busy}
        onChange={() => { setMode(value); if (unused || value === "unused") setUnlist(undefined); }}
      />
      <span className={cn("text-sm font-semibold", selected === value && (value === "immediate" ? "text-rose-700" : "text-accent"))}>{label}</span>
      <span className="text-xs leading-5 text-muted-foreground">{hint}</span>
      {cost(value) ? <span className="text-xs font-medium leading-5 text-slate-900">{cost(value)}</span> : null}
    </label>
  );
  const check = (selected: boolean, onChange: (value: boolean) => void, label: string) => (
    <Checkbox isSelected={selected} isDisabled={busy} onChange={onChange}>
      <Checkbox.Control className="border border-slate-300 bg-white shadow-none">
        <Checkbox.Indicator />
      </Checkbox.Control>
      <Checkbox.Content>
        <span className="text-sm text-foreground">{label}</span>
      </Checkbox.Content>
    </Checkbox>
  );
  return (
    <Modal.Backdrop isOpen={!!target} isDismissable={!busy} onOpenChange={(open) => !open && !busy && onClose()}>
      <Modal.Container placement="center" className="p-0 sm:p-4">
        <Modal.Dialog className="light flex h-dvh w-full max-w-none flex-col overflow-hidden rounded-none bg-card text-card-foreground sm:h-auto sm:max-h-[calc(100dvh-2rem)] sm:max-w-[30rem] sm:rounded-2xl">
          <Modal.CloseTrigger />
          <Modal.Header>
            <div className="min-w-0 pr-8">
              <Modal.Heading>{t("clientMarket.reclaim.title")}</Modal.Heading>
              <p className="mt-1 truncate text-xs text-muted-foreground" title={target?.name}>{target?.name}</p>
            </div>
          </Modal.Header>
          <Modal.Body className="grid min-h-0 flex-1 content-start gap-4 overflow-y-auto overscroll-contain text-sm">
            <fieldset className="grid gap-2" disabled={busy}>
              <legend className="mb-2 text-xs font-medium text-muted-foreground">{t("clientMarket.reclaim.mode")}</legend>
              <div className="grid min-w-0 gap-2">
                {target?.canReclaimUnused && option("unused", t("clientMarket.idle.unused"), t("clientMarket.idle.unusedHint"))}
                {!target?.escalate && target?.paidThrough && choices.includes("period_end") &&
                  option("period_end", t("clientMarket.reclaim.periodEnd"), t("clientMarket.reclaim.periodHint", { date: priceDate(target.paidThrough, locale) }))}
                {target?.escalate
                  ? null
                  : target?.starting
                    ? option("notice", t("clientMarket.reclaim.cancelOrder"), t("clientMarket.reclaim.cancelOrderHint"))
                    : option("notice", t("clientMarket.reclaim.notice"), t("clientMarket.reclaim.noticeHint"))}
                {option("immediate", t("clientMarket.reclaim.immediate"), t("clientMarket.reclaim.immediateHint"))}
              </div>
            </fieldset>
            {!immediate ? (
              <div className="grid gap-1.5">
                <span className="text-xs font-medium text-muted-foreground">{t("clientMarket.reclaim.reason")}</span>
                <CompactSelect
                  value={reason}
                  ariaLabel={t("clientMarket.reclaim.reason")}
                  disabled={busy}
                  triggerClassName="h-9 text-sm"
                  onChange={(value) => setReason(value as ReclaimReason)}
                  options={(["need_machine", "tenant_violation", "other"] as const).map((value) => ({
                    value,
                    label: t(`clientMarket.reclaim.reason.${value}`),
                  }))}
                />
              </div>
            ) : null}
            {!unused && <label className="grid gap-1.5">
              <span className="flex items-baseline justify-between gap-2 text-xs font-medium text-muted-foreground">
                {t(immediate ? "clientMarket.reclaim.noteRequired" : "clientMarket.reclaim.note")}
                <span className="tabular-nums">{noteLength}/2000</span>
              </span>
              <TextArea
                value={note}
                rows={3}
                maxLength={2000}
                disabled={busy}
                aria-invalid={immediate && noteLength === 0}
                placeholder={t("clientMarket.reclaim.notePlaceholder")}
                onChange={(event) => setNote(event.target.value)}
              />
            </label>}
            <div className="grid gap-2">
              {!unused && check(deny, setDeny, t("clientMarket.reclaim.deny"))}
              {check(unlist ?? !unused, setUnlist, t("clientMarket.reclaim.unlist"))}
            </div>
            {!unused && <div className="grid gap-1 rounded-lg bg-muted/60 px-3 py-2 text-xs leading-5 text-muted-foreground">
              <p>{mode === "period_end"
                ? t(target?.withdrawsPrice ? "clientMarket.reclaim.withdraw" : "clientMarket.reclaim.noRenew")
                : t("clientMarket.reclaim.refund")}</p>
              {onRecord ? <p className="font-medium text-slate-900" aria-live="polite">{onRecord}</p> : null}
            </div>}
            {error ? <p role="alert" className="text-destructive">{error}</p> : null}
          </Modal.Body>
          <Modal.Footer className="flex-wrap justify-between gap-2 border-t border-border pt-3">
            <Button className="min-h-11" variant="ghost" isDisabled={busy} onPress={onClose}>
              {t("common.cancel")}
            </Button>
            <Button className="min-h-11" variant={immediate ? "danger" : "primary"} isDisabled={busy || !valid} onPress={() => void submit()}>
              {busy ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : null}
              {t(mode === "period_end" ? "clientMarket.reclaim.periodEnd" : immediate ? "clientMarket.reclaim.confirmImmediate" : target?.starting ? "clientMarket.reclaim.confirmCancelOrder" : "clientMarket.reclaim.confirmNotice")}
            </Button>
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
