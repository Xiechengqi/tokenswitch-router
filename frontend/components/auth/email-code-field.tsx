"use client";

import { InputOTP, REGEXP_ONLY_DIGITS } from "@heroui/react";

export function fallbackMask(email: string) {
  const trimmed = email.trim();
  const at = trimmed.indexOf("@");
  if (at <= 0) return trimmed;
  const local = trimmed.slice(0, at);
  const domain = trimmed.slice(at);
  if (local.length <= 1) return `${local}***${domain}`;
  return `${local[0]}${"*".repeat(Math.max(3, local.length - 1))}${domain}`;
}

// The password-manager badge otherwise widens the hidden input by 40px
// and scrolls the whole dialog sideways on focus.
export function EmailCodeField(props: {
  "aria-label": string;
  value: string;
  onChange: (value: string) => void;
  isDisabled?: boolean;
}) {
  return (
    <InputOTP
      {...props}
      className="max-w-full justify-self-center"
      pushPasswordManagerStrategy="none"
      maxLength={6}
      pattern={REGEXP_ONLY_DIGITS}
      inputMode="numeric"
      autoComplete="one-time-code"
      autoFocus
    >
      <InputOTP.Group className="min-w-0">
        {Array.from({ length: 6 }, (_, index) => (
          <InputOTP.Slot key={index} index={index} className="min-w-0 outline-offset-[-2px]" />
        ))}
      </InputOTP.Group>
    </InputOTP>
  );
}
