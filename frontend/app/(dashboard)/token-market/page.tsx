import { Suspense } from "react";
import { PageSkeleton } from "@/components/common/page-skeleton";
import { TokenMarket } from "@/components/market/token/workspace";

export default function Page() {
  return (
    <Suspense fallback={<PageSkeleton />}>
      <TokenMarket />
    </Suspense>
  );
}
