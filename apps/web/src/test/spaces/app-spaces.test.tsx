import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../../api/client";
import { App } from "../../app/App";
import { clearToasts } from "../../components/Toast";
import { rememberSpaceId } from "../../lib/spacePath";
import type { FakeRequest } from "../core/testkit";
import { FakeHttpError, fakeApi, installBridge, installMemoryStorage, removeBridge } from "../core/testkit";
import { makePhotoAsset } from "../photos/fixtures";
import { makeSpace, personalSpace } from "./fixtures";

const family = makeSpace();
const club = makeSpace({ id: "spc_club", name: "Club" });

const vault = {
  created_at: null,
  devices_count: 1,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: true,
  recovery_kit_stale: false,
  state: "ready",
  usage: { bytes: 0, files: 0 },
  vault_id: "vlt_1",
};

const timelineOf = (filename: string) => ({
  groups: [{ assets: [makePhotoAsset({ filename, id: `asset_${filename}` })], date: "2026-06-20" }],
  next_cursor: null,
});

function routeApi(routes: Record<string, unknown>) {
  const api = fakeApi({
    "GET /pairing/requests": { items: [] },
    "GET /photos/memories": { items: [] },
    "GET /photos/timeline/index": { months: [{ count: 1, first_cursor: null, month: "2026-06" }] },
    "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, family, club], limit: 4 },
    "GET /spaces/joins": { items: [] },
    "GET /vault": vault,
    ...routes,
  });
  vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
  return api;
}

const switcher = () => screen.findByRole("button", { name: /^Espacio actual/ });

beforeEach(() => {
  installMemoryStorage();
});

afterEach(() => {
  cleanup();
  act(() => clearToasts());
  vi.restoreAllMocks();
  removeBridge();
  window.history.pushState({}, "", "/");
});

