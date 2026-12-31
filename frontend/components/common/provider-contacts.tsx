"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ContactRound } from "lucide-react";

import { lazyModule, preloadOnIntent } from "./lazy-module";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import { canContactSeller, type SellerContact } from "@/lib/seller-contact";

export function contactChannelLabelKey(channel: string): MessageKey {
  switch (channel) {
    case "wechat":
      return "account.contact.channel.wechat";
    case "telegram":
      return "account.contact.channel.telegram";
    case "custom":
      return "account.contact.channel.custom";
    default:
      return "account.contact.channel.custom";
  }
}

export const contactControl = "h-9 rounded-lg !outline-offset-[-2px]";
const [ContactDialog, preloadContact] = lazyModule(
  async () => (await import("./provider-contact-dialog")).ContactDialog,
  { regions: ["account", "clients"] },
);

export function ProviderContactButton({ seller, beforeChat }: {
  seller?: SellerContact;
  beforeChat?: () => void;
}) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  if (!canContactSeller(seller)) return null;

  return (
    <>
      <Button size="sm" variant="outline" className={contactControl + " w-fit !border-slate-300"}
        aria-haspopup="dialog" data-no-row-drawer {...preloadOnIntent(preloadContact)} onPress={() => setOpen(true)}>
        <ContactRound className="size-4" aria-hidden />{t("account.contact.view")}
      </Button>
      {open && <ContactDialog seller={seller} beforeChat={beforeChat} setOpen={setOpen} />}
    </>
  );
}
