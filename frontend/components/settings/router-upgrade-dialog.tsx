"use client";

import * as React from "react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { SINA_GITHUB_PROXY, upgradeDownloadOptions, type DownloadRateUnit } from "@/lib/router-upgrade";
import type { RouterUpgradeOptions } from "@/lib/types";

const fieldClass = "h-9 min-w-0 rounded-lg border border-input bg-white px-2 text-sm text-foreground focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

export function RouterUpgradeDialog({ disabled, onClose, onStart }: {
  disabled: boolean;
  onClose: () => void;
  onStart: (options: RouterUpgradeOptions) => void;
}) {
  const { t } = useLocaleText();
  const id = React.useId();
  const [rate, setRate] = React.useState("");
  const [unit, setUnit] = React.useState<DownloadRateUnit>("KiB/s");
  const [source, setSource] = React.useState("direct");
  const [custom, setCustom] = React.useState("");
  const proxy = source === "direct" ? null : source === "custom" ? custom : SINA_GITHUB_PROXY;
  const { options, invalidRate, invalidProxy } = upgradeDownloadOptions(rate, unit, proxy);
  const invalid = invalidRate || invalidProxy;
  const summary = [
    options.maxDownloadBytesPerSecond && `${rate.trim()} ${unit}`,
    options.githubProxyBaseUrl && new URL(options.githubProxyBaseUrl).host,
  ].filter(Boolean).join(" · ");

  const advancedSettings = (
    <details className="group min-w-0 rounded-lg border border-input">
      <summary className="cursor-pointer rounded-lg px-3 py-2 font-medium focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring">
        {t("version.upgradeAdvanced")}
        {invalid || summary ? (
          <span className="ms-2 break-all text-xs font-normal text-muted-foreground group-open:hidden">
            {invalid ? t("version.upgradeCheckFields") : summary}
          </span>
        ) : null}
      </summary>
      <div className="grid gap-3 px-3 pb-3">
        <div className="grid gap-1">
          <label htmlFor={id + "-rate"}>{t("version.upgradeRate")}</label>
          <div className="flex gap-2">
            <input id={id + "-rate"} inputMode="numeric" className={fieldClass + " w-0 flex-1"}
              placeholder={t("version.upgradeUnlimited")} value={rate} onChange={(e) => setRate(e.target.value)}
              aria-invalid={invalidRate} aria-describedby={invalidRate ? id + "-rate-error" : undefined}
            />
            <select className={fieldClass} aria-label={t("version.upgradeRateUnit")} value={unit}
              onChange={(e) => setUnit(e.target.value as DownloadRateUnit)}
            >
              <option>KiB/s</option>
              <option>MiB/s</option>
            </select>
          </div>
          {invalidRate ? (
            <p id={id + "-rate-error"} className="text-xs text-destructive">{t("version.upgradeInvalidRate")}</p>
          ) : null}
        </div>
        <div className="grid gap-1">
          <label htmlFor={id + "-source"}>{t("version.upgradeProxy")}</label>
          <select id={id + "-source"} value={source} onChange={(e) => setSource(e.target.value)} className={fieldClass}>
            <option value="direct">{t("version.upgradeDirect")}</option>
            <option value="sina">{SINA_GITHUB_PROXY}</option>
            <option value="custom">{t("version.upgradeCustom")}</option>
          </select>
        </div>
        {source === "custom" ? (
          <div className="grid gap-1">
            <label htmlFor={id + "-proxy"}>{t("version.upgradeProxyPrefix")}</label>
            <input type="url" id={id + "-proxy"} className={fieldClass} value={custom} autoComplete="off"
              spellCheck={false} onChange={(e) => setCustom(e.target.value)} placeholder="https://mirror.example.com/github"
              aria-invalid={invalidProxy} aria-describedby={invalidProxy ? id + "-proxy-error" : undefined}
            />
            {invalidProxy ? (
              <p id={id + "-proxy-error"} className="text-xs text-destructive">{t("version.upgradeInvalidProxy")}</p>
            ) : null}
          </div>
        ) : null}
      </div>
    </details>
  );

  return (
    <ConfirmAlertDialog
      open
      title={t("common.upgrade")}
      description={t("version.confirmUpgrade")}
      confirmLabel={t("common.upgrade")}
      cancelLabel={t("common.cancel")}
      confirmDisabled={disabled || invalid}
      extra={advancedSettings}
      onConfirm={() => { if (!disabled && !invalid) onStart(options); }}
      onOpenChange={(open) => { if (!open) onClose(); }}
    />
  );
}
