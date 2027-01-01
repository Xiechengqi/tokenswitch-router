import { readAuthState } from "@/lib/auth";

const KEY = "tokenswitch.home-mine";

export function guideCollapsed(choice: string | null, hasMine: boolean) {
  return choice === "1" || (choice !== "0" && hasMine);
}

/** How tall the block was at the last visit of this sign-in, and nothing about what it held. */
export function readMine(actor: string) {
  try {
    const last = JSON.parse(localStorage.getItem(KEY) ?? "null");
    const login = JSON.parse(actor)[1];
    if (login && last?.login === login && last.width === innerWidth && last.height > 0 && last.height < 2000) return { height: last.height as number };
  } catch {}
}

export function rememberMine(height: number) {
  try {
    const login = readAuthState().loginEpoch;
    if (height && login) localStorage.setItem(KEY, JSON.stringify({ login, width: innerWidth, height }));
    else localStorage.removeItem(KEY);
  } catch {}
}
