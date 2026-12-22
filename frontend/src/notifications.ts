import type { ClaimedNotification } from "./api.ts";

/** Whether this browser lets the dashboard show notifications. */
export type Permission = NotificationPermission | "unsupported";

const ICON = "/tributary.svg";

/** Whether notifications can be shown here at all. On plain http browsers
 * still have `Notification`, but say it's denied, which would send the user
 * to site settings that can't allow it. */
export function supported(): boolean {
  return window.isSecureContext && "Notification" in window;
}

export function permission(): Permission {
  return supported() ? Notification.permission : "unsupported";
}

/** Asks the user to allow notifications. Browsers ignore this unless it's
 * called from a click. */
export async function requestPermission(): Promise<Permission> {
  return supported() ? await Notification.requestPermission() : "unsupported";
}

/** Shows each of `list`. Clicking one opens its URL in a new tab, or without
 * one brings the dashboard forward and calls `navigate` with its context. */
export function show(
  list: ClaimedNotification[],
  navigate: (context: string) => void,
) {
  for (let { title, body, url, context, tag } of list) {
    let notification: Notification;
    try {
      notification = new Notification(title, { body, tag, icon: ICON });
    } catch {
      // Some browsers (Chrome on Android) grant permission but can't show
      // one from a page. The rest may still show.
      continue;
    }
    notification.onclick = (event) => {
      notification.close();
      if (url != null) {
        // Not to focus the dashboard's tab over the new one.
        event.preventDefault();
        window.open(url, "_blank", "noopener");
        return;
      }
      window.focus();
      if (context != null) {
        navigate(context);
      }
    };
  }
}
