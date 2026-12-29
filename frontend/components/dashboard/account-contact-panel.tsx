"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Loader2, Plus, Save, Trash2 } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { CompactSelect } from "@/components/common/compact-select";
import { AccountInlineLoading, AccountSectionError } from "@/components/dashboard/account-section";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getAccountContacts, updateAccountProviderContacts } from "@/lib/api";
import { validContacts } from "@/lib/seller-contact";
import type { ProviderContact, ProviderContactChannel } from "@/lib/types";

const CHANNELS: ProviderContactChannel[] = ["wechat", "telegram", "custom"];

export function AccountContactPanel() {
  const { t } = useLocaleText();
  const { session, loading: authLoading } = useAuth();
  const actor = session?.authenticated
    ? session.user?.id || session.user?.email || "authenticated"
    : "anonymous";
  const [snapshot, setSnapshot] = React.useState<{
    actor: string;
    contacts: ProviderContact[];
    saved: string;
  } | null>(null);
  const [loading, setLoading] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<"account.contact.loadFailed" | "account.contact.saveFailed" | null>(null);
  const fieldId = React.useId();
  const [attempt, setAttempt] = React.useState(0);

  React.useEffect(() => {
    if (!session?.authenticated) return;
    let active = true;
    setSnapshot(null);
    setLoading(true);
    setError(null);
    void getAccountContacts().then((profile) => {
      if (active) setSnapshot({
        actor,
        contacts: profile.contacts || [],
        saved: JSON.stringify(profile.contacts || []),
      });
    }).catch(() => {
      if (active) setError("account.contact.loadFailed");
    }).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [actor, attempt, session?.authenticated]);

  if (authLoading || loading || (session?.authenticated && (!snapshot || snapshot.actor !== actor) && !error)) return <AccountInlineLoading />;
  if (!session?.authenticated) return null;
  if (!snapshot || snapshot.actor !== actor) return <AccountSectionError message={t(error ?? "common.loading")} onRetry={() => setAttempt((value) => value + 1)} />;

  const contacts = snapshot.contacts;
  const canSave = !saving && validContacts(contacts) && JSON.stringify(contacts) !== snapshot.saved;
  const update = (next: ProviderContact[]) => setSnapshot((current) => current?.actor === actor
    ? { ...current, contacts: next } : current);
  const save = async () => {
    if (!canSave) return;
    setSaving(true);
    setError(null);
    try {
      const profile = await updateAccountProviderContacts(contacts);
      setSnapshot({ actor, contacts: profile.contacts || [], saved: JSON.stringify(profile.contacts || []) });
    } catch {
      setError("account.contact.saveFailed");
    } finally {
      setSaving(false);
    }
  };

  return <section className="grid min-w-0 gap-5 rounded-xl border border-slate-300 bg-card p-5 [&_.button]:!outline-offset-[-2px]">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="min-w-0 flex-1 basis-64">
        <h3 className="text-base font-semibold">{t("account.contact.title")}</h3>
        <p className="mt-1 text-sm text-muted-foreground">{t("account.contact.hint")}</p>
      </div>
      <Button variant="primary" className="h-9" isDisabled={!canSave} onPress={() => void save()}>
        {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : <Save className="h-4 w-4" />}{t("common.save")}
      </Button>
    </div>
    {error ? <AccountSectionError message={t(error)} /> : null}
    {contacts.map((contact, index) => {
      const empty = !contact.handle.trim();
      const errorId = `${fieldId}-error-${index}`;
      return (
        <div key={index} className="grid min-w-0 grid-cols-[minmax(0,1fr)_2.25rem] gap-2 sm:grid-cols-[10rem_minmax(0,1fr)_2.25rem]">
          <div className="col-span-2 grid content-start gap-1 text-sm sm:col-span-1">
            <span>{t("account.contact.channel")}</span>
            <CompactSelect ariaLabel={t("account.contact.channel")} className="w-full" triggerClassName="h-9 border-input"
              disabled={saving} value={contact.channel}
              onChange={value => update(contacts.map((item, i) => i === index ? { ...item, channel: value as ProviderContactChannel } : item))}
              options={CHANNELS.map(value => ({ value, label: t(`account.contact.channel.${value}`) }))} />
          </div>
          <label className="grid min-w-0 gap-1 text-sm">
            <span>{t("account.contact.handle")}</span>
            <input className="h-9 min-w-0 rounded-lg border border-input bg-white px-3 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              disabled={saving} value={contact.handle} placeholder={t("account.contact.handlePlaceholder")}
              aria-invalid={empty} aria-describedby={empty ? errorId : undefined}
              onChange={event => update(contacts.map((item, i) => i === index ? { ...item, handle: event.target.value } : item))} />
          </label>
          <Button isIconOnly variant="ghost" className="h-9 w-9 min-w-9 self-end" isDisabled={saving}
            aria-label={t("account.contact.remove")} onPress={() => update(contacts.filter((_, i) => i !== index))}>
            <Trash2 className="h-4 w-4" />
          </Button>
          {empty && <p id={errorId} className="col-span-2 text-xs text-rose-700 sm:col-start-2">{t("account.contact.required")}</p>}
        </div>
      );
    })}
    {!contacts.length ? <p className="text-sm text-muted-foreground">{t("account.contact.emptyEditor")}</p> : null}
    <Button variant="outline" className="h-9 justify-self-start !border-slate-300" isDisabled={saving || contacts.length >= 10}
      onPress={() => update([...contacts, { channel: "wechat", handle: "" }])}>
      <Plus className="h-4 w-4" />{t("account.contact.add")}
    </Button>
  </section>;
}
