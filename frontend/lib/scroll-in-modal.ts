export function scrollInModalBody(target: Element) {
  const body = target.closest(".modal__body");
  if (!body) return;

  // The outer dialog can scroll programmatically even with overflow hidden.
  body.scrollTop += target.getBoundingClientRect().top - body.getBoundingClientRect().top;
}
