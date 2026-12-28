import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CleanupKind } from "../../api/cleanup";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { CleanupPage } from "../../features/cleanup/CleanupPage";
import { burstReview, group, makeCleanupApi, photo, review } from "./fixtures";

afterEach(() => clearToasts());

describe("CleanupPage", () => {
  it("shows the suggestion, the space it frees and moves it to the trash", async () => {
    const api = makeCleanupApi({ getReview: vi.fn().mockResolvedValue(burstReview()) });
    render(
      <>
        <CleanupPage api={api} />
        <ToastViewport />
      </>,
    );

    const section = await screen.findByRole("region", { name: "4 fotos parecidas" });
    expect(within(section).getByText("Mejor")).toBeInTheDocument();
    const keeper = within(section).getByRole("checkbox", { name: "Mover a.jpg a la papelera" });
    const favorite = within(section).getByRole("checkbox", { name: "Mover fav.jpg a la papelera" });
    expect(keeper).not.toBeChecked();
    expect(favorite).not.toBeChecked();
    expect(within(section).getByRole("checkbox", { name: "Mover b.jpg a la papelera" })).toBeChecked();
    expect(screen.getByText("2 elementos · liberarás 3,8 MB")).toBeInTheDocument();

    // A real checkbox input: focusable, toggled with Space.
    fireEvent.click(within(section).getByRole("checkbox", { name: "Mover c.jpg a la papelera" }));
    expect(screen.getByText("1 elemento · liberarás 977 KB")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Mover a la papelera" }));
    await waitFor(() => expect(api.moveToTrash).toHaveBeenCalledWith(["b"]));
    expect(await screen.findByText("Movido a la papelera")).toBeInTheDocument();
  });

  it("switches reviews and shows each empty state", async () => {
    const api = makeCleanupApi();
    render(<CleanupPage api={api} />);
    expect(await screen.findByText("Sin fotos repetidas")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: "Capturas de pantalla" }));
    expect(await screen.findByText("Sin capturas antiguas")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "Videos grandes" }));
    expect(await screen.findByText("Sin videos")).toBeInTheDocument();
    const kinds = vi.mocked(api.getReview).mock.calls.map(([kind]) => kind as CleanupKind);
    expect(kinds).toEqual(["similar", "screenshots", "large_videos"]);
  });

  it("groups screenshots by month and selects a whole group", async () => {
    const api = makeCleanupApi({
      getReview: vi
        .fn()
        .mockResolvedValue(
          review("screenshots", [group("2026-03", [photo("s1"), photo("s2")]), group("unknown", [photo("s3")])]),
        ),
    });
    render(<CleanupPage api={api} initialKind="screenshots" />);

    const march = await screen.findByRole("region", { name: "marzo de 2026" });
    expect(screen.getByRole("region", { name: "Sin fecha" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Mover a la papelera" })).toBeDisabled();
    fireEvent.click(within(march).getByRole("button", { name: "Seleccionar todo en «marzo de 2026»" }));
    expect(screen.getByText("2 elementos · liberarás 1,9 MB")).toBeInTheDocument();
    expect(within(march).getByRole("button", { name: "Seleccionar todo en «marzo de 2026»" })).toHaveTextContent(
      "Quitar selección",
    );
  });

  it("goes back to Photos", async () => {
    const onBack = vi.fn();
    render(<CleanupPage api={makeCleanupApi()} onBack={onBack} />);
    fireEvent.click(await screen.findByRole("button", { name: "Fotos" }));
    expect(onBack).toHaveBeenCalled();
  });
});
