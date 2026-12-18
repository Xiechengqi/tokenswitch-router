import { shellQuote } from "@/lib/share-model-probe";

export function buildClientInstallCommand(options?: {
  origin?: string;
  ownerEmail?: string;
}) {
  const base = (options?.origin ?? (typeof window === "undefined" ? "https://[router_url]" : window.location.origin)).replace(
    /\/$/,
    "",
  );
  const ownerEmail = options?.ownerEmail?.trim() || "user-email";
  return `curl -fsSL ${shellQuote(base + "/install-client.sh")} | bash -s -- ${shellQuote(base)} ${shellQuote(ownerEmail)}`;
}

/** Removes the service, binaries and local data. It asks for confirmation on the terminal. */
export function buildClientUninstallCommand(origin?: string) {
  const base = (origin ?? (typeof window === "undefined" ? "https://[router_url]" : window.location.origin)).replace(/\/$/, "");
  return `curl -fsSL ${shellQuote(base + "/uninstall-client.sh")} | bash`;
}
