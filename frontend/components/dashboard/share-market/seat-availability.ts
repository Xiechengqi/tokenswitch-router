import type { ShareMarketSeat } from "@/lib/types";

export function isSeatIdle(seat: Pick<ShareMarketSeat, "status" | "readOnly">) {
  return seat.status === "available" && !seat.readOnly;
}

export function listingIdleCount(listing: { seats: Array<Pick<ShareMarketSeat, "status" | "readOnly">> }) {
  return listing.seats.filter(isSeatIdle).length;
}
