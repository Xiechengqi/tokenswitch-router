"use client";

import { Alert, Button, toast } from "@heroui/react";
import { CircleCheck, CircleX, Clock3, Copy, RefreshCw } from "lucide-react";
import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { parseJson } from "@/lib/api";
import { authFetch } from "@/lib/auth";
import type { MessageKey } from "@/lib/i18n";
import type { SessionStatus } from "@/lib/types";
import { bindVisibleInterval } from "@/lib/visible-interval";

type Status = "passed" | "failed" | "pending";
type Translate = ReturnType<typeof useLocaleText>["t"];
export type Setup = {
  enabled: true;
  checking: boolean;
  initializing: boolean;
  domain: string;
  web: Status;
  api: Status;
  share: Status;
  ssh: "passed" | "pending" | "invalid" | "unreachable" | "not_ssh" | "closed" | "timeout";
  sshHost: string | null;
  sshPort: number | null;
  mail: "passed" | "pending" | "not_sent" | "unconfigured" | "credentials" | "domain" | "quota" | "unreachable" | "rejected";
  client: boolean;
};
type Reply = Setup | { enabled: false };

function status(value: string): Status {
  if (value === "not_sent") return "pending";
  return value === "passed" || value === "pending" ? value : "failed";
}

export function setupState(data: Setup) {
  const { web, api, share } = data;
  const group = api === "failed" || share === "failed" ? "failed"
    : api === "passed" && share === "passed" ? "passed" : "pending";
  const ssh = status(data.ssh);
  const mail = status(data.mail);
  const client = data.client ? "passed" : "failed";
  // Keep the two addresses distinct so a new failure in the same row is visible.
  const items: Record<string, Status> = { web, api, share, ssh, mail, client };
  const failed = Object.keys(items).filter(key => items[key] === "failed");
  return { group, ssh, mail, client, failed, items } as const;
}

export function showSetup(data: Reply, home: boolean, dismissed: string[] | null) {
  if (!data.enabled || !home) return data.enabled;
  const { failed, items } = setupState(data);
  // Don't briefly show a healthy site's card while its first samples are pending.
  if (Object.values(items).every(item => item === "passed")) return false;
  if (data.initializing && !failed.length && data.mail !== "not_sent") return false;
  return !dismissed || failed.some(item => !dismissed.includes(item));
}

const icons = {
  passed: [CircleCheck, "text-emerald-700"],
  failed: [CircleX, "text-rose-700"],
  pending: [Clock3, "text-slate-600"],
} as const;

function Row({ title, state, t, children }: {
  title: string; state: Status; t: Translate; children?: React.ReactNode;
}) {
  const [Icon, color] = icons[state];
  return (
    <li className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 py-2 sm:grid-cols-[11rem_minmax(0,1fr)_auto]">
      <h3 className="text-sm font-medium text-slate-900">{title}</h3>
      <span className={`flex items-center gap-1.5 text-xs font-medium sm:col-start-3 ${color}`}>
        <Icon className="size-4" aria-hidden />{t(`home.setup.${state}`)}
      </span>
      <div className="col-span-2 grid min-w-0 gap-1 text-sm leading-5 text-slate-600 sm:col-span-1 sm:col-start-2 sm:row-start-1">
        {children}
      </div>
    </li>
  );
}

function Address({ value, t }: { value: string; t: Translate }) {
  async function copy() {
    try {
      await navigator.clipboard.writeText(value);
      toast.success(t("common.copySuccess"));
    } catch {
      toast.danger(t("common.copyFailed"));
    }
  }
  return (
    <span className="inline-flex min-w-0 max-w-full items-center gap-1">
      <code className="min-w-0 select-all break-all text-xs text-slate-800">{value}</code>
      <Button isIconOnly size="sm" variant="ghost" className="h-9 w-9 min-w-9 shrink-0 focus-visible:outline-offset-[-2px]"
        aria-label={`${t("common.copy")} ${value}`} onPress={copy}><Copy className="size-4" aria-hidden /></Button>
    </span>
  );
}

const mailText: Record<Setup["mail"], MessageKey> = {
  passed: "home.setup.mailOk", pending: "home.setup.pending", not_sent: "home.setup.notSent",
  unconfigured: "home.setup.unconfigured", credentials: "home.setup.credentials", domain: "home.setup.domain",
  quota: "home.setup.quota", unreachable: "home.setup.mailUnavailable", rejected: "home.setup.rejected",
};
const link = "inline-flex min-h-9 w-fit items-center rounded-md font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-offset-[-2px]";

