import type { OnlineLease } from "./online-client-market";
import type { ProviderContact } from "./types";

export type SellerContact = { installationId: string; contacts: ProviderContact[] };

export function canContactSeller(seller?: SellerContact | null): seller is SellerContact {
  return !!seller?.installationId && Array.isArray(seller.contacts);
}

export function leaseSeller(lease?: Pick<OnlineLease, "installationId" | "selfRental" | "sellerContacts"> | null): SellerContact | undefined {
  if (!lease?.sellerContacts || lease.selfRental) return;
  return { installationId: lease.installationId, contacts: lease.sellerContacts };
}

export function telegramUrl({ channel, handle }: ProviderContact) {
  if (channel !== "telegram" || !/^@?[A-Za-z][A-Za-z0-9_]{4,31}$/.test(handle)) return null;
  return "https://t.me/" + handle.replace(/^@/, "");
}

export function validContacts(contacts: ProviderContact[]) {
  return contacts.every(({ handle }) => handle.trim().length > 0);
}
