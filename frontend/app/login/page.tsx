import { LoginPage } from "@/components/auth/login-page";
import { publicMetadata } from "@/lib/public-pages";

export const metadata = publicMetadata("/login/");

export default function Page() {
  return <LoginPage />;
}
