import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveBreadcrumb } from "../../api/drive";
import { PathBar, pathFromBreadcrumbs } from "../../features/drive/explorer/PathBar";

const crumbs: DriveBreadcrumb[] = [
  { folder_id: null, name: "Drive" },
  { folder_id: "uni", name: "Universidad" },
  { folder_id: "conta", name: "Contaduría Pública" },
];

function setup(props: Partial<Parameters<typeof PathBar>[0]> = {}) {
  const onNavigate = vi.fn();
  const resolvePath = vi.fn(async (_path: string): Promise<string | null> => "found");
  const view = render(
    <PathBar breadcrumbs={crumbs} editRequest={0} onNavigate={onNavigate} resolvePath={resolvePath} {...props} />,
  );
  return { ...view, onNavigate, resolvePath };
}

describe("PathBar", () => {
  it("builds the typed path from the crumbs", () => {
    expect(pathFromBreadcrumbs(crumbs)).toBe("/Universidad/Contaduría Pública");
    expect(pathFromBreadcrumbs([{ folder_id: null, name: "Drive" }])).toBe("/");
  });

  it("navigates through segments and marks the open folder", () => {
    const { onNavigate } = setup();
    const nav = screen.getByRole("navigation", { name: "Ruta de Drive" });
    fireEvent.click(within(nav).getByRole("button", { name: "Universidad" }));
    expect(onNavigate).toHaveBeenCalledWith("uni");
    fireEvent.click(within(nav).getByRole("button", { name: "Drive" }));
    expect(onNavigate).toHaveBeenCalledWith(null);
    expect(within(nav).getByText("Contaduría Pública").closest("[aria-current]")).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  it("lets the integrator wrap crumbs", () => {
    setup({ renderCrumb: (crumb, item) => <span data-testid={`crumb-${item.folder_id ?? "root"}`}>{crumb}</span> });
    expect(screen.getByTestId("crumb-root")).toBeInTheDocument();
    expect(screen.getByTestId("crumb-conta")).toBeInTheDocument();
  });

  it("collapses the middle of long paths into a menu", () => {
    const long: DriveBreadcrumb[] = [
      ...crumbs,
      { folder_id: "trib", name: "Tributaria" },
      { folder_id: "parciales", name: "Parciales" },
    ];
    const { onNavigate } = setup({ breadcrumbs: long });
    expect(screen.queryByRole("button", { name: "Universidad" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Tributaria" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Mostrar carpetas intermedias" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Contaduría Pública" }));
    expect(onNavigate).toHaveBeenCalledWith("conta");
  });

  it("drops the answer that arrives after leaving", async () => {
    let answer: (folderId: string) => void = () => undefined;
    const { onNavigate, unmount } = setup({
      resolvePath: () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Ruta de la carpeta" }), { key: "Enter" });
    unmount();
    await act(async () => answer("uni"));
    expect(onNavigate).not.toHaveBeenCalled();
  });

  it("edits the path on click, resolves it on Enter and navigates", async () => {
    const { onNavigate, resolvePath } = setup();
    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    const input = screen.getByRole("textbox", { name: "Ruta de la carpeta" }) as HTMLInputElement;
    expect(input).toHaveValue("/Universidad/Contaduría Pública");
    expect(input).toHaveFocus();
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value.length);

    fireEvent.change(input, { target: { value: "/Universidad" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onNavigate).toHaveBeenCalledWith("found"));
    expect(resolvePath).toHaveBeenCalledWith("/Universidad");
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("shows an inline error and keeps editing when the folder does not exist", async () => {
    const { onNavigate } = setup({ resolvePath: vi.fn(async () => Promise.reject(new Error("not_found"))) });
    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    const input = screen.getByRole("textbox", { name: "Ruta de la carpeta" });
    fireEvent.change(input, { target: { value: "/Nada" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(await screen.findByRole("alert")).toHaveTextContent("No existe esa carpeta");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("textbox")).toBeInTheDocument();
    expect(onNavigate).not.toHaveBeenCalled();
  });

  it("cancels with Escape and on blur", () => {
    setup();
    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Escape" });
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    fireEvent.blur(screen.getByRole("textbox"));
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("enters edit mode when the edit request increments", () => {
    const { onNavigate, rerender, resolvePath } = setup();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    act(() => {
      rerender(<PathBar breadcrumbs={crumbs} editRequest={1} onNavigate={onNavigate} resolvePath={resolvePath} />);
    });
    expect(screen.getByRole("textbox", { name: "Ruta de la carpeta" })).toHaveFocus();
  });

  it("types the root as a slash", () => {
    setup({ breadcrumbs: [{ folder_id: null, name: "Drive" }] });
    expect(screen.getByText("Drive").closest("[aria-current]")).toHaveAttribute("aria-current", "page");
    fireEvent.click(screen.getByRole("button", { name: "Escribir una ruta" }));
    expect(screen.getByRole("textbox")).toHaveValue("/");
  });
});