describe("App with shared spaces", () => {
  it("opens a space from its address and keeps the links in it", async () => {
    const asked: Array<string | null> = [];
    routeApi({
      "GET /photos/timeline": (request: FakeRequest) => {
        asked.push(request.query.get("space"));
        return timelineOf("cena.jpg");
      },
    });
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    render(<App />);

    expect(await switcher()).toHaveAccessibleName(/^Espacio actual: Familia/);
    const nav = screen.getByRole("navigation", { name: "Navegación principal" });
    expect(within(nav).getByRole("link", { name: "Drive" })).toHaveAttribute("href", "/spaces/spc_fam/drive");
    expect(within(nav).getByRole("link", { name: "Ajustes" })).toHaveAttribute("href", "/settings");
    await waitFor(() => expect(asked).toContain("spc_fam"));
    expect(new Set(asked)).toEqual(new Set(["spc_fam"]));
    expect(window.localStorage.getItem("bento:space")).toBe("spc_fam");
  });

  it("switches with Ctrl+3 in the desktop app and ignores the answers of the space that was left", async () => {
    let answerFamily: (value: unknown) => void = () => undefined;
    routeApi({
      "GET /photos/timeline": (request: FakeRequest) =>
        request.query.get("space") === "spc_fam"
          ? new Promise((resolve) => {
              answerFamily = resolve;
            })
          : timelineOf("club.jpg"),
    });
    installBridge();
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    render(<App />);
    await switcher();

    fireEvent.keyDown(document, { ctrlKey: true, key: "3" });
    expect(window.location.pathname).toBe("/spaces/spc_club/photos");
    expect(await screen.findByRole("gridcell", { name: "club.jpg" })).toBeInTheDocument();

    await act(async () => answerFamily(timelineOf("familia.jpg")));
    expect(screen.queryByRole("gridcell", { name: "familia.jpg" })).not.toBeInTheDocument();
    expect(screen.getByRole("gridcell", { name: "club.jpg" })).toBeInTheDocument();
  });

  it("goes back to Mi espacio, and says why, when the space ended", async () => {
    const removed = makeSpace({ state: "removed" });
    routeApi({ "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, removed], limit: 4 } });
    window.history.pushState({}, "", "/spaces/spc_fam/drive");
    render(<App />);
    await waitFor(() => expect(window.location.pathname).toBe("/photos"));
    expect(await screen.findByText("Ana te quitó de Familia")).toBeInTheDocument();
  });

  it("leaves Ctrl+3 to the browser outside the desktop app", async () => {
    routeApi({ "GET /photos/timeline": timelineOf("cena.jpg") });
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    render(<App />);
    await switcher();
    // `fireEvent` answers false when the page took the key.
    expect(fireEvent.keyDown(document, { ctrlKey: true, key: "3" })).toBe(true);
    expect(window.location.pathname).toBe("/spaces/spc_fam/photos");
  });

  it("names Mi espacio in its own requests", async () => {
    const asked: Array<string | null> = [];
    routeApi({
      "GET /photos/timeline": (request: FakeRequest) => {
        asked.push(request.query.get("space"));
        return timelineOf("cena.jpg");
      },
    });
    window.history.pushState({}, "", "/photos");
    render(<App />);
    expect(await screen.findByRole("gridcell", { name: "cena.jpg" })).toBeInTheDocument();
    expect(new Set(asked)).toEqual(new Set(["personal"]));
  });

  it("opens the personal pages of a notification in Mi espacio", async () => {
    let emit: (request: unknown) => void = () => undefined;
    installBridge({
      onNavigate: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    routeApi({ "GET /photos/timeline": timelineOf("cena.jpg") });
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    render(<App />);
    await switcher();
    act(() => emit({ target: "drive" }));
    expect(window.location.pathname).toBe("/drive");
    act(() => emit({ spaceId: "spc_club", target: "space-people" }));
    expect(window.location.pathname).toBe("/spaces/spc_club/people");
  });

  it("keeps the pages of the device free of what happens to a space", async () => {
    const downloading = makeSpace({ bootstrap: { done: 1240, total: 3000 } });
    routeApi({ "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, downloading], limit: 4 } });
    rememberSpaceId("spc_fam");
    window.history.pushState({}, "", "/activity");
    render(<App />);
    expect(await switcher()).toHaveAccessibleName(/^Espacio actual: Familia/);
    expect(screen.queryByText("Descargando Familia…")).not.toBeInTheDocument();
    expect(document.title).not.toContain("Familia");
  });

  it("opens Actividad when the spaces cannot be read", async () => {
    routeApi({
      "GET /spaces": () => {
        throw new FakeHttpError(500, "internal_error");
      },
    });
    rememberSpaceId("spc_fam");
    window.history.pushState({}, "", "/activity");
    render(<App />);
    expect(await screen.findByRole("heading", { level: 1, name: "Actividad" })).toBeInTheDocument();
    expect(screen.queryByText(/No se pudo abrir el espacio/)).not.toBeInTheDocument();
  });

  it("shows the download of a space inside it", async () => {
    const downloading = makeSpace({ bootstrap: { done: 1240, total: 3000 } });
    routeApi({ "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, downloading], limit: 4 } });
    window.history.pushState({}, "", "/spaces/spc_fam/drive");
    render(<App />);
    expect(await screen.findByText("Descargando Familia…")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Descargando Familia…" })).toBeInTheDocument();
  });
});

describe("an invitation", () => {
  const stored = () =>
    [
      JSON.stringify(window.history.state),
      window.location.href,
      ...Array.from({ length: window.localStorage.length }, (_, index) => window.localStorage.key(index) ?? "").map(
        (key) => window.localStorage.getItem(key),
      ),
    ].join(" ");

  it("leaves the address at once", async () => {
    routeApi({});
    window.history.pushState({}, "", "/invite#v=1&d=secreto");
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Invitación" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/invite");
    expect(stored()).not.toContain("secreto");
  });

  it("waits in the desktop app until the spaces are known, on the page that was open", async () => {
    let emit: (link: unknown) => void = () => undefined;
    let answer: (list: unknown) => void = () => undefined;
    installBridge({
      onDeepLink: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    routeApi({
      "GET /spaces": () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    });
    window.history.pushState({}, "", "/activity");
    render(<App />);
    expect(await screen.findByRole("heading", { level: 1, name: "Actividad" })).toBeInTheDocument();
    act(() => emit({ kind: "invite", link: "bento://invite?v=1&d=secreto" }));
    expect(window.location.pathname).toBe("/activity");

    await act(async () => answer({ can_create: true, enabled: true, items: [personalSpace], limit: 4 }));
    expect(await screen.findByRole("heading", { name: "Invitación" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/invite");
    expect(stored()).not.toContain("secreto");
  });

  it("is dropped without a word when spaces are off", async () => {
    let emit: (link: unknown) => void = () => undefined;
    installBridge({
      onDeepLink: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    routeApi({ "GET /spaces": { can_create: false, enabled: false, items: [personalSpace], limit: 4 } });
    window.history.pushState({}, "", "/activity");
    render(<App />);
    expect(await screen.findByRole("heading", { level: 1, name: "Actividad" })).toBeInTheDocument();
    await act(async () => emit({ kind: "invite", link: "bento://invite?v=1&d=secreto" }));
    expect(window.location.pathname).toBe("/activity");
    expect(screen.getByRole("heading", { level: 1, name: "Actividad" })).toBeInTheDocument();
  });
});

describe("App without shared spaces", () => {
  const off: Array<[string, Record<string, unknown>]> = [
    ["the list says it", { "GET /spaces": { can_create: false, enabled: false, items: [personalSpace], limit: 4 } }],
    [
      "the joins say it",
      {
        "GET /spaces": { can_create: false, items: [personalSpace], limit: 4 },
        "GET /spaces/joins": () => {
          throw new FakeHttpError(404, "spaces_disabled");
        },
      },
    ],
  ];

  it.each(off)("looks as always when %s", async (_name, routes) => {
    const api = routeApi(routes);
    window.history.pushState({}, "", "/settings");
    render(<App />);
    expect(await screen.findByRole("navigation", { name: "Navegación principal" })).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("GET /spaces")).not.toHaveLength(0));
    await act(async () => undefined);

    expect(screen.queryByRole("button", { name: /^Espacio actual/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Espacios" })).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Drive" })).toHaveAttribute("href", "/drive");
    fireEvent.keyDown(document, { ctrlKey: true, key: "1" });
    expect(window.location.pathname).toBe("/settings");
  });

  it("leaves the address of a space without a word, and does not know /invite", async () => {
    routeApi(off[0][1]);
    window.history.pushState({}, "", "/spaces/spc_fam/photos");
    const { unmount } = render(<App />);
    await waitFor(() => expect(window.location.pathname).toBe("/photos"));
    expect(screen.queryByText(/Volviste a Mi espacio/)).not.toBeInTheDocument();
    unmount();

    window.history.pushState({}, "", "/invite?d=abc");
    render(<App />);
    expect(await screen.findByRole("navigation", { name: "Navegación principal" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Invitación" })).not.toBeInTheDocument();
  });
});
