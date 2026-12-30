import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { desktopNavigationHref } from "../../app/status";
import { drivePath } from "../../features/drive/driveLocation";
import { onDeepLink } from "../../features/onboarding/desktopHost";
import { inviteLink, inviteLinkFromLocation } from "../../features/spaces/join/inviteLink";
import {
  currentSpaceHref,
  currentSpaceId,
  rememberSpaceId,
  spaceHref,
  splitSpacePath,
  switchSpaceHref,
} from "../../lib/spacePath";
import { navItems, navItemsFor, redirectFor, resolveRoute } from "../../routes/routeConfig";
import { installBridge, installMemoryStorage, removeBridge } from "../core/testkit";

beforeEach(() => {
  installMemoryStorage();
});
afterEach(() => {
  removeBridge();
  window.history.pushState({}, "", "/");
});

describe("space paths", () => {
  it("reads the space of an address and leaves the personal ones alone", () => {
    expect(splitSpacePath("/photos")).toEqual({ pathname: "/photos", spaceId: "personal" });
    expect(splitSpacePath("/spaces/spc_fam/drive/folders/f1")).toEqual({
      pathname: "/drive/folders/f1",
      spaceId: "spc_fam",
    });
    expect(spaceHref("/photos?q=a", "personal")).toBe("/photos?q=a");
    expect(spaceHref("/photos?q=a", "spc_fam")).toBe("/spaces/spc_fam/photos?q=a");
    expect(spaceHref("/spaces/spc_club/drive", "spc_fam")).toBe("/spaces/spc_club/drive");
  });

  it("never puts the pages of the device inside a space", () => {
    for (const href of ["/settings/backup", "/activity", "/join", "/invite?d=x"]) {
      expect(spaceHref(href, "spc_fam")).toBe(href);
    }
    expect(redirectFor("/spaces/spc_fam/settings")).toBe("/settings");
    expect(redirectFor("/spaces/spc_fam")).toBe("/spaces/spc_fam/photos");
    expect(redirectFor("/photos")).toBeNull();
  });

  it("keeps the section when switching, from its root", () => {
    expect(switchSpaceHref("/drive/folders/f1", "", "spc_fam")).toBe("/spaces/spc_fam/drive");
    expect(switchSpaceHref("/spaces/spc_fam/albums/a1", "", "personal")).toBe("/albums");
    expect(switchSpaceHref("/search", "?q=playa", "spc_fam")).toBe("/spaces/spc_fam/search?q=playa");
    expect(switchSpaceHref("/spaces/spc_fam/people", "", "spc_club")).toBe("/spaces/spc_club/photos");
    expect(switchSpaceHref("/settings", "", "spc_fam")).toBe("/spaces/spc_fam/photos");
  });

  it("keeps navigation in the space on screen, and in the last one from Ajustes", () => {
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    expect(currentSpaceHref("/albums")).toBe("/spaces/spc_fam/albums");
    expect(drivePath("f1")).toBe("/spaces/spc_fam/drive/folders/f1");
    expect(drivePath("f1", "personal")).toBe("/drive/folders/f1");

    rememberSpaceId("spc_fam");
    window.history.pushState({}, "", "/settings");
    expect(currentSpaceId()).toBe("spc_fam");
    // The address wins over what is remembered.
    window.history.pushState({}, "", "/photos");
    expect(currentSpaceId()).toBe("personal");
  });

  it("keeps the space of this window when another one changes it, and starts a new one there", async () => {
    rememberSpaceId("spc_fam");
    window.localStorage.setItem("bento:space", "spc_club");
    window.history.pushState({}, "", "/settings");
    expect(currentSpaceId()).toBe("spc_fam");

    vi.resetModules();
    const newWindow = await import("../../lib/spacePath");
    expect(newWindow.currentSpaceId()).toBe("spc_club");
  });

  it("maps the same routes inside a space, and a space's /people is its members", () => {
    expect(resolveRoute("/spaces/spc_fam/photos").titleKey).toBe("route.photos.title");
    expect(resolveRoute("/spaces/spc_fam/people").titleKey).toBe("route.spacePeople.title");
    expect(resolveRoute("/spaces/spc_fam/people/grp_1").titleKey).toBe("route.notFound.title");
    // People (faces) is of the personal library.
    expect(resolveRoute("/people").titleKey).toBe("route.people.title");
    expect(resolveRoute("/people/person_1").titleKey).toBe("route.person.title");
    expect(navItemsFor("spc_fam").map((item) => item.href)).not.toContain("/spaces/spc_fam/people");
    expect(navItemsFor("personal").map((item) => item.href)).toEqual(navItems.map((item) => item.href));
    expect(navItemsFor("spc_fam").map((item) => item.href)).toContain("/spaces/spc_fam/drive");
    expect(navItemsFor("spc_fam").map((item) => item.href)).toContain("/settings");
  });
});

describe("invitation links and desktop requests", () => {
  it("reads an invitation from the query or the fragment", () => {
    expect(inviteLinkFromLocation("?d=abc_-1")).toBe("bento://invite?v=1&d=abc_-1");
    expect(inviteLinkFromLocation("", "#v=1&d=abc_-1")).toBe("bento://invite?v=1&d=abc_-1");
    expect(inviteLinkFromLocation("", "#v=1")).toBeNull();
    expect(inviteLink("bento://invite?v=1&d=abc_-1")).toBe("bento://invite?v=1&d=abc_-1");
    expect(inviteLink("https://bento.example/invite/#v=1&d=abc_-1")).toBe("bento://invite?v=1&d=abc_-1");
    expect(inviteLink("bento://invite?v=1")).toBeNull();
  });

  it("passes on the invitations of the desktop host", () => {
    let emit: (link: unknown) => void = () => undefined;
    installBridge({
      onDeepLink: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    const listener = vi.fn();
    onDeepLink(listener);
    emit({ kind: "invite", link: "bento://invite?v=1&d=abc" });
    emit({ kind: "invite" });
    expect(listener).toHaveBeenCalledOnce();
    expect(listener).toHaveBeenCalledWith({ kind: "invite", link: "bento://invite?v=1&d=abc" });
  });

  it("opens the pages of a space from a notification", () => {
    expect(desktopNavigationHref({ spaceId: "spc_fam", target: "space-photos" })).toBe("/spaces/spc_fam/photos");
    expect(desktopNavigationHref({ spaceId: "spc_fam", target: "space-people" })).toBe("/spaces/spc_fam/people");
    expect(desktopNavigationHref({ spaceId: "spc_fam", target: "space-trash" })).toBe("/spaces/spc_fam/trash");
    expect(desktopNavigationHref({ spaceId: "spc_fam", target: "space-drive" })).toBe("/spaces/spc_fam/drive");
    expect(desktopNavigationHref({ target: "space-photos" })).toBe("/activity");
  });
});
