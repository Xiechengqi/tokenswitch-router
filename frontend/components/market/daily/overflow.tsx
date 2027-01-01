"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog, field, useData, type Catalog } from "../token/common";
import { modelName } from "../token/model-groups";
import { priceBadge } from "../token/pricing";
import { KeyConsent } from "../token/trial";
import { choice, chosen, daily, DailyBuyer, label, Notice, other, sub, useTask, useWords } from "./common";
import { continuationReason, outageDefault, overflowLimit, overflowPrices, unsoldModels, type Subscription } from "./model";

export function OverflowSettings({ s, close, done }: { s: Subscription; close: () => void; done: () => void }) {
  const { t } = useLocaleText();
  const { tokenPaused } = React.useContext(DailyBuyer);
  const w = useWords();
  const { busy, run, error } = useTask();
  const [saved] = React.useState(s.overflow!);
  const [enabled, enable] = React.useState(!!saved.limitUsd || !!continuationReason(s));
  const [outage, setOutage] = React.useState(outageDefault(saved));
  const [account, setAccount] = React.useState(outageDefault(saved, "account"));
  const [amount, setAmount] = React.useState(String(saved.limitUsd ?? 5));
  const [consent, agree] = React.useState(false);
  const limit = enabled ? overflowLimit(amount) : null;
  const dirty = (saved.limitUsd ?? null) !== limit || enabled !== !!saved.limitUsd
    || (enabled && (outage !== outageDefault(saved) || account !== outageDefault(saved, "account")));
  const creating = enabled && !saved.limitUsd;
  const market = useData<Catalog>(tokenPaused ? null : "models");
  const unsold = unsoldModels(s.models, market.data?.models);
  const prices = overflowPrices(s.models, market.data?.models);
  const save = () => run(async () => {
    await daily(`me/subscriptions/${s.id}/overflow`, "PUT", {
      limitUsd: limit, outage, account, revision: saved.revision, acceptPaidThirdParty: consent,
    });
    done();
  });
  return (
    <Dialog title={t("shareMarket.overflow.title")} subtitle={s.shareName ?? s.id} dirty={dirty} close={() => { if (!busy) close(); }}
      footer={<Button variant="primary" className="min-h-11 px-6 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onPress={() => void save()}
        isDisabled={busy || !dirty || (enabled && (!!tokenPaused || !limit)) || (creating && !consent)}>{t("common.save")}</Button>}>
      {tokenPaused && <Alert status="warning">{t(`shareMarket.overflow.why.${tokenPaused}`)}</Alert>}
      <div className="flex flex-wrap gap-2">
        {[false, true].map((on) => (
          <button key={String(on)} type="button" disabled={busy || (on && !!tokenPaused)} aria-pressed={enabled === on} className={choice + (enabled === on ? chosen : other)} onClick={() => enable(on)}>
            {t(on ? "shareMarket.overflow.continue" : "shareMarket.overflow.stop")}
          </button>
        ))}
      </div>
      {!tokenPaused && <p className={sub}>
        {t("shareMarket.overflow.price")}
        {prices.length > 0 && " " + t("shareMarket.overflow.priceNow", { prices: prices.map((p) => `${modelName(p.model)} ${priceBadge(p.ppm, w)}`).join(", ") })}
      </p>}
      {!tokenPaused && enabled && (saved.outOfBalance || unsold.length > 0) && (
        <Notice compact title={t(saved.outOfBalance ? "shareMarket.overflow.why.balance" : "shareMarket.overflow.why.unsold", { models: unsold.map(modelName).join(", ") })} />
      )}
      {!tokenPaused && enabled && <>
        <label className="flex min-h-9 cursor-pointer items-center gap-2 text-sm text-slate-900">
          <input type="checkbox" className="size-4 shrink-0 border-input" disabled={busy} checked={outage} onChange={(e) => setOutage(e.target.checked)} />
          {t("shareMarket.overflow.outage")}
        </label>
        <label className="flex min-h-9 cursor-pointer items-center gap-2 text-sm text-slate-900">
          <input type="checkbox" className="size-4 shrink-0 border-input" disabled={busy} checked={account} onChange={(e) => setAccount(e.target.checked)} />
          {t("shareMarket.overflow.account")}
        </label>
        <div className="grid gap-2">
          <span className={label}>{t("shareMarket.overflow.limit")}</span>
          <div className="flex flex-wrap items-center gap-2">
            {[5, 10, 20].map((value) => (
              <button key={value} type="button" disabled={busy} aria-pressed={limit === value} className={choice + (limit === value ? chosen : other)} onClick={() => setAmount(String(value))}>${value}</button>
            ))}
            <label className="flex min-w-0 items-center gap-1 text-sm">
              $<input className={field + " w-28"} aria-label={t("shareMarket.overflow.custom")} inputMode="numeric" value={amount} maxLength={8}
                disabled={busy} aria-invalid={!limit} onChange={(e) => setAmount(e.target.value)} />
            </label>
          </div>
          {!limit && <p className="text-xs text-rose-800">{t("shareMarket.overflow.invalid")}</p>}
          <p className={sub}>{t(outage || account ? "shareMarket.overflow.shared" : "shareMarket.overflow.reset")}</p>
        </div>
        {creating && <KeyConsent consent={consent} agree={agree} busy={busy} />}
      </>}
      {error && <Alert status="danger">{error}</Alert>}
    </Dialog>
  );
}
