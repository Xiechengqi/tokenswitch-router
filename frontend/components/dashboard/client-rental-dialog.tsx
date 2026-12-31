"use client";

import * as React from "react";
import { Modal } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getCurrentClientSellerItems } from "@/lib/client-seller-summary";
import { getOnlineListing, onlineMarketError, type OnlineListing, type OnlineSellerItem } from "@/lib/online-client-market";
import { ClientTerminationDialog, LazySellerWorkspace } from "./client-market/lazy-dialogs";
import { MyClientRentals } from "./client-market/my-rentals";

export function ClientRentalDialog({
  mode,
  title,
  installationId,
  name,
  highlightId,
  withTenantCard,
  onClose,
}: {
  mode: "manage" | "mine";
  title: string;
  installationId: string;
  name: string;
  highlightId: string | null;
  /** The owner rents their own Client: show its rental card below the seller tools. */
  withTenantCard: boolean;
  onClose: () => void;
}) {
  const [termination, setTermination] = React.useState<string | null>(null);
  return (
    <>
      <Modal.Backdrop isOpen onOpenChange={(next) => !next && onClose()}>
        <Modal.Container placement="center" className="p-0 sm:p-4">
          <Modal.Dialog className="light flex h-dvh w-full max-w-none flex-col overflow-hidden rounded-none bg-card text-card-foreground sm:h-auto sm:max-h-[calc(100dvh-2rem)] sm:max-w-[30rem] sm:rounded-2xl">
            <Modal.CloseTrigger />
            <Modal.Header>
              <div className="min-w-0 pr-8">
                <Modal.Heading>{title}</Modal.Heading>
                <p className="mt-1 truncate text-xs text-muted-foreground" title={name}>{name}</p>
              </div>
            </Modal.Header>
            <Modal.Body className="grid min-h-0 min-w-0 flex-1 content-start gap-4 overflow-y-auto overscroll-contain">
              {mode === "manage" ? (
                <>
                  <SellerTools installationId={installationId} onTerminationOpen={setTermination} />
                  {withTenantCard ? (
                    <MyClientRentals onEnter={onClose} revision={0} highlightId={null} installationId={installationId} onTerminationOpen={setTermination} />
                  ) : null}
                </>
              ) : (
                <TenantRental onEnter={onClose} installationId={installationId} highlightId={highlightId} onTerminationOpen={setTermination} />
              )}
            </Modal.Body>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
      {termination && <ClientTerminationDialog terminationId={termination} onClose={() => setTermination(null)} />}
    </>
  );
}

function SellerTools({ installationId, onTerminationOpen }: { installationId: string; onTerminationOpen: (id: string) => void }) {
  const { t } = useLocaleText();
  const [listings, setListings] = React.useState<OnlineListing[]>([]);
  const [items, setItems] = React.useState<OnlineSellerItem[]>([]);
  const [loaded, setLoaded] = React.useState(false);
  const [error, setError] = React.useState("");
  const [version, reload] = React.useReducer((n: number) => n + 1, 0);
  React.useEffect(() => {
    const control = new AbortController();
    void Promise.all([
      getOnlineListing(installationId, control.signal),
      getCurrentClientSellerItems({ installationId, signal: control.signal }),
    ])
      .then(([listing, seller]) => {
        if (control.signal.aborted) return;
        setListings(listing ? [listing] : []);
        setItems(seller);
        setError("");
        setLoaded(true);
      })
      .catch((cause) => {
        if (control.signal.aborted) return;
        setError(onlineMarketError(cause, t));
        setLoaded(true);
      });
    return () => control.abort();
  }, [installationId, version]);
  if (error) return <p role="alert" className="text-sm text-destructive">{error}</p>;
  return (
    <LazySellerWorkspace
      listings={listings}
      items={items}
      record={listings[0]?.rentalRecord}
      loaded={loaded}
      addOpen={false}
      initialInstallation={null}
      onAddOpen={() => undefined}
      onAddClose={() => undefined}
      onChanged={reload}
      onTerminationOpen={onTerminationOpen}
      installationId={installationId}
    />
  );
}

function TenantRental({
  onEnter,
  installationId,
  highlightId,
  onTerminationOpen,
}: {
  onEnter: () => void;
  installationId: string;
  highlightId: string | null;
  onTerminationOpen: (id: string) => void;
}) {
  const { t } = useLocaleText();
  const [count, setCount] = React.useState<number | null>(null);
  return (
    <>
      <MyClientRentals onEnter={onEnter}
        revision={0}
        highlightId={highlightId}
        installationId={installationId}
        onTerminationOpen={onTerminationOpen}
        onLoaded={setCount}
      />
      {count === 0 ? (
        <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          {t("clientRentals.mineEmpty")}
        </p>
      ) : null}
    </>
  );
}
