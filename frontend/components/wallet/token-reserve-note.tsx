"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { formatUnitsCentsDown, type TokenReserve } from "@/lib/market-wallet-money";

export function tokenReserveText(t: ReturnType<typeof useLocaleText>["t"], reserve?: TokenReserve | null) {
  if (!reserve) return "";
  const { runningOrders: n, setAsideUnits } = reserve;
  return t(n === 1 ? "marketWallet.tokenReserveOne" : "marketWallet.tokenReserveMany", {
    n, amount: formatUnitsCentsDown(setAsideUnits),
  });
}

export function TokenReserveNote({ reserve }: { reserve?: TokenReserve | null }) {
  const { t } = useLocaleText();
  const text = tokenReserveText(t, reserve);
  return text ? <p className="min-w-0 text-xs leading-5 text-slate-600 [overflow-wrap:anywhere]">{text}</p> : null;
}
