const overlays = '[data-slot="modal-container"], [data-slot="drawer-content"], [data-slot="alert-dialog-container"], .popover, .select__popover';

// Disabling a focused button can leave Escape on body. Let React Aria's
// overlay handle it, including its own dismissal policy and focus restoration.
export function overlayEscape(event: KeyboardEvent) {
  if (event.key !== "Escape" || event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
  const focus = document.activeElement;
  if (focus?.isConnected && focus !== document.body) return;
  if (event.target instanceof Element && event.target !== document.body && event.target.isConnected) return;
  const top = Array.from(document.querySelectorAll<HTMLElement>(overlays)).reverse().find(node =>
    !node.closest('[aria-hidden="true"], [inert], [hidden], [data-exiting]') && node.getClientRects().length,
  );
  if (!top) return;
  event.stopPropagation();
  if (!top.dispatchEvent(new KeyboardEvent("keydown", event))) event.preventDefault();
}
