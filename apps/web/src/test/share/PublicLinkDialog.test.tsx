import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "../../api/client";
import type { PublicLink } from "../../api/publicLinks";
import { clearToasts, ToastViewport } from "../../components/Toast";
import type { PublicLinkApi, PublicLinkTarget } from "../../features/share/PublicLinkDialog";
import { PublicLinkDialog } from "../../features/share/PublicLinkDialog";
import { formatLinkExpiry } from "../../features/share/publicLinkFormat";

const link: PublicLink = {
  asset_id: "asset_1",
  created_at: "2027-01-01T10:00:00Z",
  expires_at: "2027-01-08T10:00:00Z",
  filename: "playa.jpg",
  id: "AbCdEfGhIjKlMnOp",
  quality: "standard",
  size_bytes: 412_000,
  url: "https://bento.example/s/AbCdEfGhIjKlMnOp#key",
};

const photo: PublicLinkTarget = { id: "asset_1", mimeType: "image/jpeg", name: "playa.jpg" };

function renderDialog(api: PublicLinkApi, target: PublicLinkTarget = photo, onClose = vi.fn()) {
  render(
    <>
      <PublicLinkDialog api={api} onClose={onClose} target={target} />
      <ToastViewport />
    </>,
  );
  return onClose;
}

describe("PublicLinkDialog", () => {
  afterEach(() => act(() => clearToasts()));

  it("creates a 7-day standard link by default, copies it and shows it", async () => {
    const create = vi.fn(async () => link);
    const copy = vi.fn(async () => true);
    renderDialog({ copy, create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("button", { name: "Crear enlace" }));

    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("asset_1", { lang: "es", quality: "standard", ttlDays: 7 }),
    );
    expect(copy).toHaveBeenCalledWith(link.url);
    expect(await screen.findByRole("textbox", { name: "Enlace" })).toHaveValue(link.url);
    expect(screen.getByText("Enlace creado y copiado")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Borrar enlace" })).toBeInTheDocument();
  });

  it("sends the chosen size and expiry", async () => {
    const create = vi.fn(async () => link);
    renderDialog({ copy: async () => true, create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("radio", { name: "Original" }));
    fireEvent.click(screen.getByRole("radio", { name: "1 día" }));
    fireEvent.click(screen.getByRole("button", { name: "Crear enlace" }));

    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("asset_1", { lang: "es", quality: "original", ttlDays: 1 }),
    );
  });

  it("offers only the standard size for formats a browser cannot show", async () => {
    renderDialog({ list: async () => ({ available: true, items: [] }) }, { ...photo, mimeType: "image/heic" });

    expect(await screen.findByText(/se comparte en tamaño estándar/)).toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "Original" })).not.toBeInTheDocument();
  });

  it("opens on the live link when the photo already has one", async () => {
    renderDialog({ list: async () => ({ available: true, items: [link] }) });

    expect(await screen.findByRole("textbox", { name: "Enlace" })).toHaveValue(link.url);
    expect(screen.queryByRole("button", { name: "Crear enlace" })).not.toBeInTheDocument();
  });

  it("asks once more before deleting, then closes", async () => {
    const remove = vi.fn(async () => undefined);
    const onClose = renderDialog({ list: async () => ({ available: true, items: [link] }), remove });

    fireEvent.click(await screen.findByRole("button", { name: "Borrar enlace" }));
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "¿Borrar? Nadie podrá abrirlo" }));

    await waitFor(() => expect(remove).toHaveBeenCalledWith(link.id));
    expect(onClose).toHaveBeenCalled();
  });

  it("explains the daily limit in plain words", async () => {
    const create = vi.fn(async () => {
      throw new ApiError("limit", 429, { error: { code: "public_link_daily_limit" } });
    });
    renderDialog({ create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("button", { name: "Crear enlace" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("Creaste muchos enlaces hoy");
  });
});

describe("formatLinkExpiry", () => {
  const now = Date.parse("2027-01-01T10:00:00Z");

  it("counts days, then hours, then minutes", () => {
    expect(formatLinkExpiry("2027-01-08T10:00:00Z", now)).toMatch(/^Caduca en 7 días · /);
    expect(formatLinkExpiry("2027-01-02T10:00:00Z", now)).toMatch(/^Caduca en 24 h · /);
    expect(formatLinkExpiry("2027-01-01T10:20:00Z", now)).toMatch(/^Caduca en unos minutos · /);
  });
});
