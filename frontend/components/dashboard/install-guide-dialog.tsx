"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { Check, Copy, ExternalLink } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";

export type InstallGuideCommand = { labelKey: MessageKey; command: string };

export function InstallGuideDialog({
  open,
  onOpenChange,
  titleKey,
  descriptionKey,
  commands,
  externalUrl,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  titleKey: MessageKey;
  descriptionKey: MessageKey;
  commands: InstallGuideCommand[];
  externalUrl?: string;
}) {
  const { t } = useLocaleText();

  return (
    <Modal.Backdrop isOpen={open} onOpenChange={onOpenChange}>
        <Modal.Container>
          <Modal.Dialog className="light w-[min(720px,calc(100vw-2rem))] max-w-none !bg-white !text-slate-900">
            <Modal.Header>
              <Modal.Heading className="!text-slate-900">{t(titleKey)}</Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid gap-3 text-slate-900">
              <p className="text-sm text-muted-foreground">{t(descriptionKey)}</p>
              {commands.map((item) => (
                <CommandBlock key={item.labelKey} label={t(item.labelKey)} command={item.command} />
              ))}
            </Modal.Body>
            <Modal.Footer>
              <Button variant="ghost" onClick={() => onOpenChange(false)}>
                {t("common.close")}
              </Button>
              {externalUrl ? (
                <Button
                  variant="outline"
                  onClick={() => {
                    window.open(externalUrl, "_blank", "noopener,noreferrer");
                  }}
                >
                  <ExternalLink className="h-4 w-4" />
                  {t("dashboard.installOpenLink")}
                </Button>
              ) : null}
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
    </Modal.Backdrop>
  );
}

/** One shell command with its own copy button. */
function CommandBlock({ label, command }: { label: string; command: string }) {
  const { t } = useLocaleText();
  const [copied, setCopied] = React.useState(false);

  const copy = React.useCallback(async () => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  }, [command]);

  return (
    <section className="grid gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3">
      <div className="flex min-w-0 items-center justify-between gap-2">
        <h3 className="min-w-0 text-xs font-semibold text-slate-600">{label}</h3>
        <Button
          size="sm"
          variant="outline"
          className="h-9 shrink-0 text-xs focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onPress={() => void copy()}
        >
          {copied ? <Check className="h-4 w-4" aria-hidden /> : <Copy className="h-4 w-4" aria-hidden />}
          {copied ? t("dashboard.connectDialog.copyOk") : t("dashboard.connectDialog.copy")}
        </Button>
      </div>
      <pre className="overflow-x-auto whitespace-pre-wrap break-all font-mono text-[12px] leading-6 text-slate-900">
        {command}
      </pre>
    </section>
  );
}
