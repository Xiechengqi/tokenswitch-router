"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { UserX } from "lucide-react";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { api, date, muted, useAction, useData, useWords, type Order } from "./common";

type Seller = { id: string; name: string; official: boolean };
type Avoided = {
  limit: number;
  items: (Seller & { createdMs: number })[];
  seller: (Seller & { avoided: boolean }) | null;
};

const PATH = "me/avoided-sellers";

function useSellerName() {
  const { t } = useLocaleText();
  return (s: Seller) => (s.official ? t("providers.officialName") : s.name);
}

/** Who served the buyer's order, and whether they may serve the next one. */
export function OrderSeller({ o, refresh }: { o: Order; refresh?: () => void }) {
  const w = useWords();
  const nameOf = useSellerName();
  const { run, busy, error } = useAction();
  const query = "?order=" + encodeURIComponent(o.id);
  // A running order can still move to another seller.
  const loaded = useData<Avoided>(o.status === "active" ? null : PATH + query).data;
  const [changed, setChanged] = React.useState<Avoided>();
  const seller = (changed ?? loaded)?.seller;
  if (!seller) return null;
  const name = nameOf(seller);
  const toggle = () =>
    run(async () => {
      try {
        setChanged(
          seller.avoided
            ? await api<Avoided>(PATH + "/" + encodeURIComponent(seller.id) + query, "DELETE")
            : await api<Avoided>(PATH, "POST", { orderId: o.id }),
        );
      } catch (e) {
        if (e instanceof ApiError && e.code === "token_avoided_seller_limit")
          throw new Error(
            w("最多排除 20 个卖家，请先恢复一个。", "You can stop using up to 20 sellers. Restore one first."),
          );
        throw e;
      }
      refresh?.();
    });
  return (
    <div className="grid min-w-0 gap-2">
      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-2.5">
        <p className="flex min-w-0 flex-1 basis-40 items-baseline gap-2 text-sm">
          <span className="shrink-0 text-xs text-slate-600">{w("卖家", "Seller")}</span>
          <span className="truncate font-medium text-slate-900" title={name}>
            {name}
          </span>
        </p>
        <Button size="sm" variant="outline" className="h-9 shrink-0" isDisabled={busy} onPress={toggle}>
          {seller.avoided ? w("恢复", "Restore") : w("不再用这个卖家", "Stop using this seller")}
        </Button>
        <p className={"basis-full " + muted}>
          {seller.avoided
            ? w(
                "已不再用这个卖家。进行中的对话会换到别的卖家，第一次请求可能没有缓存优惠。",
                "You've stopped using this seller. Ongoing conversations move to another one, and the first request may miss the cache discount.",
              )
            : w(
                "以后的请求不再派给他们，对所有 Key 生效。只有他们在卖的模型会买不到。",
                "New requests won't go to them, on any of your keys. Models only they sell will be unavailable.",
              )}
        </p>
      </div>
      {error ? <Alert status="danger">{error}</Alert> : null}
    </div>
  );
}

/** Every seller the buyer stopped using. Absent when there are none. */
export function AvoidedSellers({ version, refresh }: { version: number; refresh: () => void }) {
  const w = useWords();
  const nameOf = useSellerName();
  const { run, busy, error } = useAction();
  const items = useData<Avoided>(PATH, version).data?.items;
  if (!items?.length) return null;
  return (
    <DetailRows>
      <DetailDisclosure
        icon={UserX}
        title={w("不再用的卖家", "Sellers you've stopped using")}
        hint={w(`${items.length} 个`, String(items.length))}
      >
        <ul className="divide-y divide-slate-200 border-t border-slate-200">
          {items.map((s) => {
            const name = nameOf(s);
            return (
              <li key={s.id} className="flex min-w-0 items-center gap-3 py-2.5 last:pb-0">
                <span className="grid min-w-0 flex-1 text-xs leading-5 text-slate-600">
                  <span className="truncate text-sm font-medium text-slate-900" title={name}>
                    {name}
                  </span>
                  <span className="tabular-nums">{date(s.createdMs)}</span>
                </span>
                <Button
                  size="sm"
                  variant="outline"
                  className="h-9 shrink-0"
                  isDisabled={busy}
                  aria-label={w(`恢复 ${name}`, `Restore ${name}`)}
                  onPress={() =>
                    run(async () => {
                      await api(PATH + "/" + encodeURIComponent(s.id), "DELETE");
                      refresh();
                    })
                  }
                >
                  {w("恢复", "Restore")}
                </Button>
              </li>
            );
          })}
        </ul>
        {error ? <Alert status="danger">{error}</Alert> : null}
      </DetailDisclosure>
    </DetailRows>
  );
}
