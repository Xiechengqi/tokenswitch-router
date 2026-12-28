/** "Loading" in the exported HTML, before any script or message catalog has
 * arrived. The document language picks the visible one in globals.css. */
export function LoadingText() {
  return <><span className="i18n-en">Loading…</span><span className="i18n-zh">加载中…</span></>;
}
