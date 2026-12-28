"use client";

import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { Check, ChevronRight, LogOut, UserPlus } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { BROWSER_ACCOUNT_LIMIT, type BrowserAccount } from "@/lib/auth";
import type { AccountControls } from "@/components/auth/use-browser-accounts";

export function AccountRow({ account, current, busy, choose }: {
  account: BrowserAccount; current: boolean; busy: boolean; choose: () => void;
}) {
  const { t } = useLocaleText();
  return (
    <button type="button" onClick={choose} disabled={busy || current}
      className="flex min-h-11 min-w-0 flex-1 items-center gap-3 rounded-lg px-2 py-2 text-left text-sm text-slate-900 transition-colors enabled:hover:bg-slate-100 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
      <span aria-hidden className="grid size-8 shrink-0 place-items-center rounded-full border border-slate-300 bg-slate-50 font-semibold text-slate-700">
        {account.email[0]?.toUpperCase()}
      </span>
      <span className="min-w-0 flex-1 break-all">
        {account.email}
        {(current || account.expired) && (
          <span className="block text-xs text-slate-600">{t(current ? "accounts.current" : "accounts.expired")}</span>
        )}
      </span>
      {current ? <Check aria-hidden className="size-4 shrink-0 text-emerald-700" /> : <ChevronRight aria-hidden className="size-4 shrink-0 text-slate-500" />}
    </button>
  );
}

export function AccountsDialog({ controls, open, close, currentId, signIn, shouldConfirmAll }: {
  controls: AccountControls; open: boolean; close: () => void; currentId?: string;
  signIn: (email?: string) => void; shouldConfirmAll: boolean;
}) {
  const { t } = useLocaleText();
  const { list, busy, error, run, choose, forget } = controls;
  const [confirm, setConfirm] = React.useState<BrowserAccount | "all" | null>(null);
  // A confirmation belongs to the list that the user actually reviewed.
  React.useEffect(() => { setConfirm(null); }, [list.revision]);
  React.useEffect(() => { setConfirm(open && shouldConfirmAll ? "all" : null); }, [open, shouldConfirmAll]);
  return (
    <Modal.Backdrop isOpen={open} onOpenChange={value => { if (!value && !busy) close(); }}>
      <Modal.Container placement="center">
        <Modal.Dialog className="light !bg-white !text-slate-900 sm:max-w-md">
          {!busy && <Modal.CloseTrigger />}
          <Modal.Header>
            <Modal.Heading>{t(confirm === "all" ? "accounts.all" : "accounts.choose")}</Modal.Heading>
          </Modal.Header>
          <Modal.Body className="grid gap-3 overflow-y-auto">
            {error && <Alert status="danger">{error}</Alert>}
            {confirm ? (
              <p className="break-words text-sm text-slate-700">
                {confirm === "all" ? t("accounts.confirmAll") : t("accounts.confirmRemove", { email: confirm.email })}
              </p>
            ) : (
              <>
                <p className="text-sm leading-5 text-slate-600">{t("accounts.hint")}</p>
                <div className="max-h-[44dvh] divide-y divide-slate-200 overflow-y-auto rounded-xl border border-slate-300 p-1">
                  {list.accounts.map(account => (
                    <div className="flex min-w-0 items-center gap-1 py-1" key={account.id}>
                      <AccountRow account={account} current={account.id === currentId && !account.expired} busy={busy}
                        choose={() => choose(account, signIn, close)} />
                      <Button size="sm" variant="ghost" className="h-11 shrink-0 text-slate-600 focus-visible:ring-inset"
                        aria-label={t("accounts.remove") + " " + account.email}
                        isDisabled={busy} onPress={() => setConfirm(account)}>
                        {t("accounts.remove")}
                      </Button>
                    </div>
                  ))}
                  <Button variant="ghost" className="h-11 w-full justify-start focus-visible:ring-inset" onPress={() => signIn()} isDisabled={busy || list.accounts.length >= BROWSER_ACCOUNT_LIMIT}>
                    <UserPlus aria-hidden className="size-4" />{t("accounts.add")}
                  </Button>
                </div>
                {list.accounts.length >= BROWSER_ACCOUNT_LIMIT && <Alert status="warning">{t("accounts.limit")}</Alert>}
              </>
            )}
          </Modal.Body>
          <Modal.Footer className="flex flex-wrap gap-2">
            {confirm ? (
              <>
                <Button variant="ghost" className="min-h-11" isDisabled={busy} onPress={() => setConfirm(null)}>{t("common.cancel")}</Button>
                <Button variant="outline" className="min-h-11 text-destructive" isDisabled={busy}
                  onPress={() => void run(async () => {
                    if ((confirm === "all" || confirm.active) && !controls.mayLeave()) return;
                    const left = await forget(confirm === "all" ? undefined : confirm);
                    setConfirm(null);
                    if (!left) close();
                  })}>
                  {t(confirm === "all" ? "accounts.all" : "accounts.remove")}
                </Button>
              </>
            ) : (
              <>
                {!!list.accounts.length && (
                  <Button variant="ghost" className="mr-auto min-h-11 text-destructive" isDisabled={busy} onPress={() => setConfirm("all")}>
                    <LogOut aria-hidden className="size-4" />{t("accounts.all")}
                  </Button>
                )}
                <Button variant="outline" className="min-h-11" isDisabled={busy} onPress={close}>{t("common.close")}</Button>
              </>
            )}
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
