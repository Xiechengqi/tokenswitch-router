"use client";

import * as React from "react";
import { Button, Modal, toast } from "@heroui/react";
import { Copy, RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getShareCatalog } from "@/lib/api";
import {
  listingCatalog,
  type CatalogModel,
  type ShareCatalog,
} from "@/lib/share-catalog";
import type { ShareMarketListing, ShareView } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";

export function MarketCatalogButton({
  listing,
}: {
  listing: ShareMarketListing;
}) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  return (
    <>
      <Button
        size="sm"
        variant="outline"
        className="h-6 px-2 text-xs"
        aria-haspopup="dialog"
        onPress={() => setOpen(true)}
      >
        {t("catalog.title")}
      </Button>
      {open && (
        <Modal.Backdrop isOpen onOpenChange={setOpen}>
          <Modal.Container placement="center">
            <Modal.Dialog className="max-h-[90dvh] w-[min(43rem,94vw)] max-w-none">
              <Modal.CloseTrigger />
              <Modal.Header>
                <Modal.Heading className="break-all pr-8">
                  {listing.subdomain || listing.shareName}
                </Modal.Heading>
              </Modal.Header>
              <Modal.Body
                data-no-card-open
                className="min-h-0 overflow-y-auto pb-5"
              >
                <ShareCatalogPanel listing={listing} />
                <p className="text-xs text-slate-600">{t("catalog.market")}</p>
              </Modal.Body>
            </Modal.Dialog>
          </Modal.Container>
        </Modal.Backdrop>
      )}
    </>
  );
}

type Props =
  | { share: ShareView; listing?: never; editable?: boolean }
  | { listing: ShareMarketListing; share?: never; editable?: never };

export function ShareCatalogPanel({ share, listing, editable }: Props) {
  const { locale, t } = useLocaleText();
  const id = share?.shareId ?? listing!.shareId;
  const [catalog, setCatalog] = React.useState<ShareCatalog>();
  const [active, setActive] = React.useState("");
  const [search, setSearch] = React.useState("");
  const [expanded, setExpanded] = React.useState(false);
  const [loading, setLoading] = React.useState(true);
  const [error, setError] = React.useState(false);
  const request = React.useRef<AbortController | null>(null);
  const load = React.useCallback(
    (manual: boolean) => {
      request.current?.abort();
      const controller = new AbortController();
      request.current = controller;
      setLoading(true);
      setError(false);
      getShareCatalog(id, manual, controller.signal)
        .then((data) => {
          if (!controller.signal.aborted && data.shareId === id)
            setCatalog(data);
        })
        .catch(() => {
          if (!controller.signal.aborted) setError(true);
        })
        .finally(() => {
          if (!controller.signal.aborted) setLoading(false);
        });
    },
    [id],
  );
  React.useEffect(() => {
    setSearch("");
    setCatalog(undefined);
    load(false);
    return () => request.current?.abort();
  }, [load, share?.configRevision]);
  React.useEffect(() => {
    if (!catalog || loading || error) return;
    const pending =
      !catalog.supported || catalog.apps.some((g) => g.state === "pending");
    const timer = window.setTimeout(
      () => load(false),
      pending ? 30_000 : 900_000,
    );
    return () => window.clearTimeout(timer);
  }, [catalog, loading, error, load]);
  const items = catalog?.shareId === id ? catalog.apps : [];
  const groups = listing
    ? listingCatalog(items, listing.appCapabilities)
    : items;
  const group = groups.find((g) => g.app === active) ?? groups[0];
  const models =
    group?.models.filter((m) =>
      m.id.toLowerCase().includes(search.trim().toLowerCase()),
    ) ?? [];
  const app = group?.app;
  const runtime =
    app === "codex" || app === "claude" || app === "gemini"
      ? share?.appRuntimes?.[app]
      : undefined;
  const policy = runtime?.modelPolicy;
  const target = policy?.mode === "single" ? policy.upstreamModel : undefined;
  return (
    <section className="grid min-w-0 gap-3" aria-busy={loading}>
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">
          {t("catalog.title")}
        </h3>
        {groups.length > 1 &&
          groups.map((g) => (
            <Button
              key={g.app}
              size="sm"
              variant="outline"
              aria-pressed={app === g.app}
              className={app === g.app ? "h-8 bg-sky-100 text-sky-800" : "h-8"}
              onPress={() => {
                setActive(g.app);
                setExpanded(false);
                setSearch("");
              }}
            >
              {g.app} · {g.models.length}
            </Button>
          ))}
        {groups.length === 1 && (
          <span className="text-xs font-medium capitalize text-slate-700">
            {app} · {group.models.length}
          </span>
        )}
        {group?.updatedAt && (
          <span className="ml-auto text-xs text-slate-500">
            {t("catalog.updated", {
              time: formatDateTime(group.updatedAt * 1000, locale),
            })}
          </span>
        )}
        {editable && share?.canManage && (
          <Button
            size="sm"
            variant="outline"
            isDisabled={loading || !share.isOnline}
            onPress={() => load(true)}
          >
            <RefreshCw className={loading ? "size-3 animate-spin" : "size-3"} />
            {t("catalog.refresh")}
          </Button>
        )}
      </div>
      {error && (
        <p role="alert" className="text-xs text-rose-700">
          {t("catalog.error")}
        </p>
      )}
      {group?.state === "stale" && (
        <p className="text-xs text-amber-800">{t("catalog.stale")}</p>
      )}
      {group?.state === "published" && (
        <p className="text-xs text-slate-600">{t("catalog.published")}</p>
      )}
      {(group?.models.length > 5 || search) && (
        <input
          type="search"
          aria-label={t("catalog.search")}
          placeholder={t("catalog.search")}
          className="h-9 w-full rounded-lg border border-input bg-white px-3 text-sm focus-visible:ring-2 focus-visible:ring-inset"
          value={search}
          onChange={(e) => {
            setSearch(e.target.value);
            setExpanded(false);
          }}
        />
      )}
      {!models.length && !error && (
        <p role="status" className="text-xs text-slate-600">
          {loading
            ? t("common.loading")
            : search
              ? t("catalog.none")
              : group?.state === "ready"
                ? t("catalog.empty")
                : catalog?.supported === false
                  ? t("catalog.legacy")
                  : t("catalog.pending")}
        </p>
      )}
      {models.length > 0 && (
        <div className="max-h-80 divide-y overflow-auto rounded-lg border border-input">
          {models.slice(0, expanded ? undefined : 5).map((m) => {
            const check = share?.recentModelHealthChecks
              ?.filter((c) => c.appType === app && c.requestedModel === m.id)
              .sort((a, b) => b.checkedAt - a.checkedAt)[0];
            const actual =
              target ||
              runtime?.models?.find((r) => r.slot === m.id)?.actualModel;
            return (
              <ModelRow
                key={app + ":" + m.id}
                model={m}
                target={actual}
                status={check?.status}
              />
            );
          })}
        </div>
      )}
      {editable && group?.cache && (
        <p className="text-xs tabular-nums text-slate-600">
          {t("catalog.cache", { ...group.cache })}
        </p>
      )}
      {editable && !!group?.filtered?.length && (
        <details className="text-xs text-slate-600">
          <summary className="cursor-pointer">
            {t("catalog.filtered")} · {group.filtered.length}
          </summary>
          <p className="mt-2 break-all font-mono">
            {group.filtered.join(" · ")}
          </p>
        </details>
      )}
      {models.length > 5 && (
        <Button
          size="sm"
          variant="ghost"
          aria-expanded={expanded}
          onPress={() => setExpanded(!expanded)}
        >
          {expanded
            ? t("catalog.less")
            : t("catalog.more", { count: models.length })}
        </Button>
      )}
    </section>
  );
}

