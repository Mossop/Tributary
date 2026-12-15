/** How long, in milliseconds, the pointer rests on a control before its
 * `wa-tooltip` shows: Web Awesome's default. */
export const CONTROL_TOOLTIP_DELAY = 150;

/** How long, in milliseconds, the pointer rests on text that may be cut off
 * before a `wa-tooltip` showing all of it does. */
export const TEXT_TOOLTIP_DELAY = 1000;

/** Disables the tooltip of a `wa-dropdown`'s trigger while its menu is open,
 * so it doesn't show beside the menu, nor take the Escape key that closes
 * it. For the dropdown's `wa-show` and `wa-hide` events; the tooltip is the
 * one in its shadow root `for` the trigger's id. */
export function toggleTriggerTooltip(event: Event) {
  // Not one bubbling from inside.
  if (event.target != event.currentTarget) {
    return;
  }
  let dropdown = event.currentTarget as Element;
  let trigger = dropdown.querySelector(":scope > [slot=trigger]");
  if (!trigger?.id) {
    return;
  }
  let root = dropdown.getRootNode() as ParentNode;
  root
    .querySelector(`wa-tooltip[for="${trigger.id}"]`)
    ?.toggleAttribute("disabled", event.type == "wa-show");
}
