import { readAuthState } from "@/lib/auth";

const KEY = "tokenswitch.home-mine";

export function guideCollapsed(choice: string | null, hasMine: boolean) {
  return choice === "1" || (choice !== "0" && hasMine);
}

/** Reserve the previous height and keep the guide expanded below a first call. */
export function readMine(actor: string) {
  try {
    const last = JSON.parse(localStorage.getItem(KEY) ?? "null");
    const login = JSON.parse(actor)[1];
    if (login && last?.login === login && last.width === innerWidth && last.height > 0 && last.height < 2000)
      return { height: last.height as number, firstCall: last.firstCall === true };
  } catch {}
}

export function rememberMine(height: number, firstCall = false) {
  try {
    const login = readAuthState().loginEpoch;
    if (height && login) localStorage.setItem(KEY, JSON.stringify({ login, width: innerWidth, height, firstCall }));
    else localStorage.removeItem(KEY);
  } catch {}
}
