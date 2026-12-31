"use client";
/* The routing table of a seller: the models they sell on the left, and on the
 * right the Shares of one in the order that takes new conversations. Listing,
 * settings, income and what stops a Share are all part of its row. */
import * as React from "react";
import { Alert } from "@heroui/react";
import { VerificationBadge } from "@/components/common/market-verification";
import { cn } from "@/lib/utils";
import { Empty, heading, modelName, muted, useWords, type Supply } from "./common";
import { ModelButton, ModelTable, PaneHeader, SideButton, Split, usePicked, useRoutes, type RowExtra } from "./route-table";
import type { RouteTableRow } from "./route-table-model";
import { sellingModels, type SellingModel } from "./selling-models";
import { BlockedCard, ListedCard, ListingBar, ReadyCard, ShareName, type SellerContext } from "./selling-rows";
import { byAvailableRequests, isListed, lead, offerPrice, offersOf, offerText, supplyState } from "./supply-state";

/** Entries that are not models. No model name starts with a sign like this. */
const STUCK = "#stuck";
const OTHER = "#other";
const OPEN = "#open";
const BLOCKED = "#blocked";

const listClass = "@container grid min-w-0 gap-1.5";

function Group({ title, count, children }: { title: string; count: number; children: React.ReactNode }) {
  const id = React.useId();
  return (
    <section aria-labelledby={id} className="grid min-w-0 gap-1.5 border-t border-slate-200 pt-3">
      <h5 id={id} className={heading}>
        {title}
        <span className="ml-1.5 tabular-nums text-slate-400">{count}</span>
      </h5>
      <ul className={listClass}>{children}</ul>
    </section>
  );
}

