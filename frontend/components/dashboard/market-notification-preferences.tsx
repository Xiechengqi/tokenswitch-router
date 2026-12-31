"use client";

import * as React from "react";
import { ChevronRight, Lock } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import { getMarketNotificationPreferences, type MarketNotificationPreference as Preference } from "@/lib/market-wallet-api";
import { groupPreferences, groupState, savePreferences } from "@/lib/notification-preferences";
import { notificationTypeKey } from "@/lib/user-notifications";
import { cn } from "@/lib/utils";

type PreferenceActions = {
  t: ReturnType<typeof useLocaleText>["t"];
  savingKind: string | null;
  toggle: (items: Preference[]) => void;
};

export function MarketNotificationPreferences() {
  const { t } = useLocaleText();
  const [items, setItems] = React.useState<Preference[] | null>(null);
  const [savingKind, setSavingKind] = React.useState<string | null>(null);
  const [error, setError] = React.useState("");
  const [status, setStatus] = React.useState("");

  React.useEffect(() => {
    let active = true;
    getMarketNotificationPreferences()
      .then((next) => { if (active) setItems(next); })
      .catch((cause) => { if (active) setError(cause instanceof Error ? cause.message : String(cause)); });
    return () => { active = false; };
  }, []);

  const toggle = async (selection: Preference[]) => {
    if (!items || savingKind || !selection.length) return;
    setSavingKind(selection[0].eventKind);
    setError("");
    setStatus("");
    try {
      await savePreferences(items, selection, setItems);
      setStatus(t("marketNotifications.preferenceSaved"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSavingKind(null);
    }
  };

  return <MarketNotificationPreferencePanel items={items} savingKind={savingKind} toggle={toggle} t={t} error={error} status={status} />;
}

export function MarketNotificationPreferencePanel({ items, error, status, ...actions }: PreferenceActions & {
  items: Preference[] | null;
  error: string;
  status: string;
}) {
  const { t } = actions;
  const { groups, always } = groupPreferences(items ?? []);
  return (
    <section className="grid gap-3 rounded-xl border border-border bg-card p-4 sm:p-5" aria-labelledby="market-notification-prefs-title">
      <div className="grid gap-1">
        <h3 id="market-notification-prefs-title" className="text-sm font-semibold text-foreground">{t("marketNotifications.preferencesTitle")}</h3>
        <p className="text-xs leading-5 text-slate-600">{t("marketNotifications.preferencesHint")}</p>
      </div>
      {error ? <p role="alert" className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-sm text-red-700">{error}</p> : null}
      <p className="sr-only" aria-live="polite">{status}</p>
      {!items && !error ? <p className="text-sm text-muted-foreground">{t("common.loading")}</p> : null}
      {items ? (
        <div className="min-w-0 divide-y divide-border">
          {groups.map((group) => <PreferenceGroup key={group.id} {...group} {...actions} />)}
          {always.length ? <PreferenceGroup id="always" items={always} {...actions} /> : null}
        </div>
      ) : null}
    </section>
  );
}

function PreferenceGroup({ id, bell, mixed, locked = [], items, savingKind, toggle, t }: PreferenceActions & {
  id: string;
  bell?: boolean;
  mixed?: boolean;
  locked?: Preference[];
  items: Preference[];
}) {
  const [open, setOpen] = React.useState(false);
  const panelId = `market-notification-group-${id}`;
  const always = id === "always";
  const name = always ? t("marketNotifications.mandatory") : t(`marketNotifications.group.${id}` as MessageKey);
  const description = always || id === "other" ? "" : t(`marketNotifications.group.${id}.description` as MessageKey);
  const { enabled, off } = groupState(items);
  return (
    <div>
      <div className="flex items-center gap-2">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={panelId}
          onClick={() => setOpen(!open)}
          className="flex min-h-11 min-w-0 flex-1 items-start gap-1.5 rounded-lg px-1 py-2.5 text-left hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          <ChevronRight aria-hidden="true" className={cn("mt-0.5 size-4 shrink-0 text-slate-500 transition-transform motion-reduce:transition-none", open && "rotate-90")} />
          <span className="grid min-w-0 gap-0.5">
            <span className="text-sm font-semibold">
              {name}{always ? <span className="ml-1.5 tabular-nums text-slate-500">{items.length}</span> : null}
            </span>
            {description ? (
              <span className="text-xs leading-5 text-slate-600">
                {mixed ? t("marketNotifications.outageBell", { description })
                  : bell === false ? t("marketNotifications.bellOff", { description }) : description}
              </span>
            ) : null}
            {!always && enabled && off > 0 ? (
              <span className="text-xs tabular-nums text-slate-600">{t("marketNotifications.groupOff", { off, total: items.length })}</span>
            ) : null}
          </span>
        </button>
        {!always ? <PreferenceSwitch name={name} enabled={enabled} saving={savingKind !== null} toggle={() => toggle(items)} /> : null}
      </div>
      <div id={panelId} hidden={!open} className="pb-2 pl-5">
        {id === "outage" ? <p className="text-xs leading-5 text-slate-600">{t("marketNotifications.outageNote")}</p> : null}
        {always ? <p id="market-notification-mandatory-note" className="text-xs leading-5 text-slate-600">{t("marketNotifications.mandatoryNote")}</p> : null}
        <ul className="divide-y divide-border">
          <MarketNotificationPreferenceRows items={[...items, ...locked]} savingKind={savingKind} toggle={(item) => toggle([item])} t={t} />
        </ul>
      </div>
    </div>
  );
}

/** Never `disabled` while saving: that would drop keyboard focus. The caller ignores the change. */
function PreferenceSwitch({ id, name, enabled, saving, toggle }: {
  id?: string;
  name?: string;
  enabled: boolean;
  saving: boolean;
  toggle: () => void;
}) {
  return (
    <span className="relative inline-flex size-11 shrink-0 items-center justify-center rounded-lg has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring">
      <input
        id={id}
        type="checkbox"
        role="switch"
        aria-label={name}
        aria-checked={enabled}
        checked={enabled}
        aria-disabled={saving || undefined}
        onChange={toggle}
        className="peer absolute inset-0 z-10 size-full cursor-pointer opacity-0 aria-disabled:cursor-wait"
      />
      <span aria-hidden="true" className="pointer-events-none relative h-6 w-10 rounded-full bg-slate-300 transition-colors duration-200 peer-checked:bg-gradient-to-r peer-checked:from-[#0052FF] peer-checked:to-[#4D7CFF] motion-reduce:transition-none" />
      <span aria-hidden="true" className="pointer-events-none absolute left-[0.4375rem] size-5 rounded-full bg-white shadow-sm transition-transform duration-200 peer-checked:translate-x-4 motion-reduce:transition-none" />
    </span>
  );
}

export function MarketNotificationPreferenceRows({ items, savingKind, toggle, t }: {
  items: Preference[];
  savingKind: string | null;
  toggle: (item: Preference) => void;
  t: ReturnType<typeof useLocaleText>["t"];
}) {
  return items.map((item) => {
    // Free Share notices follow the subscriptions group switch only.
    if (item.eventKind === "share_free_ended" || item.eventKind === "share_free_listed") return null;
    const id = `market-notification-pref-${item.eventKind}`;
    const label = item.eventKind === "topup_refunded" ? "marketWallet.paymentReturned" : notificationTypeKey(item.eventKind);
    return (
      <li key={item.eventKind} className="flex min-h-11 items-center justify-between gap-3 py-1.5">
        {item.inAppOnly ? (
          <span className="min-w-0 text-sm text-foreground">{t(label)}</span>
        ) : (
          <label htmlFor={id} className={cn("min-w-0 text-sm", item.mandatory ? "text-muted-foreground" : "flex min-h-11 cursor-pointer items-center text-foreground")}>
            {t(label)}
          </label>
        )}
        {item.inAppOnly ? (
          <span className="shrink-0 text-xs text-muted-foreground">{t("marketNotifications.inAppOnly")}</span>
        ) : item.mandatory ? (
          <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
            <Lock className="size-3.5" aria-hidden="true" />{t("marketNotifications.required")}
            <input id={id} type="checkbox" checked readOnly disabled className="sr-only" aria-describedby="market-notification-mandatory-note" />
          </span>
        ) : (
          <PreferenceSwitch id={id} enabled={item.enabled} saving={savingKind !== null} toggle={() => toggle(item)} />
        )}
      </li>
    );
  });
}
