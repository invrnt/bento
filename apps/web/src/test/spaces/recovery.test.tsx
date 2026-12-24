import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RecoverySection } from "../../features/recovery/RecoverySection";
import { spacesStore } from "../../features/spaces/spacesStore";
import { installMemoryStorage } from "../core/testkit";
import { routeSpaces } from "./peopleKit";

beforeEach(() => installMemoryStorage());
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Kit de recuperación", () => {
  it("speaks of the shared spaces only where they are on", async () => {
    const api = routeSpaces();
    render(<RecoverySection vault={null} />);
    expect(await screen.findByText(/También recupera tus espacios compartidos\.$/)).toBeInTheDocument();

    api.on("GET /spaces", { can_create: false, enabled: false, items: [], limit: 0 });
    await spacesStore.refresh();
    expect(await screen.findByText(/solo lo verás al generarlo\.$/)).toBeInTheDocument();
  });
});
