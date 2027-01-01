"use client";
import { requestWorkspace } from "@/lib/client-workspace";
/*
 * The rental button on a home-board Client card. One button, three faces:
 *   - "Manage rental": the owner of a listed or rented Client. Opens the seller
 *     tools for this one Client (terms, pause, unlist, reclaim).
 *   - "My rental": the tenant. Opens the rental card (console, end, after trial).
 *   - "Rent": any other signed-in user while the Client is listed and free.
 *     Opens checkout.
 * Everyone else sees no button. Every face works in a dialog on the board; none
 * of them leaves for the Client market.
 */
import * as React from "react";
import { toast } from "@heroui/react";
import { KeyRound, Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import type { MessageKey } from "@/lib/i18n";
import {
  getOnlineListing,
  onlineMarketError,
  type OnlineListing,
} from "@/lib/online-client-market";
import type { ClientRentalMode } from "@/lib/client-rental-mode";
import type { DashboardClient } from "@/lib/types";
import { onlineListingRentable } from "./client-market/host-utils";
import { ClientCheckout, preloadClientCheckout, preloadSellerWorkspace, rentalRegions } from "./client-market/lazy-dialogs";

const [ClientRentalDialog, preloadRental] = lazyModule(
  async () => (await import("./client-rental-dialog")).ClientRentalDialog,
  { regions: rentalRegions },
);

const LABEL: Record<ClientRentalMode, MessageKey> = {
  manage: "clientRentals.manage",
  mine: "clientRentals.mine",
  rent: "clientRentals.rent",
};

export function ClientRentalButton({
  client,
  mode,
  name,
  className,
}: {
  client: DashboardClient;
  mode: ClientRentalMode;
  /** The card's identity, shown under the dialog title. */
  name: string;
  className?: string;
}) {
  const { t } = useLocaleText();
  const installationId = client.installation.id;
  const [open, setOpen] = React.useState<{ mode: "manage" | "mine"; highlightId: string | null } | null>(null);
  const [rent, setRent] = React.useState<{ listing: OnlineListing } | null>(null);
  const [loading, setLoading] = React.useState(false);
  const controlId = client.rental?.controlId;
  const selfRental = mode === "manage" && !!client.rental?.selfRental;

  async function press() {
    if (mode !== "rent") {
      setOpen({ mode, highlightId: null });
      return;
    }
    if (loading) return;
    setLoading(true);
    try {
      // The board does not carry the listing; checkout needs its current revision.
      const listing = await getOnlineListing(installationId);
      if (!listing || !onlineListingRentable(listing)) toast.danger(t("clientRentals.rentUnavailable"));
      else setRent({ listing });
    } catch (cause) {
      toast.danger(onlineMarketError(cause, t));
    } finally {
      setLoading(false);
    }
  }

  return (
    <>
      {controlId && client.canOpenClientConsole ? (
        <button type="button" data-no-row-drawer className={className}
          onClick={event => { event.stopPropagation(); requestWorkspace(controlId); }}>
          {t("online.console")}
        </button>
      ) : null}
      <button
        type="button"
        data-no-row-drawer
        aria-label={t(LABEL[mode])}
        aria-haspopup="dialog"
        {...preloadOnIntent(mode === "rent" ? preloadClientCheckout : () => {
          preloadRental();
          if (mode === "manage") preloadSellerWorkspace();
        })}
        disabled={loading}
        onClick={(event) => {
          event.stopPropagation();
          void press();
        }}
        className={className}
      >
        {loading ? (
          <Loader2 className="h-3 w-3 animate-spin motion-reduce:animate-none" aria-hidden />
        ) : (
          <KeyRound className="h-3 w-3" aria-hidden />
        )}
        <span>{t(LABEL[mode])}</span>
      </button>
      {rent ? (
        <ClientCheckout
          authenticated
          listings={[rent.listing]}
          request={rent}
          onReceipt={(leaseId, state) => {
            setRent(null);
            toast.success(t(state === "starting" ? "clientMarket.mine.orderOpening" : "clientMarket.mine.ordered"));
            setOpen({ mode: "mine", highlightId: leaseId });
          }}
        />
      ) : null}
      {open ? (
        <ClientRentalDialog
          mode={open.mode}
          title={t(LABEL[open.mode])}
          installationId={installationId}
          name={name}
          highlightId={open.highlightId}
          withTenantCard={selfRental}
          onClose={() => setOpen(null)}
        />
      ) : null}
    </>
  );
}
