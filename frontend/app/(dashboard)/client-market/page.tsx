import { publicMetadata } from "@/lib/public-pages";
import { Suspense } from "react";
import { PageSkeleton } from "@/components/common/page-skeleton";
import { ClientMarketPage } from "@/components/dashboard/client-market-page";

export const metadata = publicMetadata("/client-market/");

export default function Page() {
  return (
    <Suspense fallback={<PageSkeleton />}>
      <ClientMarketPage />
    </Suspense>
  );
}
