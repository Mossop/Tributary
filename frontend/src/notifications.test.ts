import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ClaimedNotification } from "./api.ts";
import {
  permission,
  requestPermission,
  show,
  supported,
} from "./notifications.ts";

let shown: FakeNotification[];

class FakeNotification {
  static permission: NotificationPermission = "default";
  static requestPermission = vi.fn(async () => {
    FakeNotification.permission = "granted";
    return FakeNotification.permission;
  });
  onclick: ((event: Event) => void) | null = null;
  close = vi.fn();

  constructor(
    public title: string,
    public options: NotificationOptions,
  ) {
    shown.push(this);
  }
}

function claimed(
  fields: Partial<ClaimedNotification> = {},
): ClaimedNotification {
  return {
    title: "Fix the thing",
    body: "New in GitHub",
    url: null,
    context: "work",
    tag: "item:1",
    ...fields,
  };
}

let click = () => new Event("click", { cancelable: true });

beforeEach(() => {
  shown = [];
  FakeNotification.permission = "default";
  FakeNotification.requestPermission.mockClear();
  vi.stubGlobal("Notification", FakeNotification);
  vi.stubGlobal("isSecureContext", true);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("permission", () => {
  it("is the browser's", () => {
    for (let state of ["default", "granted", "denied"] as const) {
      FakeNotification.permission = state;
      expect(permission()).toBe(state);
    }
  });

  it("is asked for", async () => {
    expect(await requestPermission()).toBe("granted");
    expect(permission()).toBe("granted");
  });

  it("is unsupported on plain http, whatever the browser says", async () => {
    vi.stubGlobal("isSecureContext", false);
    FakeNotification.permission = "denied";
    expect(supported()).toBe(false);
    expect(permission()).toBe("unsupported");
    expect(await requestPermission()).toBe("unsupported");
    expect(FakeNotification.requestPermission).not.toHaveBeenCalled();
  });

  it("is unsupported without the API", async () => {
    vi.unstubAllGlobals();
    vi.stubGlobal("isSecureContext", true);
    expect(permission()).toBe("unsupported");
    expect(await requestPermission()).toBe("unsupported");
  });
});

describe("show", () => {
  it("carries on past a notification that can't be shown", () => {
    class Failing extends FakeNotification {
      constructor(title: string, options: NotificationOptions) {
        if (title == "Broken") {
          throw new TypeError("Illegal constructor");
        }
        super(title, options);
      }
    }
    vi.stubGlobal("Notification", Failing);
    show([claimed({ title: "Broken" }), claimed({ title: "Other" })], vi.fn());
    expect(shown.map((n) => n.title)).toEqual(["Other"]);
  });

  it("shows each notification", () => {
    show([claimed(), claimed({ title: "Other", tag: "item:2" })], vi.fn());
    expect(shown.map((n) => [n.title, n.options])).toEqual([
      [
        "Fix the thing",
        { body: "New in GitHub", tag: "item:1", icon: "/tributary.svg" },
      ],
      [
        "Other",
        { body: "New in GitHub", tag: "item:2", icon: "/tributary.svg" },
      ],
    ]);
  });

  it("opens the URL in a new tab when clicked", () => {
    let open = vi.fn();
    let navigate = vi.fn();
    vi.stubGlobal("open", open);
    show([claimed({ url: "https://example.com/1" })], navigate);
    let event = click();
    shown[0].onclick!(event);
    expect(event.defaultPrevented).toBe(true);
    expect(open).toHaveBeenCalledWith(
      "https://example.com/1",
      "_blank",
      "noopener",
    );
    expect(navigate).not.toHaveBeenCalled();
    expect(shown[0].close).toHaveBeenCalled();
  });

  it("goes to the context when clicked without a URL", () => {
    let open = vi.fn();
    let focus = vi.fn();
    let navigate = vi.fn();
    vi.stubGlobal("open", open);
    vi.stubGlobal("focus", focus);
    show([claimed(), claimed({ context: null })], navigate);
    shown[0].onclick!(click());
    expect(focus).toHaveBeenCalledOnce();
    expect(navigate).toHaveBeenCalledExactlyOnceWith("work");
    expect(open).not.toHaveBeenCalled();
    expect(shown[0].close).toHaveBeenCalled();

    // Nowhere to go: only brings the dashboard forward.
    shown[1].onclick!(click());
    expect(focus).toHaveBeenCalledTimes(2);
    expect(navigate).toHaveBeenCalledOnce();
  });
});
