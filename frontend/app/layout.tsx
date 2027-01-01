import type { Metadata } from "next";
import { HOME_FRAME_KEY, readHomeFrame } from "@/components/dashboard/home-mine-preview";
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
        {/* Before React starts: hide the Router's guest content from people who are
            signed in, and on the home page show the last outline instead of a spinner. */}
        <script dangerouslySetInnerHTML={{ __html: `try {
          const home = location.pathname === "/";
          const addStyle = css => {
            const style = document.head.appendChild(document.createElement("style"));
            style.textContent = css;
            return style;
          };
          const signedIn = () => {
            const auth = JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2") || "{}");
            return auth?.accessToken || auth?.refreshToken;
          };
          if (!signedIn()) {
            if (home && localStorage.getItem("tokenswitch.market-guide.collapsed") === "1")
              addStyle("#router-preview:not(:empty) .preview-guide{display:none}");
          } else if (!home) {
            addStyle('#router-preview a[href="/login/"]{visibility:hidden}');
          } else {
            const style = addStyle("#router-preview:not(:empty){display:none}#router-preview:not(:empty)+div{display:grid}");
            const read = () => !location.search && (${readHomeFrame.toString()})(localStorage.getItem("${HOME_FRAME_KEY}"), innerWidth);
            if (read()) {
              window.__routerHomeFrame = {style, fallback:style.textContent, read, signedIn};
              style.textContent = "#router-preview,#router-preview+div{display:none}";
            }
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
        <script dangerouslySetInnerHTML={{ __html: `try {
          const pending = window.__routerHomeFrame;
          if (pending) {
            delete window.__routerHomeFrame;
            pending.style.textContent = pending.fallback;
            const frame = window.__routerUiContext?.mode === "router" && location.pathname === "/" && pending.signedIn() && pending.read();
            if (frame) {
              const [,height,logo,controls,blocks] = frame;
              const box = document.createElement("div");
              box.className = "home-frame";
              box.setAttribute("aria-hidden","true");
              box.style.height = height+"px";
              const add = (tag,[x,y,w,h]) => {
                const node = box.appendChild(document.createElement(tag));
                Object.assign(node.style, {left:x+"px",top:y+"px",width:w+"px",height:h+"px"});
                return node;
              };
              add("img",logo).src = "/router-logo.svg";
              controls.forEach(rect => add("span",rect));
              blocks.forEach(rect => add("div",rect));
              const status = document.createElement("span");
              status.className = "sr-only";
              status.setAttribute("role","status");
              status.textContent = document.documentElement.lang === "zh-CN" ? "正在加载" : "Loading";
              document.getElementById("router-preview").replaceChildren(status,box);
              pending.style.remove();
            }
          }
        } catch {}` }} />
      </body>
    </html>
  );
}
