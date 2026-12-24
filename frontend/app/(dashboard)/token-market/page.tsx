import { publicMetadata } from "@/lib/public-pages";
import { Suspense } from "react";
import { PageSkeleton } from "@/components/common/page-skeleton";
import { TokenMarket } from "@/components/market/token/workspace";

export const metadata = publicMetadata("/token-market/");

export default function Page() {
  return (
    <Suspense fallback={<PageSkeleton />}>
      <TokenMarket />
    </Suspense>
  );
}
