import type { MessageKey, MessageValues } from "./i18n";
import type { AuthResult } from "./types";

type LoginContext = {
  loginEpoch?: string | null;
  email?: string | null;
  accessToken?: string | null;
  refreshToken?: string | null;
};

/** A non-secret cache scope; token rotation keeps the same login epoch. */
export function loginContextKey(context: LoginContext) {
  return JSON.stringify([context.email?.trim().toLowerCase() || "", context.loginEpoch || "", !!context.accessToken]);
}

// Token rotation is not a new login. Explicit login/logout changes the epoch,
// including when signing into the same account again in another tab.
export function sameLoginContext(started: LoginContext, current: LoginContext) {
  if (started.loginEpoch)
    return (
      started.loginEpoch === current.loginEpoch &&
      started.email === current.email
    );
  return (
    started.accessToken === current.accessToken &&
    started.refreshToken === current.refreshToken
  );
}

export function shouldPromptForPassword(
  result: Pick<AuthResult, "password">,
  resetIntent = false,
) {
  return !!result.password && (resetIntent || !result.password.hasPassword);
}

export function validLoginPassword(password: string) {
  const length = Array.from(password).length;
  return (
    length >= 6 &&
    length <= 128 &&
    !/[\p{Cc}]/u.test(password) &&
    password.trim().length > 0
  );
}

export const passwordErrorKeys = {
  current_password_invalid: "auth.password.currentInvalid",
  password_proof_required: "auth.password.proof",
  password_unavailable: "auth.password.unavailable",
  password_invalid: "auth.password.invalid",
  password_changed: "auth.password.changedElsewhere",
  password_policy: "auth.password.policy",
  password_busy: "auth.password.busy",
  password_rate_limited: "auth.password.rateLimited",
  PASSWORD_RATE_LIMITED: "auth.password.rateLimited",
  password_session_changed: "auth.password.sessionChanged",
} as const;

const loginErrorKeys = {
  ...passwordErrorKeys,
  account_limit: "accounts.limit",
  accounts_changed: "accounts.refresh",
  email_code_unavailable: "auth.emailCode.unavailable",
  email_code_cooldown: "auth.emailCode.cooldown",
  email_code_rate_limited: "auth.emailCode.rateLimited",
  email_code_invalid: "auth.emailCode.invalid",
  email_code_expired: "auth.emailCode.expired",
  email_code_attempts: "auth.emailCode.attempts",
} as const;

function errorKey<T extends Record<string, string>>(keys: T, code?: string) {
  return code && Object.hasOwn(keys, code) ? keys[code as keyof T] : undefined;
}

export function passwordErrorKey(code?: string) {
  return errorKey(passwordErrorKeys, code);
}

export function loginErrorKey(code?: string) {
  return errorKey(loginErrorKeys, code);
}

/** What a sign-in failure means, or undefined for a code we have no text for. */
export function loginErrorText(
  error: { code?: string; details?: { retryAfterSeconds?: number } },
  t: (key: MessageKey, values?: MessageValues) => string,
) {
  const key = loginErrorKey(error.code);
  const seconds = error.details?.retryAfterSeconds;
  if (key === "auth.emailCode.cooldown") {
    return typeof seconds === "number" ? t(key, { seconds }) : undefined;
  }
  return key && t(key);
}
