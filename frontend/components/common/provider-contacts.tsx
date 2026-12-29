"use client";

import * as React from "react";
import { Button, Modal, toast } from "@heroui/react";
import { ContactRound, Copy, ExternalLink, MessageCircle } from "lucide-react";

import { useClientChat } from "@/components/chat/client-chat";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import { canContactSeller, telegramUrl, type SellerContact } from "@/lib/seller-contact";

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

const control = "h-9 rounded-lg !outline-offset-[-2px]";

export function ProviderContactButton({ seller, beforeChat }: {
  seller?: SellerContact;
  beforeChat?: () => void;
}) {
  const { t } = useLocaleText();
  const { openClientChat } = useClientChat();
  const [open, setOpen] = React.useState(false);
  if (!canContactSeller(seller)) return null;

  const items = seller.contacts.filter(contact => contact.handle.trim());
  const copy = async (handle: string) => {
    try {
      await navigator.clipboard.writeText(handle);
      toast.success(t("common.copySuccess"));
    } catch {
      toast.danger(t("common.copyFailed"));
    }
  };

  return (
    <>
      <Button size="sm" variant="outline" className={control + " w-fit !border-slate-300"}
        aria-haspopup="dialog" data-no-row-drawer onPress={() => setOpen(true)}>
        <ContactRound className="size-4" aria-hidden />{t("account.contact.view")}
      </Button>
      <Modal.Backdrop isOpen={open} onOpenChange={setOpen}>
        <Modal.Container placement="center">
          <Modal.Dialog className="light w-[min(420px,calc(100vw-2rem))] max-w-none !bg-white !text-slate-900">
            <Modal.CloseTrigger />
            <Modal.Header>
              <Modal.Heading>{t("account.contact.view")}</Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid min-w-0 gap-4 overflow-y-auto text-sm">
              {items.length ? (
                <ul className="grid min-w-0 divide-y divide-slate-200 rounded-lg border border-slate-300 px-3">
                  {items.map((contact, index) => {
                    const url = telegramUrl(contact);
                    return (
                      <li key={index} className="flex min-w-0 items-center gap-2 py-2">
                        <div className="min-w-0 flex-1">
                          <p className="text-xs text-slate-600">{t(contactChannelLabelKey(contact.channel))}</p>
                          {url ? (
                            <a href={url} target="_blank" rel="noopener noreferrer"
                              className="inline-flex min-h-9 max-w-full items-center gap-1 break-all text-accent underline focus-visible:outline-offset-[-2px]">
                              {contact.handle}<ExternalLink className="size-3 shrink-0" aria-hidden />
                            </a>
                          ) : <span className="whitespace-pre-wrap break-all">{contact.handle}</span>}
                        </div>
                        <Button size="sm" variant="ghost" className={control + " shrink-0"} onPress={() => void copy(contact.handle)}>
                          <Copy className="size-3.5" aria-hidden />{t("common.copy")}
                        </Button>
                      </li>
                    );
                  })}
                </ul>
              ) : <p>{t("account.contact.empty")}</p>}
              <div className="grid min-w-0 gap-2">
                <Button size="sm" variant="primary" className={control} onPress={() => {
                  setOpen(false);
                  beforeChat?.();
                  void openClientChat(seller.installationId);
                }}>
                  <MessageCircle className="size-4" aria-hidden />{t("account.contact.chat")}
                </Button>
                <p className="text-xs leading-5 text-slate-600">{t("account.contact.publicChat")}</p>
              </div>
              <p className="text-xs leading-5 text-amber-800">{t("account.contact.payment")}</p>
            </Modal.Body>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </>
  );
}
