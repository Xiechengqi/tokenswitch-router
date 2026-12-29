import { AI_SERVICES } from "./client-ai-reach";

export type ClientLeaseChange = {
  country: { from: string; to: string; pending: boolean } | null;
  services: (typeof AI_SERVICES)[number]["name"][];
};

const region = (value: unknown) => typeof value === "string" && /^[A-Z]{2}$/.test(value);

export function validLeaseChange(value: unknown): value is ClientLeaseChange {
  if (!value || typeof value !== "object" || !("country" in value) || !("services" in value)) return false;
  const { country, services } = value;
  return Array.isArray(services) && services.length <= AI_SERVICES.length && new Set(services).size === services.length
    && services.every(service => AI_SERVICES.some(({ name }) => service === name))
    && (country === null ? services.length > 0 : !!country && typeof country === "object"
      && "from" in country && region(country.from) && "to" in country && region(country.to) && country.from !== country.to
      && "pending" in country && typeof country.pending === "boolean");
}

/** Only the live rental can include a country awaiting its second check. */
export function validChangeWaiver(value: unknown) {
  return value == null || (validLeaseChange(value) && !value.country?.pending);
}
