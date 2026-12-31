"use client";
/*
 * Rental terms a seller sets on a Client listing: a public title, free or
 * monthly, and the free-day limit (free) or trial hours (monthly). Shared by
 * "add listing" and "change terms". A running rental requires a separate choice.
 */
import * as React from "react";
import { Button, Checkbox, Modal, toast } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import {
  onlineMarketError,
  updateOnlineListing,
  type OnlineListing,
  type OnlineSellerItem,
} from "@/lib/online-client-market";
import {
  draftFromListing,
  EMPTY_LISTING_TERMS,
  listingTermsFrom,
  mergeLoadedAccessPolicy,
  type ListingTermsDraft,
} from "./client-listing-terms-draft";
import { useClientPaidAccessPolicy } from "./use-client-paid-access";
import { editPrice } from "./price-changes";
import { cn } from "@/lib/utils";

const numberField =
  "flex h-9 min-w-0 items-center gap-2 rounded-lg border border-input bg-white px-3 text-sm shadow-sm hover:border-slate-300 focus-within:outline focus-within:outline-2 focus-within:outline-offset-[-2px] focus-within:outline-primary";

export function ListingTermsFields({
  draft,
  onChange,
  disabled,
  idPrefix,
  showPricing = true,
  tenantPrice,
  accessPolicyAvailable = false,
  sharedPaidAccess = false,
}: {
  draft: ListingTermsDraft;
  onChange: (next: ListingTermsDraft) => void;
  disabled: boolean;
  idPrefix: string;
  /** Hidden while a paid-listing requirement is being resolved. */
  showPricing?: boolean;
  tenantPrice?: React.ReactNode;
  /** The seller-level policy loaded successfully. */
  accessPolicyAvailable?: boolean;
  /** Another paid listing already uses this same seller-level choice. */
  sharedPaidAccess?: boolean;
}) {
  const { t } = useLocaleText();
  const { paid, term, maxTerm, validTerm, validPrice, validTitle } = listingTermsFrom(draft);
  const set = (patch: Partial<ListingTermsDraft>) => onChange({ ...draft, ...patch });
  return (
    <div className="grid gap-4">
      <label className="grid gap-1.5 text-sm font-medium">
        <span className="flex items-baseline justify-between gap-2">
          {t("clientMarket.listing.title")}
          <span className="text-xs font-normal tabular-nums text-muted-foreground">{[...draft.title.trim()].length}/30</span>
        </span>
        <input
          className={cn(numberField, "font-normal outline-none placeholder:text-muted-foreground/50")}
          value={draft.title}
          maxLength={60}
          disabled={disabled}
          placeholder={t("clientMarket.listing.titlePlaceholder")}
          aria-invalid={!validTitle}
          aria-describedby={`${idPrefix}-title-help`}
          onChange={(event) => set({ title: event.target.value })}
        />
        <span id={`${idPrefix}-title-help`} className={cn("text-xs font-normal", validTitle ? "text-muted-foreground" : "text-danger")}>
          {t(validTitle ? "clientMarket.listing.titleHelp" : "clientMarket.listing.titleError")}
        </span>
      </label>
      <fieldset disabled={disabled}>
        <legend className="mb-2 text-sm font-medium">{t("clientMarket.listing.listingMode")}</legend>
        <div className="grid grid-cols-2 gap-1 rounded-lg bg-secondary p-1">
          {(["free", "monthly"] as const).map((value) => (
            <label key={value} className="min-w-0 cursor-pointer">
              <input
                className="peer sr-only"
                type="radio"
                name={`${idPrefix}-rent-mode`}
                value={value}
                checked={draft.mode === value}
                onChange={() => set({ mode: value })}
              />
              <span className="flex h-9 items-center justify-center rounded-md text-sm font-medium text-muted-foreground peer-checked:bg-card peer-checked:text-foreground peer-checked:shadow-sm peer-focus-visible:ring-2 peer-focus-visible:ring-inset peer-focus-visible:ring-accent peer-disabled:opacity-60">
                {t(value === "free" ? "online.free" : "clientMarket.listing.monthly")}
              </span>
            </label>
          ))}
        </div>
      </fieldset>
      {paid && accessPolicyAvailable ? (
        <fieldset disabled={disabled}>
          <legend className="mb-2 text-sm font-medium">{t("clientMarket.listing.accessTitle")}</legend>
          <div className="grid grid-cols-2 gap-1 rounded-lg bg-secondary p-1">
            {(["open", "approval"] as const).map((value) => (
              <label key={value} className="min-w-0 cursor-pointer">
                <input
                  className="peer sr-only"
                  type="radio"
                  name={`${idPrefix}-access-policy`}
                  value={value}
                  checked={draft.accessPolicy === value}
                  onChange={() => set({ accessPolicy: value })}
                />
                <span className="flex h-9 items-center justify-center rounded-md text-sm font-medium text-muted-foreground peer-checked:bg-card peer-checked:text-foreground peer-checked:shadow-sm peer-focus-visible:ring-2 peer-focus-visible:ring-inset peer-focus-visible:ring-accent peer-disabled:opacity-60">
                  {t(value === "open" ? "clientMarket.listing.accessOpen" : "clientMarket.listing.accessApproval")}
                </span>
              </label>
            ))}
          </div>
          <p className="mt-1.5 text-xs text-muted-foreground">
            {t(draft.accessPolicy === "open" ? "clientMarket.listing.accessOpenHelp" : "clientMarket.listing.accessApprovalHelp")}
            {sharedPaidAccess ? ` ${t("clientMarket.listing.accessShared")}` : ""}
          </p>
        </fieldset>
      ) : null}
      {showPricing ? (
        <>
          {paid ? (
            <label className="grid gap-1.5 text-sm font-medium">
              {t("clientMarket.listing.amount")}
              <span className={numberField}>
                <input
                  className="w-0 flex-1 bg-transparent font-normal tabular-nums outline-none"
                  required
                  inputMode="decimal"
                  placeholder="0.00"
                  value={draft.price}
                  disabled={disabled}
                  aria-describedby={draft.price && !validPrice ? `${idPrefix}-price-error` : undefined}
                  aria-invalid={!!draft.price && !validPrice}
                  onChange={(event) => set({ price: event.target.value })}
                />
                <span className="text-xs text-muted-foreground">{t("clientMarket.listing.amountUnit")}</span>
              </span>
              {!!draft.price && !validPrice ? (
                <span id={`${idPrefix}-price-error`} className="text-xs font-normal text-danger">
                  {t("clientMarket.listing.priceError")}
                </span>
              ) : null}
            </label>
          ) : null}
          {paid && tenantPrice}
          <label className="grid gap-1.5 text-sm font-medium">
            {t(paid ? "clientMarket.listing.trial" : "clientMarket.listing.freeDays")}
            <span className={numberField}>
              <input
                inputMode="numeric"
                placeholder={t(paid ? "clientMarket.listing.noTrialPlaceholder" : "clientMarket.listing.unlimitedPlaceholder")}
                className="w-0 flex-1 bg-transparent font-normal tabular-nums outline-none placeholder:text-muted-foreground/60"
                value={paid ? draft.trialHours : draft.freeDays}
                disabled={disabled}
                aria-describedby={term && !validTerm ? `${idPrefix}-term-error` : undefined}
                aria-invalid={!!term && !validTerm}
                onChange={(event) => set(paid ? { trialHours: event.target.value } : { freeDays: event.target.value })}
              />
              <span className="text-xs font-normal text-muted-foreground">
                {t(paid ? "clientMarket.listing.hours" : "clientMarket.listing.days")}
              </span>
            </span>
            {term && !validTerm ? (
              <span id={`${idPrefix}-term-error`} className="text-xs font-normal text-danger">
                {t("clientMarket.listing.daysError", { max: maxTerm })}
              </span>
            ) : null}
          </label>
          {paid ? <p className="text-xs leading-5 text-muted-foreground">{t("clientMarket.listing.reclaimRule")}</p> : (
            <Checkbox className="min-h-9 items-start" isSelected={draft.idleRelease} isDisabled={disabled}
              onChange={(idleRelease) => set({ idleRelease })}>
              <Checkbox.Control className="mt-0.5 border border-input bg-white shadow-none"><Checkbox.Indicator /></Checkbox.Control>
              <Checkbox.Content className="min-w-0">
                <span className="text-sm font-medium">{t("clientMarket.idle.toggle")}</span>
                <span className="block text-xs leading-5 text-muted-foreground">{t("clientMarket.idle.terms")}</span>
              </Checkbox.Content>
            </Checkbox>
          )}
        </>
      ) : null}
    </div>
  );
}


