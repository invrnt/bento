import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { PublicLink } from "../../api/publicLinks";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { PublicLinksCard } from "../../features/settings/PublicLinksCard";

const link: PublicLink = {
  album_id: null,
  asset_id: "asset_1",
  asset_ids: [],
  created_at: "2027-01-01T10:00:00Z",
  expires_at: "2099-01-08T10:00:00Z",
  filename: "playa.jpg",
  id: "AbCdEfGhIjKlMnOp",
  kind: "photo",
  quality: "original",
  size_bytes: 412_000,
  url: "https://bento.example/s/AbCdEfGhIjKlMnOp#key",
};

describe("PublicLinksCard", () => {
  afterEach(() => act(() => clearToasts()));

  it("stays hidden when this engine cannot make links", async () => {
    const list = vi.fn(async () => ({ available: false, items: [] }));
    const { container } = render(<PublicLinksCard api={{ list }} />);
    await waitFor(() => expect(list).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });

  it("shows an empty state", async () => {
    render(<PublicLinksCard api={{ list: async () => ({ available: true, items: [] }) }} />);
    expect(await screen.findByText(/Aún no has compartido nada con un enlace/)).toBeInTheDocument();
  });

  it("lists links, copies one and deletes it after confirming", async () => {
    const copy = vi.fn(async () => true);
    const remove = vi.fn(async () => undefined);
    render(
      <>
        <PublicLinksCard api={{ copy, list: async () => ({ available: true, items: [link] }), remove }} />
        <ToastViewport />
      </>,
    );

    const row = (await screen.findByText("playa.jpg")).closest("li") as HTMLElement;
    expect(within(row).getByText(/^Original · Caduca en/)).toBeInTheDocument();

    fireEvent.click(within(row).getByRole("button", { name: "Copiar" }));
    await waitFor(() => expect(copy).toHaveBeenCalledWith(link.url));

    fireEvent.click(within(row).getByRole("button", { name: "Borrar enlace" }));
    fireEvent.click(within(row).getByRole("button", { name: "¿Borrar? Nadie podrá abrirlo" }));

    await waitFor(() => expect(remove).toHaveBeenCalledWith(link.id));
    await waitFor(() => expect(screen.queryByText("playa.jpg")).not.toBeInTheDocument());
    expect(screen.getByText(/Aún no has compartido nada/)).toBeInTheDocument();
  });
});
