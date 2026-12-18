"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { AvailabilitySlot, ShareAvailabilityTimeline } from "@/lib/types";

function reasonLabel(code?: string | null) {
  switch (code) {
    case "probe_succeeded":
    case "legacy_probe_succeeded":
      return "availability.ok";
    case "request_verified":
      return "availability.request";
    case "probe_degraded":
      return "availability.slow";
    case "provider_auth":
    case "provider_missing_credential":
      return "availability.auth";
    case "provider_model_not_found":
    case "provider_protocol_rejected":
    case "provider_invalid_config":
      return "availability.config";
    case "quota_blocked":
      return "availability.quota";
    case "upstream_rate_limited":
      return "dashboard.modelHealth.rateLimited";
    case "upstream_timeout":
      return "availability.timeout";
    case "upstream_network":
    case "upstream_stream_incomplete":
    case "upstream_failure":
      return "availability.upstream";
    case "legacy_probe_failed":
    case "probe_failed":
      return "availability.failed";
    default:
      return "availability.unknown";
  }
}

const states = {
  success: ["bg-emerald-500", "availability.success"],
  degraded: ["bg-amber-400", "availability.degraded"],
  failure: ["bg-rose-500", "availability.failure"],
  offline: ["bg-rose-700", "availability.offlineSlot"],
  gap: ["bg-slate-400", "availability.gap"],
  inactive: ["bg-slate-50 border border-slate-300", "availability.inactive"],
} as const;

export function ShareAvailabilityStrip({
  data,
}: {
  data: ShareAvailabilityTimeline;
}) {
  const { t, locale } = useLocaleText();
  const { slots, summary } = data;
  const last = slots.length - 1;
  const [selected, setSelected] = React.useState(last);
  const [hover, setHover] = React.useState<number | null>(null);
  const index = hover ?? selected;
  const slot = slots[index];
  const clock = new Intl.DateTimeFormat(locale, {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  });
  const date = new Intl.DateTimeFormat(locale, {
    month: "short",
    day: "numeric",
  });
  const at = slot.startAt * 1000;
  const range =
    date.format(at) +
    " · " +
    clock.format(at) +
    "–" +
    clock.format(at + data.slotMinutes * 60000);
  const label = t(states[slot.state][1]);
  const excluded = slot.state === "inactive" || slot.state === "gap";
  const result = excluded
    ? label + " · " + t("availability.excluded")
    : slot.reasonCode
      ? t(reasonLabel(slot.reasonCode))
      : label;
  const checked = slot.checkedAt
    ? t("availability.checked", {
        time: new Date(slot.checkedAt * 1000).toLocaleTimeString(locale, {
          hourCycle: "h23",
        }),
      })
    : null;
  const extra = [
    slot.statusCode && "HTTP " + slot.statusCode,
    slot.latencyMs && (slot.latencyMs / 1000).toFixed(2) + " s",
  ]
    .filter(Boolean)
    .join(" · ");
  const pick = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return Math.max(
      0,
      Math.min(
        last,
        Math.floor(((e.clientX - rect.left) * slots.length) / rect.width),
      ),
    );
  };
  const select = (n: number) => {
    setHover(null);
    setSelected(Math.max(0, Math.min(last, n)));
  };
  return (
    <section className="min-w-0">
      <div
        role="slider"
        tabIndex={0}
        aria-label={t("availability.timeline")}
        aria-valuemin={1}
        aria-valuemax={slots.length}
        aria-valuenow={index + 1}
        aria-valuetext={[range, result, checked, extra, slot.model]
          .filter(Boolean)
          .join(" · ")}
        className="flex h-11 touch-pan-y cursor-crosshair select-none items-center rounded focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId);
          select(pick(e));
        }}
        onPointerMove={(e) => {
          if (e.currentTarget.hasPointerCapture(e.pointerId)) select(pick(e));
          else if (e.pointerType === "mouse") setHover(pick(e));
        }}
        onPointerLeave={() => setHover(null)}
        onKeyDown={(e) => {
          const target: Record<string, number> = {
            Home: 0,
            End: last,
            ArrowLeft: index - 1,
            ArrowDown: index - 1,
            ArrowRight: index + 1,
            ArrowUp: index + 1,
            PageDown: index - 12,
            PageUp: index + 12,
          };
          if (Object.hasOwn(target, e.key)) {
            e.preventDefault();
            select(target[e.key]);
          }
        }}
      >
        {slots.map((s, i) => (
          <span
            key={s.startAt}
            aria-hidden
            className="flex h-full min-w-0 flex-1 items-center px-[0.5px] sm:px-px"
          >
            <span
              className={`block w-full rounded-[2px] ${states[s.state][0]} ${index === i ? "h-9 ring-1 ring-inset ring-slate-800" : "h-7"}`}
            />
          </span>
        ))}
      </div>
      <div className="flex justify-between text-[11px] text-slate-600">
        {[24, 18, 12, 6].map((hours) => (
          <span
            key={hours}
            className={hours === 18 || hours === 6 ? "hidden sm:inline" : ""}
          >
            {t("availability.ago", { hours })}
          </span>
        ))}
        <span>{t("availability.recent")}</span>
      </div>
      <div className="my-4 flex flex-wrap items-center gap-x-4 gap-y-2 text-xs tabular-nums text-slate-700">
        {(Object.keys(states) as AvailabilitySlot["state"][]).map((key) => {
          const count = slots.filter((s) => s.state === key).length;
          return count ? (
            <span key={key} className="inline-flex items-center gap-1.5">
              <span className={`size-2.5 rounded-[2px] ${states[key][0]}`} />
              {t(states[key][1])} {count}
            </span>
          ) : null;
        })}
        {summary.expectedChecks > 0 && (
          <span className="sm:ml-auto">
            {t("availability.observed", {
              count: summary.observedChecks + "/" + summary.expectedChecks,
            })}
          </span>
        )}
      </div>
      <div className="grid min-h-16 content-center gap-1 rounded-lg bg-slate-50 px-3 py-2 text-xs text-slate-600">
        <div className="flex flex-wrap justify-between gap-x-3 gap-y-1 tabular-nums">
          <span>{range}</span>
          <span>{extra}</span>
        </div>
        <div className="flex flex-wrap justify-between gap-x-3 gap-y-1">
          <strong
            className={
              slot.state === "failure" || slot.state === "offline"
                ? "text-rose-700"
                : "text-slate-800"
            }
          >
            {result}
          </strong>
          {checked && <span className="tabular-nums">{checked}</span>}
          {slot.model && summary.mixedEpoch && (
            <span className="break-all">{slot.model}</span>
          )}
        </div>
      </div>
    </section>
  );
}
