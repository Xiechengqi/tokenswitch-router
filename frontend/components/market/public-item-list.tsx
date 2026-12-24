import { useSearchParams } from "next/navigation";
import { isPrivateQuery } from "@/lib/public-pages";

/** Only names from the anonymous, currently visible catalog belong here. */
export function PublicItemList({ names }: { names: string[] }) {
  const params = useSearchParams();
  if (!names.length || isPrivateQuery(params)) return null;
  const list = {
    "@context": "https://schema.org",
    "@type": "ItemList",
    numberOfItems: names.length,
    itemListElement: names.map((name, index) => ({ "@type": "ListItem", name, position: index + 1 })),
  };
  return <script type="application/ld+json" dangerouslySetInnerHTML={{ __html: JSON.stringify(list).replaceAll("<", "\\u003c") }} />;
}
