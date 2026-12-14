"use client";
import * as React from "react";
import { Button, Alert } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { authFetch, readAuthState } from "@/lib/auth";
import {
  parseJson,
  getShareRequestLogs,
  getShareUsageByEmail,
} from "@/lib/api";
import type { ShareView, ShareRequestLog } from "@/lib/types";

type Rule = "moderation" | "zero" | "low" | "rate" | "volume";
type Threshold =
  | "consecutive"
  | "minInput"
  | "minTotal"
  | "hours"
  | "percent"
  | "samples"
  | "rpm"
  | "hourlyTokens"
  | "strikes";
type Policy = Record<Rule, "block" | "observe" | "off"> &
  Record<Threshold, number> & { enabled: boolean; exemptGrants: boolean };
type Block = {
  id?: string;
  email: string;
  reason: string;
  created: number;
  released?: number;
  note?: string;
  requests?: number;
  input?: number;
  read?: number;
  tokens?: number;
};
type User = {
  email: string;
  requests: number;
  input: number;
  total: number;
  read: number;
  strikes: number;
  last: number;
};
type Snapshot = {
  blocks: Block[];
  policy: Policy;
  revision?: number;
  users?: User[];
  events?: {
    email?: string;
    kind: string;
    created: number;
    detail: Partial<Block>;
  }[];
};
type Preview = {
  wouldBlock: number;
  observed: number;
  paused?: boolean;
  overflow?: boolean;
};
type Tab = "grants" | "users" | "blocks" | "policy" | "events";
const field =
  "h-9 min-w-0 rounded-md border border-input bg-white px-2 text-xs text-slate-900 focus:ring-2 focus:ring-inset focus:ring-ring";
