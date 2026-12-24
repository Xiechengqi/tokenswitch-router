import { publicMetadata } from "@/lib/public-pages";
import { Suspense } from "react";
import { PageSkeleton } from "@/components/common/page-skeleton";
import { VoucherMarketPage } from "@/components/dashboard/voucher-market/voucher-market";

export const metadata = publicMetadata("/vouchers/");

export default function Page() {
  return (
    <Suspense fallback={<PageSkeleton />}>
      <VoucherMarketPage />
    </Suspense>
  );
}
