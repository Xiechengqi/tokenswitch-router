import { priceText, type Burn } from "../actual-price";
import { cost, missingQuota, money, PERIOD, planName, WHOLE, type Term, type Item, type Pool, type Words } from "./model";
import { offerParams, poolParams } from "./route";

export const discountText = (rate: number, w: Words, burn?: Burn) => priceText(rate * 1000, burn, w);

type Listing = Pick<Item, "id" | "whole" | "rateMilli" | "subscriptionLevel" | "providerIdentity" | "providerType" | "burnMilli" | "source" | "fixedModel">;

export function offerShare(item: Listing, amount: number, w: Words, days: Term = PERIOD) {
  const name = planName(item, w).replace(/\s+/g, " ");
  const price = money(cost(item.whole ? WHOLE : amount, item.rateMilli, item.whole ? PERIOD : days));
  const discount = discountText(item.rateMilli, w, item.burnMilli);
  const text = item.whole
    ? w(`${name} 整租，30 天 ${price}`, `${name}, whole Share for 30 days: ${price}`)
    : w(`${name}，每天 $${amount} 额度，${days} 天 ${price}（${discount}）`, `${name}, $${amount} a day for ${days} days: ${price} (${discount})`);
  return { text, href: "/share-market/?" + offerParams(item, amount, days) };
}

export function poolShare(pool: Pool, amount: number, deadline: string, w: Words) {
  const name = pool.subscriptionLevel;
  const price = money(cost(amount, pool.rateMilli));
  const discount = discountText(pool.rateMilli, w);
  const first = w(
    `${name} 拼团，${discount}：每天 $${amount} 额度，30 天 ${price}。`,
    `${name} group, ${discount}. $${amount} a day for 30 days: ${price}.`,
  );
  const missing = missingQuota(pool);
  const room = pool.availableDailyUsd;
  const second = pool.status === "reached"
    ? w(`已成团，还能加入 $${room}/天，车主须在 ${deadline} 前上线。`, `Target met. $${room} a day left. Delivery due by ${deadline}.`)
    : w(`还差 $${missing}/天 成团，${deadline} 前。没成团全额退。`, `Needs $${missing} a day more by ${deadline}. Nothing is charged if it fails.`);
  return { text: first + "\n" + second, href: "/share-market/?" + poolParams(pool.id) };
}
