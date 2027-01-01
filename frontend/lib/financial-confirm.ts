/**
 * Bridge between the signed fetch layer and the password confirmation dialog.
 *
 * Risky wallet operations answer 428 with a one-time challenge. The fetch
 * layer asks the mounted dialog host for the login password, which is used for
 * exactly that challenge and never stored. The dialog arrives after the page,
 * so an early request waits for it; without one the request fails instead of
 * silently skipping confirmation.
 */

import type { FinancialActionKey } from "@/lib/financial-actions";

export type FinancialPasswordRequest = {
  action: FinancialActionKey;
  /** Localized error from the previous attempt, e.g. a wrong password. */
  error?: string;
};

export type FinancialConfirmHost = {
  /** Resolves with the password, or `null` when the person cancels. */
  askPassword: (request: FinancialPasswordRequest) => Promise<string | null>;
  /** Opens the "set login password" flow for accounts without a password. */
  requirePassword: () => void;
};

let host: FinancialConfirmHost | null = null;
const HOST_WAIT_MS = 10_000;
const waiting: (() => void)[] = [];

async function mountedHost() {
  if (!host && typeof window !== "undefined") {
    await new Promise<void>((resolve) => {
      waiting.push(resolve);
      setTimeout(resolve, HOST_WAIT_MS);
    });
  }
  return host;
}

export function registerFinancialConfirmHost(next: FinancialConfirmHost) {
  host = next;
  waiting.splice(0).forEach((resume) => resume());
  return () => {
    if (host === next) host = null;
  };
}

export class FinancialConfirmCancelled extends Error {
  readonly code = "FINANCIAL_CONFIRM_CANCELLED";
  constructor() {
    super("Confirmation cancelled.");
    this.name = "FinancialConfirmCancelled";
  }
}

// Independent flips share one dialog. Queue only prompts for the same host.
let promptDone = Promise.resolve();

export async function askFinancialPassword(request: FinancialPasswordRequest): Promise<string> {
  const dialog = await mountedHost();
  if (!dialog) throw new FinancialConfirmCancelled();
  const answer = promptDone.then(() => host === dialog ? dialog.askPassword(request) : null);
  promptDone = answer.then(() => {}, () => {});
  const password = await answer;
  if (password == null) throw new FinancialConfirmCancelled();
  return password;
}

export function requireFinancialPassword() {
  void mountedHost().then((dialog) => dialog?.requirePassword());
}