function ModelRow({
  model: m,
  target,
  status,
}: {
  model: CatalogModel;
  target?: string;
  status?: string;
}) {
  const { locale, t } = useLocaleText();
  const details = [
    [t("catalog.target"), target !== m.id ? target : undefined],
    [t("catalog.context"), m.contextWindow?.toLocaleString(locale)],
    [t("catalog.output"), m.maxOutput?.toLocaleString(locale)],
    [t("catalog.reasoning"), m.reasoning?.join(" / ")],
    [t("catalog.default"), m.defaultReasoning],
    [t("catalog.inputs"), m.inputs?.join(" / ")],
  ].filter(([, v]) => v);
  const label =
    status === "degraded"
      ? t("availability.slow")
      : status === "success"
        ? t("catalog.ok")
        : status === "failed" || status === "failure"
          ? t("catalog.failed")
          : t("catalog.unknown");
  const name = (
    <span className="break-all font-mono text-xs font-medium text-slate-900">
      {m.id}
    </span>
  );
  return (
    <div className="flex min-w-0 items-start gap-2 px-3 py-2">
      <span
        role="img"
        aria-label={label}
        title={label}
        className={
          "mt-2.5 size-2 shrink-0 rounded-full " +
          (status === "degraded"
            ? "bg-amber-500"
            : status === "success"
              ? "bg-emerald-600"
              : status === "failed" || status === "failure"
                ? "bg-rose-600"
                : "bg-slate-400")
        }
      />
      <div className="min-w-0 flex-1 py-1 text-xs">
        {details.length ? (
          <details>
            <summary className="cursor-pointer rounded focus-visible:outline-offset-[-2px]">
              {name}
            </summary>
            <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-slate-700">
              {details.map(([k, v]) => (
                <React.Fragment key={k}>
                  <dt>{k}</dt>
                  <dd className="break-all">{v}</dd>
                </React.Fragment>
              ))}
            </dl>
          </details>
        ) : (
          name
        )}
      </div>
      <span className="hidden py-1.5 text-xs text-slate-600 sm:block">
        {[
          m.contextWindow?.toLocaleString(locale),
          m.inputs?.includes("image") ? t("catalog.image") : "",
          m.tools ? t("catalog.tools") : "",
        ]
          .filter(Boolean)
          .join(" · ")}
      </span>
      <Button
        isIconOnly
        size="sm"
        variant="ghost"
        className="size-7"
        aria-label={t("common.copy") + " " + m.id}
        onPress={async () => {
          try {
            await navigator.clipboard.writeText(m.id);
            toast.success(t("common.copySuccess"));
          } catch {
            toast.danger(t("common.copyFailed"));
          }
        }}
      >
        <Copy className="size-3.5" />
      </Button>
    </div>
  );
}
