import type { ShareConnectionTestResponse } from "./types";

const MAX_PREVIEW_LENGTH = "data:image/jpeg;base64,".length + (48 * 1024 / 3) * 4;

export type ImageTestResult = {
  shareId: string;
  requestId: string;
  expiresAt: number;
  delivery: "received" | "interrupted" | "unverified";
  thumbnail?: string;
};

// Keep only the outcome and the bounded, re-encoded JPEG. Neither the request
// nor the response body belongs in Dashboard state or browser storage.
export function imageTestResult(shareId: string, result: ShareConnectionTestResponse, now: number): ImageTestResult | undefined {
  const response = result.response;
  if (!response || response.statusCode < 200 || response.statusCode >= 300) return;
  const requestId = response.headers.find(([key]) => key === "x-tokenswitch-request-id")?.[1];
  if (!requestId || !/^req_image_test_[a-f0-9]{32}$/.test(requestId)) return;
  const received = result.success && result.terminalEvent === "image.completed";
  const jpeg = result.imagePreview;
  return {
    shareId, requestId, expiresAt: now + 600_000,
    delivery: received ? "received" : result.error === "Image response interrupted" ? "interrupted" : "unverified",
    thumbnail: received && typeof jpeg === "string" && jpeg.length <= MAX_PREVIEW_LENGTH && /^data:image\/jpeg;base64,[A-Za-z0-9+/]+={0,2}$/.test(jpeg)
      ? jpeg : undefined,
  };
}

export function addImageTest(previous: ImageTestResult[], next: ImageTestResult, now: number) {
  return [next, ...previous.filter(entry => entry.expiresAt > now &&
    (entry.shareId !== next.shareId || entry.requestId !== next.requestId))].slice(0, 10);
}
