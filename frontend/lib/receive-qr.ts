import { encodeQrText, QR_MAX_VERSION, qrByteCapacity } from "./qr-code";
import { decodeQrImage } from "./qr-image-decode";

export function receiveQrKind(text: string) {
  if (text.startsWith("https://qr.alipay.com/")) return "alipay";
  if (text.startsWith("wxp://")) return "wechat";
  if (/^[0-9]{16,24}$/.test(text.trim())) return "payCode";
  return "other";
}

/** Opaque black on white, with four blank modules on every side. */
export function qrRgba(text: string) {
  const ecc = new TextEncoder().encode(text).length > qrByteCapacity(QR_MAX_VERSION, "M") ? "L" : "M";
  const { modules, size } = encodeQrText(text, { ecc });
  const scale = Math.max(4, Math.ceil(400 / (size + 8)));
  const width = (size + 8) * scale;
  const data = new Uint8ClampedArray(width * width * 4).fill(255);
  for (let y = 0; y < width; y++) {
    const row = modules[Math.floor(y / scale) - 4];
    if (!row) continue;
    for (let x = 0; x < width; x++) {
      if (row[Math.floor(x / scale) - 4]) {
        const i = (y * width + x) * 4;
        data[i] = data[i + 1] = data[i + 2] = 0;
      }
    }
  }
  return { data, width };
}

export type ReceiveQrError = "tooLarge" | "format" | "unreadable" | "noQr" | "payCode";
type ReceiveQr = { qr: string; kind: "alipay" | "wechat" | "other"; preview: string };
const PNG = "data:image/png;base64,";

/** Only the verified PNG goes into payment.qr. Keep the decoded text local. */
export async function readReceiveQr(file: File): Promise<ReceiveQr | ReceiveQrError> {
  if (file.size > 10_000_000) return "tooLarge";
  if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) return "format";
  let text: string | null;
  try {
    text = await decodeQrImage(file);
  } catch {
    return "unreadable";
  }
  // U+FFFD: some bytes were lost in reading, so a redrawn code would differ.
  if (!text || text.includes("\uFFFD")) return "noQr";
  const kind = receiveQrKind(text);
  if (kind === "payCode") return "payCode";
  try {
    const { data, width } = qrRgba(text);
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = width;
    const context = canvas.getContext("2d");
    if (!context) return "noQr";
    context.putImageData(new ImageData(data, width, width), 0, 0);
    const qr = canvas.toDataURL("image/png");
    if (!qr.startsWith(PNG) || qr.length - PNG.length > 90_000) return "noQr";
    const bytes = atob(qr.slice(PNG.length));
    if (bytes.length > 65_536 || !bytes.startsWith("\x89PNG\r\n\x1a\n")) return "noQr";
    const png = new Blob([Uint8Array.from(bytes, c => c.charCodeAt(0))], { type: "image/png" });
    if (await decodeQrImage(png) !== text) return "noQr";
    return { qr, kind, preview: kind === "other" ? Array.from(text).slice(0, 80).join("") : "" };
  } catch {
    return "noQr";
  }
}
