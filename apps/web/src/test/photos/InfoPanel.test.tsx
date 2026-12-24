import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { InfoPanel } from "../../features/photos/viewer/InfoPanel";
import { makePhotoAsset } from "./fixtures";

const show = (overrides: Parameters<typeof makePhotoAsset>[0]) =>
  render(<InfoPanel asset={makePhotoAsset(overrides)} id="info" onClose={vi.fn()} onEditDate={vi.fn()} />);
const source = (device_name: string | null) => ({ device_id: "dev_1", device_name }) as never;

describe("InfoPanel", () => {
  it("does not speak of an unknown device when it says who added the photo", () => {
    show({ added_by: { name: "Carlos", user_id: 9 }, sources: [source(null)] });
    expect(screen.getByText(/^Añadido por Carlos/)).toBeInTheDocument();
    expect(screen.queryByText(/Dispositivo desconocido/)).not.toBeInTheDocument();
  });

  it("still says it when nobody is known to have added it", () => {
    show({ sources: [source(null)] });
    expect(screen.getByText(/Dispositivo desconocido/)).toBeInTheDocument();
  });
});
