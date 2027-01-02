import { pauseText } from "./first-call";
import type { Words } from "./common";

export function unavailableText(w: Words, model: string, reason: unknown, seconds?: unknown, limited?: unknown, supplier?: string) {
  const pause = pauseText(w, reason);
  if (pause) return pause;
  if (reason === "supplier_scope" && supplier)
    return w(
      `供应商（${supplier}）现在没有 ${model} 的卖家，请换一家。`,
      `${supplier} has no seller of ${model} right now. Choose another supplier.`,
    );
  if (reason === "excluded_sellers")
    return w(
      `除了你不再用的卖家，现在没有别人能提供 ${model}。可在「我的用量」里恢复。`,
      `Only sellers you've stopped using can offer ${model} right now. Restore them under My usage.`,
    );
  if (reason === "seller_failed")
    return w(
      "卖家的上游服务出错了，这次没有收费。请重试。",
      "The seller's upstream service failed. You weren't charged. Please try again.",
    );
  if (reason === "busy")
    return w(
      `${model} 的卖家现在都在忙，请过几秒再试。`,
      `All sellers of ${model} are busy right now. Retry in a few seconds.`,
    );
  if (reason === "no_supply") {
    if (typeof seconds === "number" && Number.isSafeInteger(seconds) && seconds > 0)
      return limited === true
        ? w(
            `${model} 的卖家暂时接不了单，约 ${seconds} 秒后恢复。`,
            `Sellers of ${model} can't take orders right now. Try again in about ${seconds} seconds.`,
          )
        : w(
            `${model} 的卖家刚出过错，约 ${seconds} 秒后恢复。`,
            `Sellers of ${model} are recovering from an error. Try again in about ${seconds} seconds.`,
          );
    return w(`目前没有卖家能提供 ${model}。`, `No seller of ${model} is available right now.`);
  }
  return w("服务暂时不可用，请稍后重试。", "Service temporarily unavailable. Try again later.");
}

/** Read text from complete SSE events. Settlement belongs to the order API.
 * Limit partial data even if a third-party provider never sends a delimiter. */
export async function readPreview(
  body: ReadableStream<Uint8Array>,
  show: (text: string) => void,
  api: import("./common").Api = "responses",
): Promise<false | "completed" | "truncated"> {
  const reader = body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let tail = "",
    text = "",
    completed: false | "completed" | "truncated" = false,
    finished: false | "completed" | "truncated" = false,
    ended = false;
  try {
    while (true) {
      const next = await reader.read();
      if (next.done) return !(tail + decoder.decode()).trim() && completed;
      const frames = (tail + decoder.decode(next.value, { stream: true })).split(/\r?\n\r?\n/);
      tail = frames.pop() ?? "";
      if (tail.length > 8 * 1024 * 1024) return false;
      for (const frame of frames) {
        if (frame.length > 8 * 1024 * 1024) return false;
        const raw = frame
          .split(/\r?\n/)
          .filter((l) => l.startsWith("data:"))
          .map((l) => l.slice(5).trimStart())
          .join("\n")
          .trim();
        if (!raw) continue;
        if (ended) return false;
        if (raw === "[DONE]") {
          if (api === "chat") completed = finished;
          ended = true;
          continue;
        }
        if (completed) return false;
        const event = JSON.parse(raw);
        if (api !== "responses") {
          if (event.error) return false;
          const piece =
            api === "chat"
              ? event.choices?.[0]?.delta?.content
              : api === "messages"
                ? (event.delta?.text ?? event.content_block?.text)
                : event.candidates?.[0]?.content?.parts
                    ?.map((p: { thought?: boolean; text?: string }) => (p.thought ? "" : (p.text ?? "")))
                    .join("");
          if (typeof piece === "string" && piece) {
            text += piece;
            if (text.length > 8 * 1024 * 1024) return false;
            show(text);
          }
          const reason =
            api === "chat"
              ? event.choices?.[0]?.finish_reason
              : api === "messages"
                ? event.delta?.stop_reason
                : event.candidates?.[0]?.finishReason;
          if (finished && (reason || piece)) return false;
          if (reason)
            finished = ["length", "max_tokens", "MAX_TOKENS"].includes(reason)
              ? "truncated"
              : ["stop", "STOP", "end_turn", "stop_sequence"].includes(reason)
                ? "completed"
                : false;
          if (reason && !finished) return false;
          if (api === "messages" && event.type === "message_stop" && !finished) return false;
          if ((api === "messages" && event.type === "message_stop") || api === "gemini") completed = finished;
          continue;
        }
        if (event.type === "response.output_text.delta" && typeof event.delta === "string") {
          text += event.delta;
          if (text.length > 8 * 1024 * 1024) return false;
          show(text);
        }
        // Reaching the output limit is a normal, charged end of the answer.
        const cut =
          event.type === "response.incomplete" &&
          event.response?.status === "incomplete" &&
          event.response.incomplete_details?.reason === "max_output_tokens";
        if (event.type === "response.completed" || cut) {
          if (!cut && event.response?.status !== "completed") return false;
          if (!Array.isArray(event.response.output)) return false;
          completed = cut ? "truncated" : "completed";
          {
            const finalText = event.response.output
              .flatMap(
                (m: { content?: { text?: string }[] }) =>
                  m.content?.map((part) => (typeof part.text === "string" ? part.text : "")) ?? [],
              )
              .join("");
            if (finalText.length > 8 * 1024 * 1024) return false;
            if (finalText && finalText !== text) {
              if (!finalText.startsWith(text)) return false;
              show(finalText);
            }
          }
        } else if (["error", "response.failed", "response.incomplete", "response.cancelled"].includes(event.type))
          return false;
      }
    }
  } catch {
    // Avoid putting a third-party error body or a partial JSON frame in the UI.
    return false;
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}
