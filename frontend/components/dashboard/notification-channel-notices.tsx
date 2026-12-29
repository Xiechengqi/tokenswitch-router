import type { ReactNode } from "react";
import { AlertTriangle } from "lucide-react";
import type { MessageKey } from "@/lib/i18n";
import type { NotificationSettings } from "@/lib/types";

type Translate = (key: MessageKey) => string;

// The button comes in through `testButton`: @heroui/react cannot load in the static-markup tests.
export function EmailIssueNotice({ issue, emailDown, isAdmin, botReady, telegramSelected, showBindLink, sent, testButton, t }: {
  issue: NotificationSettings["emailIssue"];
  emailDown?: boolean;
  isAdmin?: boolean;
  botReady?: boolean;
  telegramSelected?: boolean;
  showBindLink: boolean;
  sent: boolean;
  testButton: ReactNode;
  t: Translate;
}) {
  const telegram = !botReady ? "unavailable" : telegramSelected ? "selected" : "available";
  const message = emailDown
    ? t(`account.notifications.emailDown.${telegram}`)
    : issue ? t(`account.notifications.emailIssue.${issue.code}`) : null;
  if (message === null) return null;
  const canTest = !emailDown || isAdmin;
  const bind = showBindLink && (!emailDown || telegram === "available");
  return (
    <div role="status" className="flex min-w-0 items-start gap-2 rounded-xl border border-amber-300 bg-amber-50 p-4 text-sm text-amber-950">
      <AlertTriangle aria-hidden className="mt-0.5 size-4 shrink-0" />
      <div className="grid min-w-0 gap-2">
        <p>{message}</p>
        {canTest || bind ? (
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            {canTest ? testButton : null}
            {bind ? (
              <a href="#notify-telegram" className="inline-flex h-9 items-center text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">
                {t("account.notifications.bind")}
              </a>
            ) : null}
          </div>
        ) : null}
        {canTest && sent ? <p>{t(emailDown ? "account.notifications.emailDown.submitted" : "account.notifications.emailTestSent")}</p> : null}
      </div>
    </div>
  );
}

export function TelegramBindingNotice({ state, t }: { state?: string; t: Translate }) {
  return state === "invalid" ? <p className="text-sm text-amber-800">{t("account.notifications.telegramInvalid")}</p> : null;
}