export function SellingTable({
  groups,
  stuck,
  version,
  seller,
}: {
  groups: Supply[][];
  /** Listed Shares that wait for the seller. */
  stuck: Supply[][];
  version: number;
  seller: SellerContext;
}) {
  const w = useWords();
  const mine = groups.filter(isListed);
  const routes = useRoutes(mine.length ? "me/routing" : null, version);
  const [picked, pick] = usePicked("own");
  // A phone shows either the list or what is picked.
  const [detail, setDetail] = React.useState(false);
  // Without the order the Shares would jump a moment later.
  if (mine.length && !routes.data && !routes.error) return null;
  const { names = {}, nowMs = Date.now() } = routes.data ?? {};
  const models = sellingModels(groups, mine.length ? routes.models : []);
  const rest = groups.filter((list) => !isListed(list));
  const open = rest.filter((list) => list.some((x) => x.available)).sort(byAvailableRequests);
  const blocked = rest.filter((list) => !open.includes(list));
  // Listed, with nothing on sale and nothing to do, such as a grant being removed.
  const other = mine.filter((list) => !stuck.includes(list) && !models.some((x) => x.listed.includes(list)));
  const entries = [
    ...(stuck.length ? [STUCK] : []),
    ...models.map((x) => x.model),
    ...(other.length ? [OTHER] : []),
    ...(open.length ? [OPEN] : []),
    ...(blocked.length ? [BLOCKED] : []),
  ];
  const shown = entries.includes(picked) ? picked : entries[0];
  const model = models.find((x) => x.model === shown);
  const aside = entries.length > 1;
  const back = aside ? () => setDetail(false) : undefined;
  const choose = (id: string) => () => {
    pick(id);
    setDetail(true);
  };
  const states = (list: Supply[][]) =>
    [...new Set(list.map((x) => supplyState(w, lead(x).reason, lead(x)).label))].join(" · ");
  const shares = (n: number) => w(`${n} 个 Share`, n === 1 ? "1 Share" : `${n} Shares`);
  const requirements = w(
    "需要在线、健康、未出租、未公开免费、没有开启「先只给自己用」，且账号类型被市场接受。",
    "A Share must be online, healthy, not rented or free, not kept to yourself, and of an accepted account type.",
  );
  const listing = (list: Supply[]) => (
    <ListedCard key={list[0].shareId} list={list} stuck={stuck.includes(list)} seller={seller} />
  );
  const pane =
    shown === STUCK
      ? {
          title: w("需要处理", "Needs attention"),
          text: w("这些 Share 要你处理后才会继续接单。", "These Shares take orders again once you act."),
          rows: stuck.map(listing),
        }
      : shown === OTHER
        ? {
            title: w("其他挂售", "Other listings"),
            text: w("这些 Share 当前没有在售的模型。", "These Shares have no model on sale now."),
            rows: other.map(listing),
          }
        : shown === OPEN
          ? {
              title: w("可挂售", "Ready to list"),
              text: w("挂售前请确认上游账号允许转售。", "Make sure the upstream account permits resale before listing."),
              rows: open.map((list) => <ReadyCard key={list[0].shareId} list={list} listed={false} seller={seller} />),
            }
          : {
              title: w("暂不可挂售", "Not available"),
              text: requirements,
              rows: blocked.map((list) => <BlockedCard key={list[0].shareId} list={list} seller={seller} />),
            };
  return (
    <section aria-labelledby="tm-routing" className="grid min-w-0 gap-2">
      <h3 id="tm-routing" className={cn(heading, "flex min-h-9 items-center")}>
        {w("Share 路由表", "Share routing")}
        {groups.length ? <span className="ml-1.5 tabular-nums text-slate-400">{groups.length}</span> : null}
      </h3>
      {mine.length ? (
        <p className={muted}>
          {w(
            "新会话从上往下找能接单的 Share。你可以调整自己几个 Share 的先后，不会排到其他卖家前面。成功、失败和冷却是最近 24 小时的次数。",
            "New conversations go to the first Share that can take them. You can order your own Shares, but not ahead of other sellers. Counts cover the last 24 hours.",
          )}
        </p>
      ) : null}
      {routes.error ? <Alert status="danger">{routes.error}</Alert> : null}
      {shown ? (
        <Split
          detail={detail}
          aside={
            aside ? (
              <>
                <ul className="grid min-w-0 gap-0.5">
                  {stuck.length ? (
                    <SideButton
                      on={shown === STUCK}
                      tone="warn"
                      title={w("需要处理", "Needs attention")}
                      text={states(stuck)}
                      onClick={choose(STUCK)}
                    >
                      {stuck.length}
                    </SideButton>
                  ) : null}
                  {models.map((x) => (
                    <ModelEntry
                      key={x.model}
                      x={x}
                      names={names}
                      now={nowMs}
                      on={shown === x.model}
                      onClick={choose(x.model)}
                    />
                  ))}
                  {other.length ? (
                    <SideButton
                      on={shown === OTHER}
                      tone="idle"
                      title={w("其他挂售", "Other listings")}
                      text={states(other)}
                      onClick={choose(OTHER)}
                    >
                      {other.length}
                    </SideButton>
                  ) : null}
                </ul>
                {rest.length ? (
                  <>
                    <h4 className={cn(heading, "px-2.5 pb-1", (stuck.length || models.length) && "pt-3")}>
                      {w("未挂售的 Share", "Shares not listed")}
                    </h4>
                    <ul className="grid min-w-0 gap-0.5">
                      {open.length ? (
                        <SideButton
                          on={shown === OPEN}
                          tone="info"
                          title={w("可挂售", "Ready to list")}
                          text={shares(open.length)}
                          onClick={choose(OPEN)}
                        />
                      ) : null}
                      {blocked.length ? (
                        <SideButton
                          on={shown === BLOCKED}
                          tone="idle"
                          title={w("暂不可挂售", "Not available")}
                          text={shares(blocked.length)}
                          onClick={choose(BLOCKED)}
                        />
                      ) : null}
                    </ul>
                  </>
                ) : null}
              </>
            ) : undefined
          }
        >
          {model ? (
            <ModelPane
              key={model.model}
              x={model}
              names={names}
              now={nowMs}
              stuck={stuck}
              saving={routes.saving}
              save={routes.save}
              back={back}
              seller={seller}
            />
          ) : (
            <div className="grid min-w-0 content-start gap-3">
              <PaneHeader back={back} title={pane.title}>
                {pane.text}
              </PaneHeader>
              <ul className={listClass}>{pane.rows}</ul>
            </div>
          )}
        </Split>
      ) : (
        <Empty>
          {w("还没有可挂售的 Share", "No Shares to list yet")}
          <p className="mt-1 text-xs text-slate-500">{requirements}</p>
        </Empty>
      )}
    </section>
  );
}

