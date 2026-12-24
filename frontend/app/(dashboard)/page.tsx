import { publicMetadata } from "@/lib/public-pages";
import { ClientsPage } from "@/components/dashboard/clients-page";

export const metadata = publicMetadata("/");

export default function Page() {
  return <ClientsPage />;
}
