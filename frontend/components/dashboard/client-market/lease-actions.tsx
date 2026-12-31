"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { Button } from "@heroui/react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientUpgradeControl } from "@/components/dashboard/client-upgrade-button";
import { workspaceEntry } from "@/lib/client-workspace";
import { onlineMarketError } from "@/lib/online-client-market";
import { previewClientTermination, type ClientTerminationPreviewRead } from "@/lib/client-termination";

const [EndLeaseDialog, preloadEnd] = lazyModule(
  async () => (await import("./end-lease-dialog")).EndLeaseDialog,
  { regions: ["market", "client-market"] },
);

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
  const { t } = useLocaleText();
  const [ending, setEnding] = React.useState(false);
  const [preview, setPreview] = React.useState<ClientTerminationPreviewRead | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [message, setMessage] = React.useState("");
  const [error, setError] = React.useState("");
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
          {...preloadOnIntent(preloadEnd)}
          onPress={() => {
            reset();
            setEnding(true);
          }}
        >
          {t(endOld ? "workspace.move.end" : "online.end")}
        </Button>
      )}
      {!ending && status}
      {ending && <EndLeaseDialog id={id} interrupted={interrupted} moved={moved} busy={busy} run={run}
        status={status} preview={preview} setPreview={setPreview} onClose={() => setEnding(false)}
        onEnded={() => { setEnding(false); reset(); onChanged(); }} />}
    </div>
  );
}