function ModelEntry({
  x,
  ...props
}: { x: SellingModel } & Omit<Parameters<typeof ModelButton>[0], "table" | "own" | "children">) {
  const w = useWords();
  const more = x.open.length ? (
    <span className="font-medium text-sky-800">{w(`可挂售 ${x.open.length}`, `${x.open.length} to list`)}</span>
  ) : null;
  if (x.table) return <ModelButton {...props} own table={x.table} children={more} />;
  const s = lead(x.listed[0].filter((row) => row.model === x.model).concat(x.listed[0]));
  const { tone, label } = supplyState(w, s.reason, s);
  return (
    <SideButton on={props.on} onClick={props.onClick} tone={tone} title={modelName(x.model)} full={x.model} text={label}>
      {more}
    </SideButton>
  );
}

function ModelPane({
  x,
  names,
  now,
  stuck,
  saving,
  save,
  back,
  seller,
}: {
  x: SellingModel;
  names: Record<string, string>;
  now: number;
  stuck: Supply[][];
  saving: boolean;
  save: ReturnType<typeof useRoutes>["save"];
  back?: () => void;
  seller: SellerContext;
}) {
  const w = useWords();
  const { model, table } = x;
  const placed = (list: Supply[]) => !!table?.shares.some((row) => row.share === list[0].shareId);
  const waiting = x.listed.filter((list) => !placed(list));
  const extra = ({ share, ppm }: RouteTableRow): RowExtra | undefined => {
    const list = x.listed.find((l) => l[0].shareId === share);
    if (!list) return;
    const s = lead(list);
    const offer = offersOf(list).find((row) => row.model === model && row.selected);
    return {
      title: <ShareName s={s} mark={false} />,
      // Beside the name it would cut the name short.
      mark: (
        <span className="contents max-sm:hidden">
          <VerificationBadge value={s.verification} />
        </span>
      ),
      // Always what the seller receives, also while the offer is away.
      price: offer
        ? offerText(w, { ...offer, requests7d: undefined }, seller.fee)
        : ppm == null
          ? undefined
          : offerPrice(w, ppm, seller.fee),
      children: <ListingBar list={list} model={model} stuck={stuck.includes(list)} seller={seller} />,
    };
  };
  return (
    <div className="grid min-w-0 content-start gap-4">
      {table ? (
        <ModelTable
          table={table}
          names={names}
          now={now}
          own
          back={back}
          busy={saving}
          save={(shares) => void save(table, shares)}
          extra={extra}
        />
      ) : (
        <PaneHeader title={modelName(model)} full={model} back={back}>
          {w(`你的 ${x.listed.length} 个`, `${x.listed.length} yours`)}
        </PaneHeader>
      )}
      {waiting.length ? (
        <ul className={listClass}>
          {waiting.map((list) => (
            <ListedCard key={list[0].shareId} list={list} model={model} stuck={stuck.includes(list)} seller={seller} />
          ))}
        </ul>
      ) : null}
      {x.open.length ? (
        <Group title={w("可挂售", "Ready to list")} count={x.open.length}>
          {x.open.map((list) => (
            <ReadyCard key={list[0].shareId} list={list} model={model} listed={isListed(list)} seller={seller} />
          ))}
        </Group>
      ) : null}
      {x.blocked.length ? (
        <Group title={w("暂不可挂售", "Not available")} count={x.blocked.length}>
          {x.blocked.map((list) => (
            <BlockedCard key={list[0].shareId} list={list} seller={seller} />
          ))}
        </Group>
      ) : null}
    </div>
  );
}
