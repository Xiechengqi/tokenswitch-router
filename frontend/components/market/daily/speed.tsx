"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";
import { modelName } from "../token/model-groups";
import { firstToken, outputRate, seconds } from "../token/speed";
import { label, sub, useWords } from "./common";
import { ownLimitText, routerPerformance, serviceFailure } from "./messages";
import type { Offer, Speed, Words } from "./model";

export function Slow() {
  const w = useWords();
  return <span className="text-xs font-medium text-amber-800">{w("比同类慢", "Slower than peers")}</span>;
}

/** Enough calls for a success rate can still lack the streamed ones that time a first token. */
const noSpeed = (speed: Speed | null | undefined, w: Words) =>
  speed?.successMilli != null ? w("暂无速度", "No speed data yet") : w("调用还少，暂无速度", "Too few calls for speed data");

type Props = { speed?: Speed | null; showModel?: boolean };

export function SpeedLine({ speed, showModel, shop, personal, failures, ownLimits }: Props & {
  shop?: boolean;
  personal?: boolean;
  failures?: Offer["failures"];
  ownLimits?: number;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const limits = ownLimitText(ownLimits, !!personal, w);
  if (personal && !speed && !limits) return null;
  const first = speed?.firstMsP50;
  const success = speed?.successMilli;
  const model = showModel && speed?.model ? modelName(speed.model) : null;
  const text = [
    personal && w("我近 7 天", "My last 7 days"),
    success != null && w(`成功 ${success / 10}%`, `${success / 10}% success`),
    first != null ? firstToken(t, first) : !personal && noSpeed(speed, w),
    failures && speed?.tokensPerSecP50 != null && outputRate(t, speed.tokensPerSecP50),
  ].filter(Boolean).join(" · ");
  return (
    <span className={cn(sub, "flex min-w-0 items-baseline gap-x-1.5 tabular-nums", shop ? "order-6 col-span-full -mt-3 lg:mt-0" : "flex-wrap wrap-anywhere")}>
      <span className={shop ? "max-w-full shrink-0 truncate" : "min-w-0"} title={text}>{text}</span>
      {model && <span className={shop ? "truncate" : undefined} title={model}>{model}</span>}
      {!shop && speed?.slow && <Slow />}
      {failures?.map(failure => (
        <span key={failure.code} className="min-w-0 text-amber-800">{serviceFailure(failure, w)}</span>
      ))}
      {limits && <span className="min-w-0 text-slate-600">{limits}</span>}
    </span>
  );
}

export function SpeedDetails({ speed }: Props) {
  const w = useWords();
  const { t } = useLocaleText();
  const first = speed?.firstMsP50;
  const rate = speed?.tokensPerSecP50;
  const performance = routerPerformance(speed, w);
  return (
    <section className="grid min-w-0 gap-1 wrap-anywhere tabular-nums">
      <h4 className={label}>{w("请求表现", "Request performance")}</h4>
      {performance && <p>{performance}</p>}
      <p>{[
        !performance && speed?.successMilli != null && w(`成功 ${speed.successMilli / 10}%`, `${speed.successMilli / 10}% success`),
        speed?.model && w(`最常用模型 ${modelName(speed.model)}`, `Most used model ${modelName(speed.model)}`),
        first == null ? noSpeed(speed, w)
          : w(`首字中位数 ${seconds(t, first)}`, `Median first token ${seconds(t, first)}`),
        rate != null && w(`输出速度中位数 ${outputRate(t, rate)}`, `Median output ${outputRate(t, rate)}`),
      ].filter(Boolean).join(" · ")}</p>
      <p className={sub}>{w("由卖家的设备上报，近 7 天。", "Reported by the seller’s device over the last 7 days.")}</p>
    </section>
  );
}
