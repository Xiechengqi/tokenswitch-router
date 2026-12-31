"use client";
import { leaseChangeText } from "./host-utils";
import { workspaceEntry } from "@/lib/client-workspace";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { outageDuration } from "@/lib/client-checkout";
import { Alert, Button, Modal, TextArea } from "@heroui/react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientUpgradeControl } from "@/components/dashboard/client-upgrade-button";
import { ApiError } from "@/lib/api";
import { onlineMarketError, onlineRequest } from "@/lib/online-client-market";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import {
  previewClientTermination,
  terminationExplanationValid,
  terminationPreviewExpired,
  type ClientTerminationPreviewRead,
  type ClientTerminationRequest,
} from "@/lib/client-termination";

export function LeaseActions({
  id,
  active,
  upgradeTarget,
  canEnd,
  interrupted,
  showConsole = true,
  moved, endOld,
  onChanged,
}: {
  id: string;
  active: boolean;
  upgradeTarget?: string;
  canEnd: boolean;
  interrupted: boolean;
  /** Off where the caller already shows a prominent console button. */
  showConsole?: boolean;
  moved?: boolean;
  endOld?: boolean;
  onChanged: () => void;
}) {
  const { t, locale } = useLocaleText();
  const [ending, setEnding] = React.useState(false);
  const [preview, setPreview] = React.useState<ClientTerminationPreviewRead | null>(null);
  const [reason, setReason] = React.useState<ClientTerminationRequest["reason"]>("voluntary");
  const [claim, setClaim] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [message, setMessage] = React.useState("");
  const [error, setError] = React.useState("");
  const { shareImpact, outage, outageWaiver, priceWaiver, changeWaiver, reclaiming, reclaimPayUnits, reclaimViolation } = preview?.preview ?? {};
  const waived = outageWaiver || priceWaiver || !!changeWaiver;
  const asksReason = !waived && !reclaiming;
  const offline = preview ? outage?.startedAt != null : interrupted;
  const query = useSearchParams();
  const linked = showConsole && canEnd && query.get("recordId") === `lease:${id}` && query.get("leaseAction") === "end";
  const opened = React.useRef(false);
  // A notification opens the preview. Only a user gesture can confirm it.
  React.useEffect(() => {
    if (!linked) { opened.current = false; return; }
    if (opened.current) return;
    opened.current = true;
    setEnding(true);
    void run(async () => setPreview(await previewClientTermination(id)));
  }, [linked, id]);
  const openHref = workspaceEntry(id);
  const reset = () => {
    setError("");
    setMessage("");
    setPreview(null);
    setClaim("");
    setReason("voluntary");
  };
  async function run(fn: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    setMessage("");
    try {
      await fn();
    } catch (e) {
      setError(onlineMarketError(e, t));
    } finally {
      setBusy(false);
    }
  }
  const status = (
    <>
      {busy && <span role="status">{t("common.loading")}</span>}
      {message && <span role="status">{message}</span>}
      {error && (
        <span role="alert" className="text-danger">
          {error}
        </span>
      )}
    </>
  );
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      {active && showConsole && (
        <>
          <a
            className="inline-flex h-9 items-center rounded font-medium text-accent underline"
            href={openHref}
            target="_blank"
            rel="noopener noreferrer"
          >
            {t("online.console")}
          </a>
          <Button
            size="sm"
            variant="ghost"
            onPress={() =>
              void run(async () => {
                await navigator.clipboard.writeText(new URL(openHref, location.origin).href);
                setMessage(t("common.copySuccess"));
              })
            }
          >
            {t("workspace.copy")}
          </Button>
        </>
      )}
      {active && !interrupted && upgradeTarget && <ClientUpgradeControl installationId={id} leased upgradeTarget={upgradeTarget} canInspect available />}
      {canEnd && (
        <Button
          size="sm"
          variant="outline"
          className="h-9"
          isDisabled={busy}
          onPress={() => {
            reset();
            setEnding(true);
          }}
        >
          {t(endOld ? "workspace.move.end" : "online.end")}
        </Button>
      )}
      {!ending && status}
      <Modal.Backdrop
        isOpen={ending}
        isDismissable={!busy}
        onOpenChange={(v) => {
          if (!busy) setEnding(v);
        }}
      >
        <Modal.Container placement="center">
          <Modal.Dialog className="w-[min(460px,calc(100vw-2rem))]">
            <Modal.CloseTrigger isDisabled={busy} />
            <Modal.Header className="pr-12">
              <Modal.Heading>{t("online.end")}</Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid gap-3">
              <p>{t(moved ? "workspace.move.endNotice" : offline ? "clientMarket.outage.endNotice" : "online.endNotice")}</p>
              {preview && (
                <>
                  {!reclaiming && <div className="grid min-w-0 gap-1">
                    <p>{t("clientTermination.compensation")} · {formatWalletUnits(preview.preview.compensationUnits, "$", locale)}</p>
                    {waived ? (
                      <p className="text-xs font-medium text-emerald-800">
                        {priceWaiver ? t("clientMarket.endReason.client_price_increase") : leaseChangeText(changeWaiver, locale, t, "preview", outageWaiver) || t("clientMarket.endReason.client_outage")}
                      </p>
                    ) : outage?.startedAt != null && preview.preview.compensationUnits !== "0" ? (
                      <p className="text-xs text-amber-800">{t("clientMarket.outage.waitExit", {
                        duration: outageDuration(outage.waitSeconds, locale, true),
                      })}</p>
                    ) : null}
                  </div>}
                  <p>
                    {t("clientTermination.return")} ·{" "}
                    {formatWalletUnits(preview.preview.returnUnits, "$", locale)}
                  </p>
                  {reclaimViolation ? <p>{t("clientMarket.mine.reclaimViolation")}</p>
                    : reclaimPayUnits && reclaimPayUnits !== "0" ? <p>{t("clientMarket.mine.reclaimPay", { amount: formatWalletUnits(reclaimPayUnits, "$", locale) })}</p> : null}
                  {shareImpact && (shareImpact.listedShares > 0 || shareImpact.openSeatRentals > 0) ? (
                    <Alert status="warning">
                      <div className="grid w-full min-w-0 gap-1">
                        <p className="font-medium">{t("clientTermination.shareImpact")}</p>
                        <dl className="grid gap-1 text-xs tabular-nums">
                          {shareImpact.listedShares > 0 ? (
                            <div className="flex justify-between gap-3">
                              <dt>{t("clientTermination.shareImpactListings")}</dt>
                              <dd>{shareImpact.listedShares.toLocaleString(locale)}</dd>
                            </div>
                          ) : null}
                          {shareImpact.openSeatRentals > 0 ? (
                            <div className="flex justify-between gap-3">
                              <dt>{t("clientTermination.shareImpactRentals")}</dt>
                              <dd>{shareImpact.openSeatRentals.toLocaleString(locale)}</dd>
                            </div>
                          ) : null}
                        </dl>
                      </div>
                    </Alert>
                  ) : null}
                  {asksReason && <div className="grid gap-1.5">
                    <span className="text-xs font-medium text-muted-foreground">{t("clientTermination.reason")}</span>
                    <CompactSelect
                      value={reason}
                      ariaLabel={t("clientTermination.reason")}
                      disabled={busy}
                      triggerClassName="min-h-11 text-sm"
                      onChange={(value) => setReason(value as typeof reason)}
                      options={[
                        { value: "voluntary", label: t("clientTermination.voluntary") },
                        { value: "provider_issue", label: t("clientTermination.providerIssue") },
                        { value: "platform_issue", label: t("clientTermination.platformIssue") },
                      ]}
                    />
                  </div>}
                  {asksReason && reason !== "voluntary" && (
                    <label className="grid gap-1.5">
                      <span className="text-xs font-medium text-muted-foreground">{t("clientTermination.claim")}</span>
                      <TextArea
                        value={claim}
                        rows={3}
                        disabled={busy}
                        onChange={(e) => setClaim(e.target.value)}
                        maxLength={2000}
                      />
                    </label>
                  )}
                </>
              )}
              {status}
            </Modal.Body>
            <Modal.Footer>
              <Button variant="ghost" className="min-h-11" isDisabled={busy} onPress={() => setEnding(false)}>
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                className="min-h-11"
                isDisabled={busy || (asksReason && reason !== "voluntary" && !terminationExplanationValid(claim))}
                onPress={() =>
                  void run(async () => {
                    if (!preview || terminationPreviewExpired(preview)) {
                      setPreview(await previewClientTermination(id));
                      return;
                    }
                    try {
                      await onlineRequest("leases/" + encodeURIComponent(id) + "/end", "POST", {
                        previewId: preview.preview.previewId,
                        reason: waived ? "voluntary" : reason,
                        claim: waived || reason === "voluntary" ? "" : claim,
                      });
                    } catch (e) {
                      if (e instanceof ApiError && e.status === 409)
                        setPreview(await previewClientTermination(id));
                      throw e;
                    }
                    setEnding(false);
                    reset();
                    onChanged();
                  })
                }
              >
                {t(preview ? "online.end" : "online.previewExit")}
              </Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </div>
  );
}