export function SetupCard({ data, t, busy, onRefresh, onDismiss }: {
  data: Setup; t: Translate; busy: boolean; onRefresh: () => void; onDismiss?: () => void;
}) {
  const { group, ssh, mail, client } = setupState(data);
  const { sshHost: host, sshPort: port } = data;
  const domain = data.domain.replace(/:\d+$/, "");
  const failed = [data.api === "failed" && `api.${domain}`, data.share === "failed" && `*.${domain}`].filter(Boolean);
  return (
    <section aria-labelledby="setup-heading" className="min-w-0 rounded-xl border border-slate-200 bg-white px-3 py-2 shadow-sm [overflow-wrap:anywhere]">
      <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-slate-200 pb-2">
        <h2 id="setup-heading" className="mr-auto text-xs font-semibold uppercase tracking-wide text-slate-500">{t("home.setup.title")}</h2>
        <Button variant="outline" size="sm" className="h-9" isDisabled={busy} onPress={onRefresh}>
          <RefreshCw className="size-4" aria-hidden />{t(busy ? "home.setup.checking" : "home.setup.refresh")}
        </Button>
        {onDismiss && <Button variant="ghost" size="sm" className="h-9" onPress={onDismiss}>{t("home.setup.dismiss")}</Button>}
      </div>
      <ol className="divide-y divide-slate-200">
        <Row title={t("home.setup.web")} state={data.web} t={t}>
          <Address value={`https://${data.domain}/v1/healthz`} t={t} />
          {data.web === "failed" && <p>{t("home.setup.webHelp")}</p>}
        </Row>
        <Row title={t("home.setup.group")} state={group} t={t}>
          <div className="flex min-w-0 flex-wrap gap-x-3">
            <Address value={`api.${domain}`} t={t} /><Address value={`*.${domain}`} t={t} />
          </div>
          {failed.length > 0 && <>
            <p className="font-medium text-rose-700">{t("home.setup.unavailable", { address: failed.join(", ") })}</p>
            <p>{t("home.setup.dns", { domain })}</p>
          </>}
        </Row>
        <Row title={t("home.setup.ssh")} state={ssh} t={t}>
          {host && port && <Address value={`${host.includes(":") ? `[${host}]` : host}:${port}`} t={t} />}
          {data.ssh === "unreachable" && host && port ? <>
            <p>{t("home.setup.unreachable", { port })}</p>
            <p>{t("home.setup.external")}</p>
            <Address value={`nc -vz ${host} ${port}`} t={t} />
          </> : ssh === "failed" && <p>{t(data.ssh === "invalid" ? "home.setup.invalid" : "home.setup.notSsh")}</p>}
        </Row>
        <Row title={t("home.setup.mail")} state={mail} t={t}>
          <div className="flex flex-wrap items-center gap-x-3">
            {data.mail !== "pending" && <span>{t(mailText[data.mail])}</span>}
            {mail !== "passed" && <a className={link} href="/settings?section=email">
              {t(data.mail === "unconfigured" ? "home.setup.configureMail" : "home.setup.sendTest")}
            </a>}
          </div>
        </Row>
        <Row title={t("home.setup.client")} state={client} t={t}>
          {!data.client && <div className="flex flex-wrap items-center gap-x-3">
            <span>{t("home.setup.clientMissing")}</span>
            <a className={link} href="/?install=client">{t("home.setup.install")}</a>
          </div>}
        </Row>
      </ol>
    </section>
  );
}

function readDismissed(key: string): string[] | null {
  try {
    const value = JSON.parse(localStorage.getItem(key) ?? "null");
    return Array.isArray(value) ? value : null;
  } catch { return null; }
}

function OwnerSetup({ home, userId }: { home: boolean; userId: string }) {
  const { t } = useLocaleText();
  const key = `tokenswitch_setup_dismissed_v1:${userId}`;
  const [dismissed, setDismissed] = React.useState(() => readDismissed(key));
  const [data, setData] = React.useState<Reply>();
  const [error, setError] = React.useState(false);
  const [sending, setSending] = React.useState(false);
  const active = React.useRef<AbortController | null>(null);
  const disabled = data?.enabled === false;
  const checking = data?.enabled === true && data.checking;
  const load = React.useCallback(async (retry = false) => {
    if (active.current && !retry) return;
    active.current?.abort();
    const controller = new AbortController();
    active.current = controller;
    if (retry) setSending(true);
    try {
      const next = await parseJson<Reply>(await authFetch("/v1/admin/setup-check", {
        method: retry ? "POST" : "GET", cache: "no-store", signal: controller.signal,
      }));
      if (!controller.signal.aborted) {
        setData(next);
        setError(false);
      }
    } catch {
      if (!controller.signal.aborted) setError(true);
    } finally {
      if (active.current === controller) {
        active.current = null;
        setSending(false);
      }
    }
  }, []);

  React.useEffect(() => {
    if (disabled) return;
    const stop = bindVisibleInterval(() => void load(), checking ? 1500 : 30_000);
    return () => {
      stop();
      active.current?.abort();
      active.current = null;
    };
  }, [checking, disabled, load]);

  const remember = React.useCallback((value: string[] | null) => {
    setDismissed(value);
    try {
      if (value) localStorage.setItem(key, JSON.stringify(value));
      else localStorage.removeItem(key);
    } catch { /* The current tab can still dismiss the list. */ }
  }, [key]);

  React.useEffect(() => {
    if (!data?.enabled || !dismissed) return;
    const { items } = setupState(data);
    const remaining = dismissed.filter(item => items[item] !== "passed");
    if (Object.values(items).every(item => item === "passed")) remember(null);
    else if (remaining.length !== dismissed.length) remember(remaining);
  }, [data, dismissed, remember]);

  if (data?.enabled === false) return null;
  if (!data || !showSetup(data, home, dismissed)) {
    return !home && error ? <Alert status="warning">{t("home.setup.loadFailed")}</Alert> : null;
  }
  return (
    <div className={home ? "grid min-w-0 gap-2" : "mb-5 grid min-w-0 gap-2"}>
      {error && <Alert status="warning">{t("home.setup.loadFailed")}</Alert>}
      <SetupCard data={data} t={t} busy={sending || data.checking} onRefresh={() => void load(true)}
        onDismiss={home ? () => remember(setupState(data).failed) : undefined} />
    </div>
  );
}

export function SetupCheck({ session, home = false }: { session: SessionStatus | null; home?: boolean }) {
  if (!session?.authenticated || !session.user || session.canManageFinance !== true) return null;
  return <OwnerSetup key={session.user.id} userId={session.user.id} home={home} />;
}
