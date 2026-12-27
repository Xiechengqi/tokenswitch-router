"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Check, Share2 } from "lucide-react";
import { useWords } from "@/components/market/token/common";

type Props = { text: string; href: string; invite?: boolean; quiet?: boolean };

export function ShareButton({ text, href, invite, quiet }: Props) {
  const w = useWords();
  const [copied, setCopied] = React.useState(false);
  const [manual, setManual] = React.useState("");
  const timer = React.useRef<number>(undefined);
  React.useEffect(() => {
    setCopied(false);
    setManual("");
    return () => clearTimeout(timer.current);
  }, [text, href]);
  const share = async () => {
    const url = new URL(href, window.location.origin).href;
    setManual("");
    if (navigator.share && window.matchMedia("(pointer: coarse)").matches) {
      try {
        await navigator.share({ text, url });
        return;
      } catch (error) {
        if ((error as Error)?.name === "AbortError") return;
      }
    }
    const message = text + "\n" + url;
    try {
      await navigator.clipboard.writeText(message);
      setCopied(true);
      clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setManual(message);
    }
  };
  const name = copied ? w("已复制", "Copied") : invite ? w("邀请", "Invite") : w("分享", "Share");
  const Icon = copied ? Check : Share2;
  return (
    <>
      <Button size="sm" variant={quiet ? "ghost" : "outline"} isIconOnly={quiet && !copied}
        className="h-9 shrink-0 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" aria-label={name} onPress={share}>
        <Icon aria-hidden className="size-4" />
        {quiet && !copied ? null : name}
      </Button>
      {manual ? (
        <textarea readOnly autoFocus rows={4} value={manual} aria-label={w("请手动复制", "Copy manually")}
          onFocus={(event) => event.currentTarget.select()}
          className="w-full min-w-0 basis-full rounded-lg border border-input bg-white p-2 text-sm text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" />
      ) : null}
    </>
  );
}
