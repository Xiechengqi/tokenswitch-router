/** Read text from complete SSE events. Settlement belongs to the order API.
 * Limit partial data even if a third-party provider never sends a delimiter. */
export async function readPreview(
  body: ReadableStream<Uint8Array>,
  show: (text: string) => void,
): Promise<false | "completed" | "truncated"> {
  const reader = body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let tail = "",
    text = "",
    completed: false | "completed" | "truncated" = false,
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
          ended = true;
          continue;
        }
        if (completed) return false;
        const event = JSON.parse(raw);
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
