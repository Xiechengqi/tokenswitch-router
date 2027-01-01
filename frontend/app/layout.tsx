import type { Metadata } from "next";
import { AppProviders } from "@/components/providers/app-providers";
import { CHUNK_RECOVERY_SCRIPT } from "@/lib/chunk-recovery";
import "./globals.css";

export const metadata: Metadata = {
  title: "TokenSwitch Router",
  description: "Sign in to manage your TokenSwitch clients, shares, markets and balance.",
  icons: {
    icon: "/router-logo.svg",
    shortcut: "/router-logo.svg",
    apple: "/router-logo.svg",
  },
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="en">
      <head>
        <script dangerouslySetInnerHTML={{ __html: CHUNK_RECOVERY_SCRIPT }} />
        {/* The Router injects a public preview before React starts. Keep its
            guest links off a returning user's screen without changing the DOM React hydrates. */}
        <script dangerouslySetInnerHTML={{ __html: `try {
          if (location.pathname === "/") {
            if (localStorage.getItem("tokenswitch.market-guide.collapsed") === "1")
              document.head.appendChild(document.createElement("style")).textContent =
                "#router-preview:not(:empty) .preview-guide{display:none}";
            const saved = JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2") || "{}");
            if (saved.accessToken || saved.refreshToken)
              document.head.appendChild(document.createElement("style")).textContent =
                "#router-preview:not(:empty){display:none}#router-preview:not(:empty)+div{display:grid}";
          }
        } catch {}` }} />
        <script
          dangerouslySetInnerHTML={{
            __html: `(function(){try{var stored=localStorage.getItem("tokenswitch_router_locale_v1");var langs=stored?[stored]:navigator.languages&&navigator.languages.length?Array.from(navigator.languages):[navigator.language||""];document.documentElement.lang=langs.some(function(l){return /^zh/i.test(l)})?"zh-CN":"en";if(document.documentElement.lang==="zh-CN"){var missing=false;try{var c=document.createElement("canvas");c.width=c.height=24;var x=c.getContext("2d");x.font='16px sans-serif';x.textBaseline="top";var hash=function(ch){x.clearRect(0,0,24,24);x.fillText(ch,0,0);return Array.from(x.getImageData(0,0,24,24).data).join(",")};missing=hash("中")===hash("\uffff")}catch(e){}if(missing){var l=document.createElement("link");l.rel="stylesheet";l.href="https://fonts.googleapis.com/css2?family=Noto+Sans+SC:wght@400;500;600;700&display=swap";document.head.appendChild(l);document.documentElement.classList.add("needs-cjk-webfont");}}}catch(e){}})();`,
          }}
        />
      </head>
      <body>
        <AppProviders>{children}</AppProviders>
      </body>
    </html>
  );
}
