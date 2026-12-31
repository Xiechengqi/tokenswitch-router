"use client";

import type * as React from "react";
import { Drawer } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { clientDisplayName, type OnlineListing } from "@/lib/online-client-market";
import Link from "next/link";
import { UserRound } from "lucide-react";
import { InfoHint } from "@/components/common/info-hint";
import { ClientOnlineHeatmap } from "@/components/dashboard/client-online-heatmap";
import { drawerDialogClassName } from "@/components/dashboard/share-dashboard-utils";
import { ShareButton } from "@/components/market/daily/share-button";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { providerRankingHref } from "@/lib/dashboard-nav";
import { ClientAiReachStatus } from "./client-ai-reach";
import { ClientSellerRecord } from "./seller-record-block";
import { ClientEgressLine, ClientHardware, ClientReliability, useListingPrice } from "./online-shop";

export function ClientDetailDrawer({
  listing,
  shareOpen,
  onClose,
  action,
}: {
  listing: OnlineListing;
  shareOpen: boolean;
  onClose: () => void;
  action: React.ReactNode;
}) {
  const { t } = useLocaleText();
  const priceOf = useListingPrice();
  const terms = priceOf(listing);
  const publicTerms = listing.owned ? priceOf({ ...listing, owned: false }) : terms;
  const section = "grid gap-2";
  // Same as the Share seat drawer headings (buyer-catalog.tsx).
  const label = "text-xs font-semibold uppercase text-slate-500";
  return (
    <Drawer.Backdrop isOpen onOpenChange={(open) => !open && onClose()}>
      <Drawer.Content placement="right">
        <Drawer.Dialog className={drawerDialogClassName}>
          <Drawer.CloseTrigger />
          <Drawer.Header>
            <div className="flex min-w-0 flex-wrap items-center gap-2 pr-10">
              <Drawer.Heading className="min-w-0 truncate text-base">{clientDisplayName(listing)}</Drawer.Heading>
              <ShareButton
                href={"/client-market/?" + new URLSearchParams({ focus: listing.installationId })}
                text={clientDisplayName(listing) + " · " + publicTerms.price + (publicTerms.monthly ? t("online.perMonth") : "")}
              />
            </div>
          </Drawer.Header>
          <Drawer.Body className="min-h-0 overflow-y-auto">
            <div className="grid gap-6">
              <p className="text-sm leading-6 text-muted-foreground">
                {t("workspace.setup")}
                {shareOpen && <a className="block text-accent hover:underline focus-visible:outline-offset-[-2px]" href="/share-market/">{t("workspace.direct")}</a>}
              </p>
              <section className={section}>
                <div className="flex min-w-0 items-center gap-1">
                  <h3 className={label}>{t("clientMarket.detail.egress")}</h3>
                  <InfoHint className="normal-case">{t("clientMarket.detail.egressHint")}</InfoHint>
                </div>
                <ClientEgressLine listing={listing} emphasize />
                <ClientAiReachStatus reach={listing.aiReach} mode="detail" />
              </section>
              <section className={section}>
                <h3 className={label}>{t("clientMarket.detail.reliability")}</h3>
                <ClientReliability listing={listing} inline />
                <ClientOnlineHeatmap installationId={listing.installationId} />
              </section>
              <section className={section}>
                <h3 className={label}>{t("clientMarket.shop.summarySpecs")}</h3>
                <ClientHardware listing={listing} />
              </section>
              {listing.sellerEmail ? (
                <section className={section}>
                  <h3 className={label}>{t("clientMarket.detail.seller")}</h3>
                  <p className="flex min-w-0 items-center gap-2 text-sm">
                    <UserRound className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                    <span className="min-w-0 break-all font-medium">{listing.sellerEmail}</span>
                    <ViolationBadge count={listing.violations30d} />
                  </p>
                  {listing.providerId ? (
                    <Link className="w-fit text-sm text-accent hover:underline" href={providerRankingHref(listing.providerId)}>
                      {t("clientMarket.detail.sellerRank")}
                    </Link>
                  ) : null}
                  <ClientSellerRecord record={listing.rentalRecord} />
                </section>
              ) : null}
            </div>
          </Drawer.Body>
          <div className="flex shrink-0 flex-wrap items-end justify-between gap-3 border-t border-border bg-card pt-4">
            <div className="min-w-0">
              <strong className="text-lg tabular-nums">{terms.price}</strong>
              {terms.monthly ? <span className="text-xs text-muted-foreground">{t("online.perMonth")}</span> : null}
              {terms.term ? <p className="text-xs text-muted-foreground">{terms.term}</p> : null}
              {terms.monthly && listing.trialHours > 0 && <p className="text-xs leading-5 text-slate-700">{t("workspace.trialStart")}</p>}
            </div>
            {action}
          </div>
        </Drawer.Dialog>
      </Drawer.Content>
    </Drawer.Backdrop>
  );
}
