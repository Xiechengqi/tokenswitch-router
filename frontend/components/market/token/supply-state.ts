import type { RentalTone } from "@/components/dashboard/share-market/rental-ui";
import copy from "@/lib/token-listing.json";
import type { Supply, Words } from "./common";

export function listingParallel(s: Supply) {
  if (s.policy) return String(s.policy.parallelLimit ?? "");
  const limit = s.shareParallelLimit ?? 0;
  return String(limit > 0 ? Math.min(3, limit) : 3);
}

export function busyHint(w: Words, s: Supply) {
  const n = s.busyToday ?? 0;
  const limit = s.policy?.parallelLimit;
  if (!s.authorized || s.stopped || n <= 0 || (limit !== 1 && limit !== 2)) return;
  return w(
    `今天市场上这些模型有 ${n} 次请求因为卖家都在忙没接上，可以调高并发。`,
    `Today the market missed ${n} ${n === 1 ? "request" : "requests"} for these models because all sellers were busy. You can raise your parallel limit.`,
  );
}

export function listingMessage(w: Words, reason: unknown, allShares = false) {
  const key = reason === "suspended" && allShares ? "suspended_seller" : reason;
  if (typeof key !== "string" || !Object.hasOwn(copy, key)) return;
  const { zh, en } = copy[key as keyof typeof copy];
  return w(zh, en);
}

type State = { tone: RentalTone; label: string; fix?: string };

