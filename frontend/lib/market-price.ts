/** Shift the decimal point of a non-negative integer without rounding. */
export function decimalText(value: number, places: number) {
  const digits = String(value).padStart(places + 1, "0");
  const fraction = digits.slice(-places).replace(/0+$/, "");
  return digits.slice(0, -places) + (fraction ? "." + fraction : "");
}

export function relativePrice(ppm: number, w: (zh: string, en: string) => string, basis: "list" | "face") {
  if (ppm === 1_000_000) return w("原价", basis === "list" ? "List price" : "Face value");
  if (ppm < 1_000_000) return w(decimalText(ppm, 5) + " 折", decimalText(1_000_000 - ppm, 4) + "% off");
  const extra = decimalText(ppm - 1_000_000, 4) + "%";
  return w("溢价 " + extra, extra + (basis === "list" ? " above list" : " above face value"));
}
