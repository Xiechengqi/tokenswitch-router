import * as React from "react";

/** Scrolls to a section named in the URL hash once it has loaded; the browser looks before it exists. */
export function useHashScroll(id: string, ready: boolean) {
  React.useEffect(() => {
    if (ready && window.location.hash === `#${id}`) document.getElementById(id)?.scrollIntoView({ block: "start" });
  }, [id, ready]);
}
