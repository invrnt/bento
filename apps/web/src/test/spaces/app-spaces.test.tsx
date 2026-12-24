import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../../api/client";
import { App } from "../../app/App";
import { clearToasts } from "../../components/Toast";
import type { FakeRequest } from "../core/testkit";
import { FakeHttpError, fakeApi, installMemoryStorage } from "../core/testkit";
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

  it("switches with Ctrl+3 and ignores the answers of the space that was left", async () => {
    let answerFamily: (value: unknown) => void = () => undefined;
    routeApi({
      "GET /photos/timeline": (request: FakeRequest) =>
        request.query.get("space") === "spc_fam"
          ? new Promise((resolve) => {
              answerFamily = resolve;
            })
          : timelineOf("club.jpg"),
    });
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

  it("shows the download of a space inside it", async () => {
    const downloading = makeSpace({ bootstrap: { done: 1240, total: 3000 } });
    routeApi({ "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, downloading], limit: 4 } });
    window.history.pushState({}, "", "/spaces/spc_fam/drive");
    render(<App />);
    expect(await screen.findByText("Descargando Familia…")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Descargando Familia…" })).toBeInTheDocument();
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
