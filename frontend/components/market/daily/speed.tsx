"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";
import { modelName } from "../token/model-groups";
import { firstToken, outputRate, seconds } from "../token/speed";
import { label, sub, useWords } from "./common";
import type { Offer, Speed, Words } from "./model";

export function Slow() {
  const w = useWords();
  return <span className="text-xs font-medium text-amber-800">{w("比同类慢", "Slower than peers")}</span>;
}

/** Enough calls for a success rate can still lack the streamed ones that time a first token. */
const noSpeed = (speed: Speed | null | undefined, w: Words) =>
  speed?.successMilli != null ? w("暂无速度", "No speed data yet") : w("调用还少，暂无速度", "Too few calls for speed data");

type Props = { speed?: Speed | null; showModel?: boolean };

export function SpeedLine({ speed, showModel, shop, personal, failures }: Props & {
  shop?: boolean;
  personal?: boolean;
  failures?: Offer["failures"];
}) {
  const w = useWords();
  const { t } = useLocaleText();
  if (personal && !speed) return null;
  const first = speed?.firstMsP50;
  const success = speed?.successMilli;
  const model = showModel && speed?.model ? modelName(speed.model) : null;
  const failure = failures?.[0];
  const text = [
    personal && w("我近 7 天", "My last 7 days"),
    success != null && w(`成功 ${success / 10}%`, `${success / 10}% success`),
    first != null ? firstToken(t, first) : !personal && noSpeed(speed, w),
    failures && speed?.tokensPerSecP50 != null && outputRate(t, speed.tokensPerSecP50),
  ].filter(Boolean).join(" · ");
  return (
    <span className={cn(sub, "flex min-w-0 items-baseline gap-x-1.5 tabular-nums", shop ? "order-6 col-span-full -mt-3 lg:mt-0" : "flex-wrap wrap-anywhere")}>
      <span className={shop ? "max-w-full shrink-0 truncate" : undefined} title={text}>{text}</span>
      {model && <span className={shop ? "truncate" : undefined} title={model}>{model}</span>}
      {!shop && speed?.slow && <Slow />}
      {failure && (
        <span className="text-amber-800">
          {failure.code === "429"
            ? w(`429 上游限流 ${failure.count} 次`, `429 upstream rate limits × ${failure.count}`)
            : w(`5xx 上游报错 ${failure.count} 次`, `5xx upstream errors × ${failure.count}`)}
        </span>
      )}
    </span>
  );
}

export function SpeedDetails({ speed }: Props) {
  const w = useWords();
  const { t } = useLocaleText();
  const first = speed?.firstMsP50;
  const rate = speed?.tokensPerSecP50;
  const success = speed?.successMilli;
  return (
    <section className="grid min-w-0 gap-1 wrap-anywhere tabular-nums">
      <h4 className={label}>{w("请求表现", "Request performance")}</h4>
      <p>{[
        speed?.model && w(`最常用模型 ${modelName(speed.model)}`, `Most used model ${modelName(speed.model)}`),
        first == null ? noSpeed(speed, w)
          : w(`首字中位数 ${seconds(t, first)}`, `Median first token ${seconds(t, first)}`),
        rate != null && w(`输出速度中位数 ${outputRate(t, rate)}`, `Median output ${outputRate(t, rate)}`),
      ].filter(Boolean).join(" · ")}</p>
      {speed && <p>{w(`所有模型共 ${speed.samples} 次请求`, `${speed.samples} requests across all models`)}
        {success != null && w(` · 成功率 ${success / 10}%`, ` · ${success / 10}% success`)}</p>}
      <p className={sub}>{w("由卖家的设备上报，近 7 天。", "Reported by the seller’s device over the last 7 days.")}</p>
    </section>
  );
}
