import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { InlineRename, renameSelectionEnd } from "../../features/drive/explorer/InlineRename";

function setup(value: string, kind: "asset" | "folder" = "asset") {
  const onSubmit = vi.fn();
  const onCancel = vi.fn();
  const label = `Nuevo nombre de ${value}`;
  render(<InlineRename kind={kind} label={label} onCancel={onCancel} onSubmit={onSubmit} value={value} />);
  const input = screen.getByRole("textbox", { name: label }) as HTMLInputElement;
  return { input, onCancel, onSubmit };
}

describe("renameSelectionEnd", () => {
  it("stops before the last dot for files and selects everything for folders and dotfiles", () => {
    expect(renameSelectionEnd("factura.final.pdf", "asset")).toBe(13);
    expect(renameSelectionEnd("sin-extension", "asset")).toBe(13);
    expect(renameSelectionEnd(".env", "asset")).toBe(4);
    expect(renameSelectionEnd("v1.2", "folder")).toBe(4);
  });
});

describe("InlineRename", () => {
  it("focuses on mount and selects the name without its extension", () => {
    const { input } = setup("Notas parcial.xlsx");
    expect(input).toHaveFocus();
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe("Notas parcial".length);
  });

  it("selects the whole folder name", () => {
    const { input } = setup("Impuestos 2026", "folder");
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe("Impuestos 2026".length);
  });

  it("submits the trimmed name on Enter, once even if blur follows", () => {
    const { input, onCancel, onSubmit } = setup("a.pdf");
    fireEvent.change(input, { target: { value: "  b.pdf  " } });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.blur(input);
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith("b.pdf");
    expect(onCancel).not.toHaveBeenCalled();
  });

  it("cancels on Enter when the name is empty or unchanged", () => {
    const empty = setup("a.pdf");
    fireEvent.change(empty.input, { target: { value: "   " } });
    fireEvent.keyDown(empty.input, { key: "Enter" });
    expect(empty.onCancel).toHaveBeenCalledTimes(1);
    expect(empty.onSubmit).not.toHaveBeenCalled();
  });

  it("cancels on Enter when unchanged", () => {
    const { input, onCancel, onSubmit } = setup("a.pdf");
    fireEvent.change(input, { target: { value: " a.pdf " } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("cancels on Escape without letting the key reach page handlers, and ignores the following blur", () => {
    const pageHandler = vi.fn();
    document.addEventListener("keydown", pageHandler);
    const { input, onCancel, onSubmit } = setup("a.pdf");
    fireEvent.change(input, { target: { value: "b.pdf" } });
    fireEvent.keyDown(input, { key: "Escape" });
    fireEvent.blur(input);
    document.removeEventListener("keydown", pageHandler);
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(pageHandler).not.toHaveBeenCalled();
  });

  it("submits on blur", () => {
    const { input, onSubmit } = setup("a.pdf");
    fireEvent.change(input, { target: { value: "c.pdf" } });
    fireEvent.blur(input);
    expect(onSubmit).toHaveBeenCalledWith("c.pdf");
  });

  it("keeps clicks and presses from reaching the parent", () => {
    const parentClick = vi.fn();
    const parentPointer = vi.fn();
    const parentKey = vi.fn();
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: test harness standing in for an entry card
      <div onClick={parentClick} onKeyDown={parentKey} onPointerDown={parentPointer}>
        <InlineRename kind="asset" label="Nuevo nombre" onCancel={vi.fn()} onSubmit={vi.fn()} value="a.pdf" />
      </div>,
    );
    const input = screen.getByRole("textbox", { name: "Nuevo nombre" });
    fireEvent.pointerDown(input);
    fireEvent.click(input);
    fireEvent.keyDown(input, { key: "a" });
    expect(parentClick).not.toHaveBeenCalled();
    expect(parentPointer).not.toHaveBeenCalled();
    expect(parentKey).not.toHaveBeenCalled();
    expect(input).toHaveAttribute("draggable", "false");
  });

  it("shows the Enter / Esc hint and links it to the field", () => {
    const { input } = setup("a.pdf");
    const hint = document.getElementById(input.getAttribute("aria-describedby") ?? "");
    expect(hint).toHaveTextContent("Intro");
    expect(hint).toHaveTextContent("guardar");
    expect(hint).toHaveTextContent("Esc");
    expect(hint).toHaveTextContent("cancelar");
  });
});
