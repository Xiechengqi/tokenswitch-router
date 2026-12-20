/** Exact USD/native-unit arithmetic; monetary values never cross Number. */
export const RESOURCE_UNITS = {
  "image.output": 1n, "video.output_millisecond": 1000n,
  "audio.input_millisecond": 1000n, "audio.output_millisecond": 1000n,
  "image.input_token": 1000000n, "image.output_token": 1000000n,
  "audio.input_token": 1000000n, "audio.output_token": 1000000n,
  "tool.web_search": 1n, "tool.web_fetch": 1n, "tool.file_search": 1n,
  "tool.code_execution": 1n, "tool.computer": 1n, "tool.mcp": 1n,
  "context.cached_token": 1000000n,
} as const;
export type ResourceDimension = keyof typeof RESOURCE_UNITS;
export type ResourcePriceSettings = {
  models: Record<string, Record<string, string>>;
  exactAliases: Record<string, string>;
  hostedToolVerifications?: { model: string; resource: string; binding: string }[];
};
export type ResourcePriceState = {
  revision: number; settings: ResourcePriceSettings;
  pricingRevision?: string | null; effectiveFromMs?: number | null;
};
const SCALE = 1000000000000n;
export function resourceRateInput(picos: string, unit: bigint): string {
  if (!/^(0|[1-9]\d*)$/.test(picos)) throw new Error("invalid stored resource price");
  const amount = BigInt(picos) * unit;
  const fraction = (amount % SCALE).toString().padStart(12, "0").replace(/0+$/, "");
  return (amount / SCALE).toString() + (fraction ? "." + fraction : "");
}
export function parseResourceRate(usd: string, unit: bigint): string | undefined {
  const match = /^(\d+)(?:\.(\d{0,12}))?$/.exec(usd.trim());
  if (!match || unit <= 0n) return undefined;
  const amount = BigInt(match[1]) * SCALE + BigInt((match[2] ?? "").padEnd(12, "0"));
  if (amount % unit !== 0n || amount / unit > 9223372036854775807n) return undefined;
  return (amount / unit).toString();
}

export const imageVariants = ["1024x1024/medium", "reference/high/plain", "reference/high/mask", "reference/low/plain", "reference/low/mask"] as const;
export const imageSurfaces = ["images","images-bridge","http","ws"] as const;
type ImageRate = { model: string; dimension: "image.output"; qualifier: string; usd: string; bindings: string };

export const publicImageModels = ["gpt-image-2.6-flare", "gpt-image-2.6-sunburst"] as const;

// The public Images API uses per-output prices on the exact image model.
// Its tariff has neither a text driver nor an OAuth binding verification.
export function publicImageTemplate(
  prices: readonly string[],
  existing: ReadonlyArray<Pick<ImageRate, "model" | "qualifier"> & { dimension: string }>,
): { rows: ImageRate[]; duplicates: number } | undefined {
  const qualifier = "1024x1024/medium";
  const rows: ImageRate[] = [];
  let duplicates = 0;
  for (const [i, model] of publicImageModels.entries()) {
    const usd = prices[i]?.trim();
    if (!usd) continue;
    const amount = parseResourceRate(usd, 1n);
    if (!amount || amount === "0") return;
    if (existing.some(r => r.model.trim() === model && r.dimension === "image.output" && r.qualifier.trim() === qualifier)) {
      duplicates++;
      continue;
    }
    rows.push({ model, dimension: "image.output", qualifier, usd, bindings: "" });
  }
  return { rows, duplicates };
}

export function codexImageTemplate(
  surfaces: readonly (typeof imageSurfaces)[number][], textModels: string, prices: string[], binding: string,
  existing: ReadonlyArray<Pick<ImageRate, "model" | "qualifier"> & { dimension: string }>,
): { rows: ImageRate[]; duplicates: number } | undefined {
  const drivers = [...new Set(textModels.trim().split(/[\s,]+/).filter(Boolean))];
  const bindings = [...new Set(binding.trim().split(/\s+/).filter(Boolean))];
  if (!surfaces.length || surfaces.some(s => s !== "images") && (!drivers.length || drivers.length > 16
      || drivers.some(model => !/^[a-zA-Z0-9][\w./-]{0,127}$/.test(model) || model.startsWith("gpt-image-")))) return;
  if (bindings.some(v => !/^[0-9a-f]{64}$/.test(v)) || !prices[0]?.trim()) return;
  const seen = new Set(existing.filter(r => r.dimension === "image.output").map(r => JSON.stringify([r.model.trim(),r.qualifier.trim()])));
  const rows: ImageRate[] = [];
  let duplicates = 0;
  for (const surface of new Set(surfaces)) {
    for (const model of surface === "images" ? ["gpt-image-2"] : drivers) {
      for (const [i, variant] of imageVariants.entries()) {
        const usd = prices[i]?.trim();
        if (!usd) continue;
        const amount = parseResourceRate(usd,1n);
        if (!amount || amount === "0") return;
        const qualifier = "codex-v1/" + surface + "/gpt-image-2/" + variant;
        if (seen.has(JSON.stringify([model,qualifier]))) { duplicates++; continue; }
        rows.push({ model, dimension: "image.output", qualifier, usd, bindings: bindings.join("\n") });
      }
    }
  }
  return { rows, duplicates };
}
