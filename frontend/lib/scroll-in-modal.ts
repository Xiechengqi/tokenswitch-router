export function scrollInModalBody(target: Element) {
  const body = target.closest<HTMLElement>(".modal__body");
  if (!body) return;

  // The entrance animation scales both rectangles, but scrollTop uses unscaled layout pixels.
  const bodyRect = body.getBoundingClientRect();
  const ratio = bodyRect.height / body.offsetHeight;
  const scale = Number.isFinite(ratio) && ratio > 0 ? ratio : 1;
  body.scrollTop += (target.getBoundingClientRect().top - bodyRect.top) / scale;
}