const tabStyle = (on: boolean) =>
  "inline-flex h-9 shrink-0 items-center rounded-lg px-2.5 text-xs focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring " +
  (on
    ? "bg-sky-100 font-semibold text-sky-800"
    : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200");
const buttonProps = {
  size: "sm",
  variant: "outline",
  type: "button",
  className: "h-9",
} as const;
const pageSize = 15;

export function ShareProtection({
  share,
  children,
}: {
  share: ShareView;
  children?: React.ReactNode;
}) {
  if (!share.freeAccess) return <>{children}</>;
  return (
    <ProtectionPanel key={share.shareId + ":" + share.canManage} share={share}>
      {children}
    </ProtectionPanel>
  );
}

function ProtectionPanel({
  share,
  children,
}: {
  share: ShareView;
  children?: React.ReactNode;
}) {
  const { locale } = useLocaleText();
  const l = (cn: string, en: string) => (locale.startsWith("zh") ? cn : en);
  const date = (ms: number) => new Date(ms).toLocaleString(locale);
  const owner = !!share.canManage;
  const url =
    "/v1/shares/" +
    encodeURIComponent(share.shareId) +
    "/protection" +
    (owner ? "/manage" : "");
  const [actor] = React.useState(readAuthState);
  const [tab, setTab] = React.useState<Tab>(children ? "grants" : "blocks");
  const [data, setData] = React.useState<Snapshot>();
  const [draft, setDraft] = React.useState<Policy>();
  const [draftVersion, setDraftVersion] = React.useState<number>();
  const [preview, setPreview] = React.useState<Preview>();
  const [email, setEmail] = React.useState("");
  const [note, setNote] = React.useState("");
  const [adding, setAdding] = React.useState(false);
  const [release, setRelease] = React.useState("");
  const [query, setQuery] = React.useState("");
  const [filter, setFilter] = React.useState("all");
  const [page, setPage] = React.useState(0);
  const [sort, setSort] = React.useState<keyof User | "hit">("last");
  const [period, setPeriod] = React.useState<"24h" | "1w" | "30d">("24h");
  const [costs, setCosts] = React.useState(new Map<string, string>());
  const [logs, setLogs] = React.useState<ShareRequestLog[]>([]);
  const [detail, setDetail] = React.useState("");
  const [version, reload] = React.useReducer((n) => n + 1, 0);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [notice, setNotice] = React.useState("");
  const refresh = () => {
    setData(undefined);
    setDraft(undefined);
    setDraftVersion(undefined);
    setPreview(undefined);
    setRelease("");
    setPage(0);
    reload();
  };
  React.useEffect(() => {
    const ctl = new AbortController();
    setError("");
    const init = { signal: ctl.signal, cache: "no-store" as const };
    const request = owner
      ? authFetch(
          url + "?period=" + (period === "1w" ? "7d" : period),
          init,
          actor,
        )
      : fetch(url, init);
    request
      .then(parseJson<Snapshot>)
      .then((d) => {
        if (!ctl.signal.aborted && d.policy && Array.isArray(d.blocks))
          setData(d);
        else if (!ctl.signal.aborted)
          setError(l("暂时无法读取黑名单", "Blocklist unavailable"));
      })
      .catch((e) => {
        if (!ctl.signal.aborted) setError(e.message);
      });
    return () => ctl.abort();
  }, [url, period, version, owner, actor]);
  React.useEffect(() => {
    if (!owner || tab !== "users") return;
    let live = true;
    setCosts(new Map());
    setLogs([]);
    getShareUsageByEmail(share.shareId, period)
      .then((d) => {
        if (live)
          setCosts(
            new Map(
              d.rows
                .filter((r) => r.equivalentUsdMicros != null)
                .map((r) => [
                  r.email,
                  "$" + (Number(r.equivalentUsdMicros) / 1e6).toFixed(2),
                ]),
            ),
          );
      })
      .catch(() => {});
    getShareRequestLogs(share.shareId, { limit: 100 })
      .then((d) => {
        if (live) setLogs(d.logs ?? []);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [period, owner, share.shareId, version, tab]);
  async function submit(input: Record<string, unknown>) {
    if (!owner || busy) return;
    setError("");
    setNotice("");
    setBusy(true);
    try {
      const value = await parseJson<Preview>(
        await authFetch(
          url,
          {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(input),
          },
          actor,
        ),
      );
      if (input.action === "preview") {
        setPreview(value);
        return;
      }
      setAdding(false);
      setEmail("");
      setNote("");
      setNotice(
        l(
          "已生效，无需再次保存 Share。",
          "Applied immediately. No additional Share save needed.",
        ),
      );
      if (input.action === "policy") refresh();
      else {
        setRelease("");
        setPreview(undefined);
        setPage(0);
        reload();
      }
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }
  const labels: Record<string, string> = {
    grants: l("授权用户", "Grants"),
    users: l("使用用户", "Usage"),
    blocks: l("黑名单", "Blocklist"),
    policy: l("自动规则", "Rules"),
    events: l("操作与观察", "Activity"),
    manual: l("手动", "Manual"),
    moderation: l("请求内容被拦截", "Moderation block"),
    zero: l("连续零缓存命中", "No cache hits"),
    low: l("缓存命中率过低", "Low cache hit rate"),
    rate: l("请求频率过高", "High request rate"),
    volume: l("Token 用量过高", "High token usage"),
    review: l("待复核", "Review needed"),
    overflow: l(
      "样本超限，暂停自动判定",
      "Sample limit exceeded, evaluation paused",
    ),
    block: l("永久封禁", "Permanent block"),
    release: l("手动解除", "Released"),
    observe: l("仅观察", "Observe"),
    off: l("关闭", "Off"),
  };
  const active = (data?.blocks ?? []).filter((b) => !b.released);
  const byEmail = new Map(active.map((b) => [b.email, b]));
  const matches = (s: string) =>
    s.toLowerCase().includes(query.trim().toLowerCase());
  const blocks = (data?.blocks ?? []).filter(
    (b) =>
      matches(b.email) &&
      (filter === "released"
        ? !!b.released
        : !b.released &&
          (filter === "all" ||
            (filter === "manual") === (b.reason === "manual"))),
  );
  const hit = (u: User) => (u.total ? u.read / u.total : Infinity);
  const users = (data?.users ?? [])
    .filter(
      (u) =>
        matches(u.email) &&
        (filter !== "risk" ||
          u.strikes > 0 ||
          hit(u) < (data?.policy.percent ?? 60) / 100),
    )
    .sort((a, b) =>
      sort === "hit" ? hit(a) - hit(b) : Number(b[sort]) - Number(a[sort]),
    );
  const select = (t: Tab) => {
    setTab(t);
    setFilter("all");
    setQuery("");
    setPage(0);
    setRelease("");
    setNotice("");
    setAdding(false);
  };
  const add = (address: string) => {
    select("blocks");
    setEmail(address);
    setNote("");
    setAdding(true);
  };
  const p = draft ?? data?.policy;
  const rules: [Rule, string, [Threshold, string, number, number][]][] = [
    [
      "moderation",
      l("24 小时内计入违规的有效拦截", "Counted moderation blocks in 24 hours"),
      [["strikes", l("次数 ≥", "Count ≥"), 1, 100]],
    ],
    [
      "zero",
      l(
        "仅计算成功且可观测的文本请求，缓存命中即重置",
        "Successful measured text requests only. A hit resets the streak.",
      ),
      [
        ["consecutive", l("连续次数 ≥", "Streak ≥"), 10, 1000],
        ["hours", l("小时内", "Hours"), 1, 24],
        ["minInput", l("单次输入 ≥", "Input per request ≥"), 4096, 1000000],
        ["minTotal", l("累计输入 ≥", "Total input ≥"), 100000, 1000000000],
      ],
    ],
    [
      "low",
      l(
        "24 小时按 Token 加权，共用累计输入门槛",
        "24h token-weighted rate, same total input minimum",
      ),
      [
        ["percent", "Cache Hit (%) <", 1, 99],
        ["samples", l("请求数 ≥", "Requests ≥"), 30, 10000],
      ],
    ],
    [
      "rate",
      l(
        "1 小时内连续 3 个自然分钟",
        "Three consecutive clock minutes within one hour",
      ),
      [["rpm", l("每分钟请求数 >", "RPM >"), 10, 10000]],
    ],
    [
      "volume",
      l("最近一小时成功文本请求", "Successful text requests in the last hour"),
      [["hourlyTokens", "Token ≥", 100000, 1000000000]],
    ],
  ];
  const invalid =
    !!p &&
    rules.some(([, , fields]) =>
      fields.some(
        ([key, , min, max]) =>
          !Number.isInteger(p[key]) || p[key] < min || p[key] > max,
      ),
    );
  const update = (patch: Partial<Policy>) => {
    if (!draft) setDraftVersion(data?.revision);
    if (p) setDraft({ ...p, ...patch });
    setPreview(undefined);
    setNotice("");
  };
  const total = tab === "blocks" ? blocks.length : users.length;
  const visible = <T,>(all: T[]) =>
    all.slice(page * pageSize, (page + 1) * pageSize);
  const tabs: Tab[] = [
    ...(children ? ["grants" as const] : []),
    ...(owner ? ["users" as const] : []),
    "blocks",
    "policy",
    ...(owner ? ["events" as const] : []),
  ];
  const suggestedUsers = Array.from(
    new Set([
      ...Object.values(share.userGrants ?? {})
        .filter((grant) => grant.role === "shareto")
        .map((grant) => grant.email),
      ...(data?.users ?? []).map((user) => user.email),
    ]),
  ).filter((address) => address && !byEmail.has(address));
  const suggestions = React.useId();
  const search = (
    <input
      type="search"
      aria-label={l("搜索邮箱", "Search email")}
      placeholder={l("搜索邮箱", "Search email")}
      className={field + " w-40 grow"}
      value={query}
      onChange={(e) => {
        setQuery(e.target.value);
        setPage(0);
      }}
    />
  );
  return (
    <section className="grid min-w-0 gap-3 text-xs text-slate-800">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
          {tabs.map((t) => (
            <button
              key={t}
              type="button"
              aria-pressed={tab === t}
              className={tabStyle(tab === t)}
              onClick={() => select(t)}
            >
              {labels[t]}
              {t === "blocks" && data ? " " + active.length : ""}
            </button>
          ))}
        </div>
        <Button {...buttonProps} isDisabled={busy} onPress={refresh}>
          {l("刷新", "Refresh")}
        </Button>
      </div>
      <p className="leading-5 text-slate-600">
        {l(
          "封禁永久有效，仅 Share 所有者可解除。被封禁用户的完整邮箱、原因和时间向所有人公开，未登录也可查看。",
          "Blocks are permanent until removed by the Share owner. Full email addresses, reasons and dates are public, including to signed-out visitors.",
        )}
      </p>
      {error && <Alert status="danger">{error}</Alert>}
      {notice && (
        <p role="status" className="text-emerald-800">
          {notice}
        </p>
      )}
      <div hidden={tab !== "grants"}>{children}</div>
      {!data && !error && tab !== "grants" && (
        <p role="status">{l("正在加载…", "Loading…")}</p>
      )}
      {data && tab === "blocks" && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            {Object.entries({
              all: l("全部", "Active"),
              manual: labels.manual,
              auto: l("自动", "Automatic"),
              ...(owner ? { released: l("已解除", "Released") } : {}),
            }).map(([k, v]) => (
              <button
                type="button"
                className={tabStyle(filter === k)}
                aria-pressed={filter === k}
                key={k}
                onClick={() => {
                  setFilter(k);
                  setPage(0);
                }}
              >
                {v}
              </button>
            ))}
            {search}
            {owner && (
              <Button {...buttonProps} onPress={() => add("")}>
                {l("添加用户", "Add user")}
              </Button>
            )}
          </div>
          {owner && adding && (
            <div className="flex flex-wrap items-center gap-2 rounded-md border border-slate-300 bg-slate-50 p-3">
              <input
                className={field + " grow"}
                type="email"
                list={suggestions}
                aria-label={l("用户邮箱", "Email address")}
                placeholder={l("用户邮箱", "Email address")}
                value={email}
                onChange={(e) => setEmail(e.target.value)}
              />
              <datalist id={suggestions}>
                {suggestedUsers.map((address) => (
                  <option key={address} value={address} />
                ))}
              </datalist>
              <input
                className={field + " grow"}
                maxLength={256}
                placeholder={l("私人备注（可选）", "Private note (optional)")}
                aria-label={l("私人备注", "Private note")}
                value={note}
                onChange={(e) => setNote(e.target.value)}
              />
              <Button {...buttonProps} onPress={() => setAdding(false)}>
                {l("取消", "Cancel")}
              </Button>
              <Button
                {...buttonProps}
                className="min-h-9 h-auto max-w-full whitespace-normal"
                isDisabled={
                  busy ||
                  !email.trim() ||
                  email.trim().toLowerCase() ===
                    share.ownerEmail?.toLowerCase() ||
                  byEmail.has(email.trim().toLowerCase())
                }
                onPress={() => submit({ action: "block", email, note })}
              >
                {l(
                  "确认永久封禁并公开邮箱",
                  "Block permanently and publish email",
                )}
              </Button>
            </div>
          )}
          <div className="divide-y divide-slate-200">
            {visible(blocks).map((b) => (
              <div
                key={b.id ?? b.email}
                className="grid min-w-0 gap-2 py-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] sm:items-center"
              >
                <div className="min-w-0">
                  <div className="flex min-w-0 items-center gap-2">
                    <span
                      aria-hidden
                      className="flex size-7 shrink-0 items-center justify-center rounded-full bg-slate-100 font-semibold text-slate-700"
                    >
                      {b.email.slice(0, 1).toUpperCase()}
                    </span>
                    <div className="min-w-0 break-all">
                      <strong>{b.email.split("@")[0]}</strong>
                      <p>{b.email}</p>
                    </div>
                  </div>
                  <p className="mt-1 text-slate-600">
                    {date(b.created)}
                    {b.released
                      ? " · " + labels.release + " " + date(b.released)
                      : ""}
                  </p>
                </div>
                <div className="break-words">
                  {b.reason !== "manual" && l("自动 · ", "Automatic · ")}
                  {labels[b.reason]}
                  {b.requests != null &&
                    " · " + b.requests + l(" 次", " requests")}
                  {b.input != null && (
                    <p>
                      {b.input.toLocaleString()} Token · Cache Hit{" "}
                      {(
                        ((b.read ?? 0) * 100) /
                        (b.input + (b.read ?? 0))
                      ).toFixed(1)}
                      %
                    </p>
                  )}
                  {b.tokens != null && " · " + b.tokens + " Token"}
                  {owner && b.note && (
                    <p className="break-all text-slate-600">
                      {l("私人备注", "Private note")} · {b.note}
                    </p>
                  )}
                </div>
                {owner && !b.released && b.id && (
                  <div className="flex gap-1">
                    {release === b.id ? (
                      <>
                        <Button {...buttonProps} onPress={() => setRelease("")}>
                          {l("取消", "Cancel")}
                        </Button>
                        <Button
                          {...buttonProps}
                          isDisabled={busy}
                          onPress={() =>
                            submit({ action: "release", id: b.id })
                          }
                        >
                          {l("确认解除", "Confirm release")}
                        </Button>
                      </>
                    ) : (
                      <Button
                        {...buttonProps}
                        onPress={() => setRelease(b.id!)}
                      >
                        {l("解除", "Release")}
                      </Button>
                    )}
                  </div>
                )}
              </div>
            ))}
          </div>
        </>
      )}
      {owner && data && tab === "users" && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            {(["24h", "1w", "30d"] as const).map((t) => (
              <button
                key={t}
                className={tabStyle(t === period)}
                type="button"
                onClick={() => {
                  setPeriod(t);
                  setPage(0);
                }}
              >
                {t}
              </button>
            ))}
            <button
              type="button"
              className={tabStyle(filter === "risk")}
              aria-pressed={filter === "risk"}
              onClick={() => {
                setFilter(filter === "risk" ? "all" : "risk");
                setPage(0);
              }}
            >
              {l("仅风险", "Risk only")}
            </button>
            <select
              aria-label={l("排序", "Sort")}
              className={field}
              value={sort}
              onChange={(e) => {
                setSort(e.target.value as typeof sort);
                setPage(0);
              }}
            >
              {Object.entries({
                last: l("最近使用", "Latest"),
                requests: l("请求数", "Requests"),
                input: l("输入 Token", "Input tokens"),
                hit: "Cache Hit ↑",
                strikes: l("拦截次数", "Blocks"),
              }).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
            {search}
          </div>
          <div className="divide-y divide-slate-200">
            {visible(users).map((u) => (
              <div key={u.email} className="grid gap-1 py-2">
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    className="min-w-0 flex-1 break-all text-left font-semibold underline"
                    onClick={() => setDetail(detail === u.email ? "" : u.email)}
                  >
                    {u.email}
                  </button>
                  {u.last > 0 && <span>{date(u.last * 1000)}</span>}
                  <Button
                    {...buttonProps}
                    onPress={() => {
                      const b = byEmail.get(u.email);
                      if (b) {
                        select("blocks");
                        setQuery(u.email);
                        setRelease(b.id!);
                      } else add(u.email);
                    }}
                  >
                    {byEmail.has(u.email)
                      ? l("解除", "Release")
                      : l("拉黑", "Block")}
                  </Button>
                </div>
                <p className="tabular-nums text-slate-600">
                  {u.requests}
                  {l(" 次请求", " requests")} · {u.input.toLocaleString()}{" "}
                  {l("输入 Token", "input tokens")} · Cache Hit{" "}
                  {u.total ? (100 * hit(u)).toFixed(1) + "%" : "—"} ·{" "}
                  {u.strikes}
                  {l(" 次拦截", " blocks")} · {l("参考费用", "Est.")}{" "}
                  {costs.get(u.email) ?? "—"}
                </p>
                {detail === u.email && (
                  <div className="grid gap-1 rounded-md bg-slate-50 p-2">
                    <strong>
                      {l(
                        "最近 100 条请求中的记录",
                        "Matches in the latest 100 requests",
                      )}
                    </strong>
                    {logs
                      .filter((r) => r.userEmail?.toLowerCase() === u.email)
                      .slice(0, 10)
                      .map((r) => (
                        <p key={r.requestId}>
                          {date(r.createdAt * 1000)} ·{" "}
                          {r.actualModel || r.model} · HTTP {r.statusCode} ·{" "}
                          {r.inputTokens} Token
                        </p>
                      ))}
                  </div>
                )}
              </div>
            ))}
          </div>
        </>
      )}
      {data &&
        (tab === "blocks" || tab === "users") &&
        (total === 0 ? (
          <p className="rounded-md border border-dashed border-slate-300 py-6 text-center text-slate-600">
            {l("暂无记录", "No records")}
          </p>
        ) : total > pageSize ? (
          <div className="flex items-center justify-end gap-2">
            <Button
              {...buttonProps}
              isDisabled={!page}
              onPress={() => setPage(page - 1)}
            >
              {l("上一页", "Previous")}
            </Button>
            {page + 1} / {Math.ceil(total / pageSize)}
            <Button
              {...buttonProps}
              isDisabled={(page + 1) * pageSize >= total}
              onPress={() => setPage(page + 1)}
            >
              {l("下一页", "Next")}
            </Button>
          </div>
        ) : null)}
      {p && tab === "policy" && (
        <div className="grid gap-3">
          <div className="flex flex-wrap gap-4">
            {(["enabled", "exemptGrants"] as const).map((k, i) => (
              <label key={k} className="flex items-center gap-2 font-semibold">
                <input
                  type="checkbox"
                  disabled={!owner || busy}
                  checked={p[k]}
                  onChange={(e) => update({ [k]: e.target.checked })}
                />
                {i
                  ? l("豁免有效授权用户", "Exempt active grants")
                  : l("启用自动保护", "Enable automatic protection")}
              </label>
            ))}
          </div>
          <p className="leading-5 text-slate-600">
            {l(
              "缓存规则仅在同一 Provider、应用及模型下，近一小时有其他用户命中过缓存时执行永久封禁，否则只观察。保存新策略后从当前时间开始统计，已有封禁不会解除。",
              "Cache rules only block if another user had a cache hit on the same provider, app and model in the last hour. Otherwise they only observe. Saving starts a new evaluation window and keeps existing blocks.",
            )}
          </p>
          {draft && data && draftVersion !== data.revision && (
            <Alert status="warning">
              {l(
                "规则已更新，请刷新后重新编辑。",
                "Rules changed. Refresh before editing again.",
              )}
            </Alert>
          )}
          {rules.map(([key, hint, fields]) => (
            <div
              key={key}
              className="grid gap-2 border-t border-slate-200 pt-3"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <strong>{labels[key]}</strong>
                {owner ? (
                  <select
                    aria-label={labels[key]}
                    className={field}
                    disabled={busy}
                    value={p[key]}
                    onChange={(e) => update({ [key]: e.target.value })}
                  >
                    {["off", "observe", "block"].map((m) => (
                      <option key={m} value={m}>
                        {labels[m]}
                      </option>
                    ))}
                  </select>
                ) : (
                  <span>{labels[p.enabled ? p[key] : "off"]}</span>
                )}
              </div>
              <p className="text-slate-600">{hint}</p>
              <div className="flex flex-wrap gap-3">
                {fields.map(([k, name, min, max]) => (
                  <label key={k} className="flex items-center gap-1">
                    {name}
                    {owner ? (
                      <input
                        className={field + " w-28"}
                        disabled={busy}
                        type="number"
                        min={min}
                        max={max}
                        value={p[k] || ""}
                        onChange={(e) =>
                          update({ [k]: Number(e.target.value) })
                        }
                      />
                    ) : (
                      <strong>{p[k].toLocaleString()}</strong>
                    )}
                  </label>
                ))}
              </div>
            </div>
          ))}
          {owner && (
            <>
              {invalid && (
                <p role="alert">
                  {l(
                    "请检查各项阈值和最小样本量。",
                    "Check thresholds and minimum sample sizes.",
                  )}
                </p>
              )}
              {preview && (
                <p
                  role="status"
                  className="rounded-md bg-amber-50 p-3 text-amber-900"
                >
                  {preview.overflow
                    ? labels.overflow
                    : l("过去 24 小时模拟", "24h simulation") +
                      " · " +
                      labels.block +
                      " " +
                      preview.wouldBlock +
                      " · " +
                      labels.observe +
                      " " +
                      preview.observed}
                  {preview.paused &&
                    l(
                      " · 大批量封禁已暂停，需复核",
                      " · Bulk blocks paused for review",
                    )}
                </p>
              )}
              <div className="flex flex-wrap justify-end gap-2">
                <Button
                  {...buttonProps}
                  isDisabled={busy || invalid}
                  onPress={() => submit({ action: "preview", policy: p })}
                >
                  {l("模拟过去 24 小时", "Simulate last 24 hours")}
                </Button>
                <Button
                  {...buttonProps}
                  variant="primary"
                  isDisabled={
                    busy || invalid || !draft || draftVersion !== data?.revision
                  }
                  onPress={() =>
                    submit({
                      action: "policy",
                      policy: p,
                      revision: draftVersion,
                    })
                  }
                >
                  {l("保存自动规则", "Save rules")}
                </Button>
              </div>
            </>
          )}
        </div>
      )}
      {owner && tab === "events" && data && (
        <div className="grid gap-2">
          <strong>{l("最近 100 条记录", "Latest 100 events")}</strong>
          {data.events?.map((e, i) => (
            <p key={i} className="break-all border-b border-slate-200 py-2">
              {date(e.created)} · {e.email} {labels[e.kind] ?? e.kind}{" "}
              {e.detail.reason && labels[e.detail.reason]}{" "}
              {e.detail.requests != null &&
                " · " + e.detail.requests + l(" 次", " requests")}
            </p>
          ))}
        </div>
      )}
    </section>
  );
}
