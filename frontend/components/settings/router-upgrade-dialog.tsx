"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { CompactSelect } from "@/components/common/compact-select";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MAX_UPGRADE_IDLE_MINUTES, SINA_GITHUB_PROXY, upgradeDownloadOptions, upgradeIdleMinutes, upgradeIdleRelaxMinutes } from "@/lib/router-upgrade";
import type { RouterUpgradeOptions, RouterUpgradeSettings } from "@/lib/types";
import { useRouterUpgradeSettings } from "./use-router-upgrade-settings";

const fieldClass = "h-9 min-w-0 rounded-lg border border-input bg-white px-2 text-sm text-foreground focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

export function RouterUpgradeDialog({ disabled, onClose, onStart }: {
  disabled: boolean;
  onClose: () => void;
  onStart: (options: RouterUpgradeOptions) => void;
}) {
  const { t } = useLocaleText();
  const id = React.useId();
  const settings = useRouterUpgradeSettings();
  const { rate, source, custom, idle } = settings.form;
  const loaded = settings.load === "ready" || settings.load === "legacy";
  const starting = React.useRef(false);
  const [submitting, setSubmitting] = React.useState(false);
  React.useEffect(() => () => { starting.current = false; }, []);
  const proxy = source === "direct" ? null : source === "custom" ? custom : SINA_GITHUB_PROXY;
  const { options: download, invalidRate, invalidProxy } = upgradeDownloadOptions(rate, proxy);
  // Routers from before the idle wait reject both the setting and the option.
  const idleSupported = settings.load === "ready" && settings.idleSupported;
  const { minutes: idleMinutes, invalid: invalidIdle } = idleSupported ? upgradeIdleMinutes(idle) : { minutes: null, invalid: false };
  const options: RouterUpgradeOptions = idleMinutes ? { ...download, idleMinutes } : download;
  const invalid = invalidRate || invalidProxy || invalidIdle;
  const summary = [
    idleMinutes && t("version.upgradeIdleSummary", { minutes: idleMinutes }),
    options.maxDownloadBytesPerSecond && `${rate.trim()} MB/s`,
    options.githubProxyBaseUrl && new URL(options.githubProxyBaseUrl).host,
  ].filter(Boolean).join(" · ");

  async function confirm() {
    if (disabled || invalid || !loaded || starting.current) return;
    starting.current = true;
    setSubmitting(true);
    if (await settings.flush() && starting.current) onStart(options);
    if (starting.current) setSubmitting(false);
    starting.current = false;
  }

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
        {idleSupported ? (
          <div className="grid gap-1">
            <label htmlFor={id + "-idle"}>{t("version.upgradeIdle")}</label>
            <input id={id + "-idle"} inputMode="numeric" className={fieldClass}
              placeholder={t("version.upgradeIdleNow")} value={idle} disabled={submitting}
              onChange={(e) => settings.edit({ idle: e.target.value })} onBlur={() => void settings.flush()}
              aria-invalid={invalidIdle} aria-describedby={id + (invalidIdle ? "-idle-error" : "-idle-hint")}
            />
            {invalidIdle ? (
              <p id={id + "-idle-error"} className="text-xs text-destructive">
                {t("version.upgradeInvalidIdle", { max: MAX_UPGRADE_IDLE_MINUTES })}
              </p>
            ) : (
              <p id={id + "-idle-hint"} className="text-xs text-muted-foreground">
                {t("version.upgradeIdleHint", { after: upgradeIdleRelaxMinutes(idleMinutes) })}
              </p>
            )}
          </div>
        ) : null}
        <div className="grid gap-1">
          <label htmlFor={id + "-rate"}>{t("version.upgradeRate")}</label>
          <input id={id + "-rate"} inputMode="decimal" className={fieldClass}
            placeholder={t("version.upgradeUnlimited")} value={rate} disabled={submitting}
            onChange={(e) => settings.edit({ rate: e.target.value })} onBlur={() => void settings.flush()}
            aria-invalid={invalidRate} aria-describedby={invalidRate ? id + "-rate-error" : undefined}
          />
          {invalidRate ? (
            <p id={id + "-rate-error"} className="text-xs text-destructive">{t("version.upgradeInvalidRate")}</p>
          ) : null}
        </div>
        <div className="grid gap-1">
          <span>{t("version.upgradeProxy")}</span>
          <CompactSelect ariaLabel={t("version.upgradeProxy")} value={source} disabled={submitting}
            className="w-full" triggerClassName="h-9 border-input"
            options={[
              { value: "direct", label: t("version.upgradeDirect") },
              { value: "sina", label: SINA_GITHUB_PROXY },
              { value: "custom", label: t("version.upgradeCustom") },
            ]}
            onChange={(source) => settings.edit({ source: source as RouterUpgradeSettings["proxy"]["mode"] }, true)}
          />
        </div>
        {source === "custom" ? (
          <div className="grid gap-1">
            <label htmlFor={id + "-proxy"}>{t("version.upgradeProxyPrefix")}</label>
            <input type="url" id={id + "-proxy"} className={fieldClass} value={custom} autoComplete="off"
              disabled={submitting} spellCheck={false} onChange={(e) => settings.edit({ custom: e.target.value })}
              onBlur={() => void settings.flush()} placeholder="https://mirror.example.com/github"
              aria-invalid={invalidProxy} aria-describedby={invalidProxy ? id + "-proxy-error" : undefined}
            />
            {invalidProxy ? (
              <p id={id + "-proxy-error"} className="text-xs text-destructive">{t("version.upgradeInvalidProxy")}</p>
            ) : null}
          </div>
        ) : null}
        <p role="status" className="text-xs text-muted-foreground">
          {t(settings.load === "legacy" ? "version.upgradeSettingsLegacy" : settings.saving
            ? "version.upgradeSettingsSaving" : "version.upgradeSettingsShared")}
        </p>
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
      busy={submitting}
      confirmDisabled={disabled || invalid || !loaded}
      extra={<div className="grid gap-2">
        {loaded ? advancedSettings : settings.load === "loading" ? <p role="status">{t("common.loading")}</p> : null}
        {settings.error ? (
          <div role="alert" className="flex flex-wrap items-center gap-2">
            <p className="min-w-0 flex-1 text-sm text-destructive [overflow-wrap:anywhere]">
              {t(settings.load === "error" ? "version.upgradeSettingsLoadError" : "version.upgradeSettingsSaveError", { error: settings.error })}
            </p>
            <Button size="sm" variant="outline" onClick={settings.retry}>{t("common.retry")}</Button>
          </div>
        ) : null}
      </div>}
      onConfirm={() => void confirm()}
      onOpenChange={(open) => {
        if (open || submitting) return;
        if (settings.saving) void settings.flush().then(saved => { if (saved) onClose(); });
        else onClose();
      }}
    />
  );
}
