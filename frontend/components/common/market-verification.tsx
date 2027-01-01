"use client";

import * as React from "react";
import { ShieldCheck } from "lucide-react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MarketVerification } from "@/lib/types";

/** Shared between a visible Share and the seller's private listing. A model
 * offer describes the rule, never an individual Share's endorsement. */
export function VerificationBadge({ value, model }: { value?: MarketVerification | null; model?: string }) {
  const { locale } = useLocaleText();
  const zh = locale === "zh-CN";
  const [, tick] = React.useReducer((n) => n + 1, 0);
  React.useEffect(() => {
    if (!value) return;
    const check = () => {
      const left = value.expiresMs - Date.now();
      if (left <= 0) {
        tick();
        return;
      }
      timer = setTimeout(check, Math.min(left, 86400000));
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    check();
    return () => clearTimeout(timer);
  }, [value]);
  if (!model && (!value || Date.now() >= value.expiresMs)) return null;
  const label = zh ? "本站核验" : "Verified";
  return (
    <span
      className="relative z-[1] inline-flex shrink-0 align-middle"
      onClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <InfoHint
        label={zh ? "核验说明" : "Verification details"}
        trigger={
          <span className="inline-flex items-center gap-1 rounded-md bg-sky-50 px-1.5 py-1 text-[11px] font-semibold leading-4 text-sky-800 ring-1 ring-inset ring-sky-200">
            <ShieldCheck className="size-3.5" aria-hidden />
            {/* A narrow Share card keeps its header on one row: the icon alone stays. */}
            <span className="@max-[15rem]/header:sr-only">{label}</span>
          </span>
        }
      >
        <span className="grid max-h-[min(22rem,50dvh)] gap-1.5 overflow-auto whitespace-normal break-words text-left">
          <strong>{zh ? "本站 Router Owner 已核验来源" : "Source reviewed by this Router’s owner"}</strong>
          <span className="break-all">
            {zh ? "仅适用于 " : "Applies only to "}
            {value?.models.join(" · ") || model}
          </span>
          <span>
            {value?.explanation ||
              (zh
                ? "这个组合只接收本站逐张核验的 Share。"
                : "Every Share in this offer requires a separate site review.")}
          </span>
          {value && (
            <span>
              {zh ? "有效至 " : "Valid until "}
              {new Date(value.expiresMs).toLocaleString(locale)}
            </span>
          )}
          <span className="text-slate-600">
            {zh
              ? "本站人工核验，不代表模型厂商认证。"
              : "Reviewed locally. The model vendor has not certified this listing."}
          </span>
        </span>
      </InfoHint>
    </span>
  );
}