export function ClientListingEditDialog({
  listing,
  rental,
  onClose,
  onSaved,
  sharedPaidAccess = false,
}: {
  listing: OnlineListing | null;
  rental?: OnlineSellerItem;
  onClose: () => void;
  onSaved: () => void;
  sharedPaidAccess?: boolean;
}) {
  const { locale, t } = useLocaleText();
  const [apply, setApply] = React.useState(false);
  const idPrefix = React.useId();
  const [draft, setDraft] = React.useState<ListingTermsDraft>(EMPTY_LISTING_TERMS);
  const [initializedFor, setInitializedFor] = React.useState<string | null>(null);
  const [accessTouched, setAccessTouched] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const access = useClientPaidAccessPolicy(!!listing);
  React.useEffect(() => {
    if (!listing) {
      setInitializedFor(null);
      setAccessTouched(false);
      return;
    }
    if (initializedFor === listing.installationId) return;
    setApply(false);
    setDraft(draftFromListing(listing));
    setInitializedFor(listing.installationId);
    setAccessTouched(false);
    setError("");
    setBusy(false);
  }, [listing, initializedFor]);
  React.useEffect(() => {
    if (!listing || initializedFor !== listing.installationId || !access.policy || accessTouched) return;
    setDraft((current) => mergeLoadedAccessPolicy(current, access.policy!.accessPolicy, accessTouched));
  }, [listing, initializedFor, access.policy, accessTouched]);
  const { payload } = listingTermsFrom(draft);
  const price = editPrice(rental, payload?.cyclePriceMinor ?? 0, apply, Math.floor(Date.now() / 1000), locale, t);
  const blocked = apply && draft.mode === "monthly" && !price?.proposal;
  const tenantPrice = price ? (
    <fieldset className="grid min-w-0 gap-1 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm" disabled={busy}>
      <legend className="px-1 font-medium">{t("clientMarket.price.tenant")}</legend>
      {[false, true].map(value => (
        <label key={String(value)} className="flex min-h-9 min-w-0 cursor-pointer items-center gap-2 rounded-md focus-within:outline-2 focus-within:outline-offset-[-2px] focus-within:outline-ring">
          <input type="radio" name={idPrefix + "-tenant"} checked={apply === value} onChange={() => setApply(value)} />
          {value ? t("clientMarket.price.apply") : price.keep}
        </label>
      ))}
      {apply && <p role="status" className="text-xs leading-5 text-slate-700">{price.hint || t("clientMarket.price.different")}</p>}
    </fieldset>
  ) : rental?.reclaimable && !rental.reclaimEffectiveAt && rental.cyclePriceMinor > 0 && !rental.paidThrough
    ? <p className="text-xs text-slate-600">{t("clientMarket.price.afterPaid")}</p> : null;
  async function save() {
    if (!listing || !payload || busy || blocked) return;
    setBusy(true);
    setError("");
    try {
      const paid = payload.cyclePriceMinor > 0;
      let accessChanged = false;
      if (paid && access.policy && draft.accessPolicy !== access.policy.accessPolicy) {
        try {
          await access.save(draft.accessPolicy);
          accessChanged = true;
        } catch (cause) {
          if (cause instanceof ApiError && cause.status === 409) {
            await access.reload();
            setError(t("clientMarket.listing.accessConflict"));
          } else {
            setError(onlineMarketError(cause, t));
          }
          return;
        }
      }
      const result = await updateOnlineListing(listing.installationId, { ...payload, priceChange: price?.proposal });
      toast.success(t(price?.proposal ? "clientMarket.price.saved" : result?.termsChanged ? "clientMarket.edit.savedTerms" : accessChanged ? "clientMarket.edit.savedAccess" : "clientMarket.edit.saved"));
      onSaved();
      onClose();
    } catch (cause) {
      void access.reload();
      setError(onlineMarketError(cause, t));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Modal.Backdrop isOpen={!!listing} isDismissable={!busy} onOpenChange={(open) => !open && !busy && onClose()}>
      <Modal.Container placement="center" scroll="inside" className="w-full max-w-[32rem] p-3">
        <Modal.Dialog className="flex max-h-full min-h-0 w-full flex-col overflow-hidden rounded-2xl! border border-border bg-card! p-0 text-card-foreground">
          <Modal.Header className="shrink-0 px-5 pt-5 pb-2 sm:px-6">
            <div className="flex min-w-0 items-center gap-1">
              <Modal.Heading className="text-lg font-semibold tracking-tight">{t("clientMarket.edit.title")}</Modal.Heading>
              <InfoHint>{t("clientMarket.edit.hint")}</InfoHint>
            </div>
          </Modal.Header>
          <Modal.Body className="min-h-0 flex-1 overflow-y-auto px-5 pb-5 sm:px-6">
            <form
              id={`${idPrefix}-form`}
              onSubmit={(event) => {
                event.preventDefault();
                void save();
              }}
            >
              <ListingTermsFields
                tenantPrice={tenantPrice}
                draft={draft}
                onChange={(next) => {
                  if (next.accessPolicy !== draft.accessPolicy) setAccessTouched(true);
                  if (next.mode !== draft.mode) setApply(false);
                  setDraft(next);
                }}
                disabled={busy}
                idPrefix={idPrefix}
                accessPolicyAvailable={!!access.policy}
                sharedPaidAccess={sharedPaidAccess}
              />
            </form>
            {error ? <p role="alert" className="mt-3 text-sm text-danger">{error}</p> : null}
          </Modal.Body>
          <Modal.Footer className="mt-0! flex shrink-0 justify-end gap-2 border-t border-border px-5 py-3 sm:px-6">
            <Button variant="ghost" isDisabled={busy} onPress={onClose}>{t("common.cancel")}</Button>
            <Button type="submit" form={`${idPrefix}-form`} variant="primary" isDisabled={busy || !payload || blocked}>
              {busy ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : null}
              {t("common.save")}
            </Button>
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
