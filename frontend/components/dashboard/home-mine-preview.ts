import { readAuthState } from "@/lib/auth";

const KEY = "tokenswitch.home-mine";
export const HOME_FRAME_KEY = "tokenswitch.home-frame";

type Rect = [number, number, number, number];
type HomeFrame = [number, number, Rect, Rect[], Rect[]];

// Inlined in the head before any modules load. Keep this function self-contained.
export function readHomeFrame(raw: string | null, width: number): HomeFrame | undefined {
  try {
    const frame = JSON.parse(raw || "null");
    if (!Array.isArray(frame) || frame.length !== 5) return;
    const [w, h, logo, controls, blocks] = frame;
    if (w !== width || !Number.isSafeInteger(w) || w <= 0 || w > 16384 || !Number.isSafeInteger(h) || h <= 0 || h > 100000
      || !Array.isArray(controls) || !Array.isArray(blocks) || !blocks.length || controls.length + blocks.length > 29) return;
    for (const rect of [logo, ...controls, ...blocks]) {
      if (!Array.isArray(rect) || rect.length !== 4 || !rect.every(Number.isSafeInteger)) return;
      const [x, y, rw, rh] = rect;
      if (x < 0 || y < 0 || rw <= 0 || rh <= 0 || x + rw > w || y + rh > h || y > 16384 || rh > 8192) return;
    }
    return frame as HomeFrame;
  } catch {}
}

type Box = Pick<DOMRect, "left" | "top" | "right" | "bottom">;

export function writeHomeFrame(
  width: number, height: number, viewportHeight: number, logo: Box, controls: Box[], blocks: Box[], storage?: Pick<Storage, "setItem">,
) {
  const rect = ({ left, top, right, bottom }: Box) => {
    const x = Math.max(0, Math.round(left));
    const y = Math.round(top);
    return [x, y, Math.min(width, Math.round(right)) - x, Math.round(bottom) - y];
  };
  const visible = (boxes: Box[]) => boxes.map(rect).filter(([, y, w, h]) => y >= 0 && y < viewportHeight && w > 0 && h > 0);
  const sections = visible(blocks);
  const links = visible(controls).slice(0, 29 - sections.length);
  const raw = JSON.stringify([width, height, rect(logo), links, sections]);
  try {
    if (readHomeFrame(raw, width)) (storage ?? localStorage).setItem(HOME_FRAME_KEY, raw);
  } catch {}
}

export function rememberHomeFrame() {
  if (scrollY !== 0 || location.pathname !== "/" || location.search) return;
  // The owner's setup check arrives after the page, so it must not shift the outline.
  if (document.getElementById("setup-heading")) return;
  const header = document.querySelector(".app-header-tabs");
  const logo = header?.querySelector('img[src="/router-logo.svg"]');
  if (!header || !logo) return;
  const bounds = (node: Element) => node.getBoundingClientRect();
  const bar = bounds(header);
  const controls = Array.from(header.querySelectorAll("a, button")).filter(node => !node.contains(logo)).map(node => {
    const { left, right, top, bottom } = bounds(node);
    return { left: Math.max(left, bar.left), right: Math.min(right, bar.right), top, bottom };
  });
  const blocks = document.querySelectorAll(`main :is([aria-labelledby="home-mine-title"], [aria-labelledby="home-first-call"],
    [aria-labelledby="market-guide-title"], #home-live-map)`);
  writeHomeFrame(innerWidth, document.documentElement.scrollHeight, innerHeight, bounds(logo), controls, Array.from(blocks, bounds));
}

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