/** What a Share is doing now and, if the seller can change that, how. */
export function supplyState(w: Words, reason: string, s?: Supply): State {
  const states: Record<string, State> = {
    ready: { tone: "ok", label: w("接单中", "Selling") },
    schedule_waiting: { tone: "idle", label: w("等待时段", "Outside hours") },
    schedule_ended: { tone: "idle", label: w("时段已结束", "Window ended") },
    schedule_unconfirmed: {
      tone: "warn",
      label: w("时段未确认", "Unconfirmed"),
      fix: w("新单已暂停，请核对并重新保存挂售设置。", "Orders paused. Review and save the listing again."),
    },
    schedule_identity: {
      tone: "warn",
      label: w("需确认时段", "Review hours"),
      fix: w("账号已变更，请重新选择时段。", "The account changed. Choose selling hours again."),
    },
    schedule_invalid: {
      tone: "warn",
      label: w("时段异常", "Invalid hours"),
      fix: w("无法读取原时段，已暂停接单。请重新设置。", "Unable to read hours. Orders paused until reset."),
    },
    clock_skew: {
      tone: "warn",
      label: w("时钟异常", "Clock skew"),
      fix: w("请联系管理员校准 Router 时间。", "Ask the administrator to sync the Router clock."),
    },
    busy: { tone: "info", label: w("并发已满", "Busy") },
    stopped: { tone: "warn", label: w("已停止接单", "Orders stopped") },
    syncing: { tone: "info", label: w("同步中", "Syncing") },
    eligible: { tone: "idle", label: w("未挂售", "Not listed") },
    listing_ended: { tone: "warn", label: w("挂售已失效", "Listing ended") },
    cooldown: { tone: "warn", label: w("冷却中", "Cooling down") },
    paused: { tone: "idle", label: w("市场暂停", "Market paused") },
    health: { tone: "info", label: w("健康检查中", "Checking health") },
    offline: {
      tone: "danger",
      label: w("离线", "Offline"),
      fix: w("启动 Client 后自动恢复接单。", "Selling resumes once the Client is running."),
    },
    inactive: { tone: "idle", label: w("未启用", "Inactive") },
    grant_expired: { tone: "warn", label: w("已自动下架", "Ended") },
    grant_limit: {
      tone: "warn",
      label: w("挂售额度用完", "Limit used up"),
      fix: w("提高额度，或等额度周期重置后自动恢复。", "Raise the limit, or wait for its window to reset."),
    },
    quota: { tone: "warn", label: w("账号额度用尽", "Account quota used up") },
    account_refused: { tone: "danger", label: w("账号被上游拒绝", "Account refused") },
    provider_unavailable: { tone: "danger", label: w("供应商不可用", "Provider unavailable") },
    model_denied: { tone: "danger", label: w("模型访问受限", "Model denied") },
    reconfirm: { tone: "warn", label: w("需重新授权", "Consent needed") },
    seller_identity: { tone: "danger", label: w("账号信息冲突", "Account conflict") },
    owner_missing: {
      tone: "danger",
      label: w("所有者未注册", "Owner not registered"),
      fix: w("请用 Share 所有者邮箱在本站注册并验证。", "Sign up here and verify the email that owns this Share."),
    },
    identity_conflict: { tone: "danger", label: w("上游账号重复", "Duplicate account") },
    upgrade_required: { tone: "warn", label: w("请升级 Client", "Upgrade Client") },
    rental: {
      tone: "idle",
      label: w("出租中", "Rented"),
      fix: w("整租、车位或 Client 租约结束并下架后可接单。", "Available after the rental ends and its listing closes."),
    },
    free_share: {
      tone: "idle",
      label: w("免费 Share", "Free Share"),
      fix: w("关闭公开免费后可接单。", "Turn off free access to sell."),
    },
    finance_review: { tone: "idle", label: w("平台对账中", "Platform review") },
    usage_rejected: { tone: "warn", label: w("暂停接单 · 用量越界", "Paused · Usage over limit") },
    suspended: {
      tone: "danger",
      label: w("已暂停接单", "Orders suspended"),
      fix: w("平台核对后会恢复接单并通知你。", "The platform will resume orders after review and notify you."),
    },
    not_in_catalog: { tone: "idle", label: w("账号不支持", "Not supported") },
    no_token_receipt: {
      tone: "warn",
      label: w("缺少用量回执", "No token receipt"),
      fix: w(
        "上游不返回可核对的 Token 用量，暂时无法按量挂售。",
        "This upstream does not report the token usage needed for metered sales.",
      ),
    },
    market_waiting: {
      tone: "idle",
      label: w("无匹配商品", "No matching offer"),
      fix: w("请核对本站接收的供应商、API 和模型策略。", "Check the published supplier, API and model policies."),
    },
    catalog_required: { tone: "warn", label: w("缺少模型支持证据", "Model support unconfirmed") },
    binding_missing: { tone: "warn", label: w("未启用对应 API", "API disabled") },
    no_selected_offer: { tone: "warn", label: w("已暂停 · 无匹配商品", "Paused · No matching offer") },
    verification_required: {
      tone: "warn",
      label: w("待核验", "Not verified"),
      fix: w("自定义来源需由站长核验后才能接单。", "The site owner must verify custom sources before they sell."),
    },
    verification_expired: { tone: "warn", label: w("核验已到期", "Review expired") },
    verification_revoked: { tone: "warn", label: w("核验已撤销", "Review revoked") },
    source_required: {
      tone: "warn",
      label: w("等待来源信息", "Awaiting source"),
      fix: w("请更新 Client 并同步 Share。", "Update the Client and sync the Share."),
    },
    source_mismatch: { tone: "warn", label: w("请核对上游绑定", "Check upstream binding") },
    model_mismatch: { tone: "idle", label: w("等待匹配模型", "No matching model") },
  };
  const state = Object.hasOwn(states, reason) ? states[reason] : { tone: "idle" as const, label: reason };
  if (reason === "ready" || (reason === "suspended" && !s?.blockScope) ||
      (reason === "grant_limit" && s?.policy?.tokenPeriod !== "lifetime")) return state;
  const fix = listingMessage(w, reason, s?.blockScope === "seller");
  return fix ? { ...state, fix } : state;
}

/** Shows the best thing any of the Share's models is doing. */
const ORDER = ["ready", "busy", "syncing", "schedule_waiting", "eligible", "cooldown", "health", "paused"];
export function lead(list: Supply[]) {
  const rank = (s: Supply) => {
    const at = ORDER.indexOf(s.reason);
    return at < 0 ? ORDER.length : at;
  };
  const first = [...list].sort((a, b) => Number(!!b.selected) - Number(!!a.selected) || rank(a) - rank(b))[0];
  const waiting = ["eligible", "market_waiting", "model_mismatch", "binding_missing", "verification_required"];
  const ended = first.schedule?.ended;
  if (ended && !first.selected && !first.stopped && first.reason !== "syncing") {
    return { ...first, reason: ended.reason === "expired" ? "grant_expired" : "listing_ended" };
  }
  if (first.authorized && !first.selected && first.schedule?.confirmed && waiting.includes(first.reason)) {
    return { ...first, reason: "no_selected_offer" };
  }
  return first;
}
