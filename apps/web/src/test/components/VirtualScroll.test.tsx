import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { VirtualGrid } from "../../components/VirtualGrid";
import { VirtualList } from "../../components/VirtualList";

const items = Array.from({ length: 12 }, (_, index) => `item-${index}`);

// Chromium (WebView2 on Windows) applies overscroll-behavior even when the scroller has nothing to
// scroll, so a filled grid taller than its content swallowed the wheel instead of scrolling the page.
describe("virtual scrollers", () => {
  it("lets the wheel chain from the grid to the page", () => {
    render(
      <VirtualGrid
        ariaLabel="grid"
        fill
        getKey={(item) => item}
        items={items}
        renderItem={(item) => <span>{item}</span>}
        rowHeight={120}
      />,
    );

    expect(screen.getByRole("grid", { name: "grid" })).not.toHaveClass("overscroll-contain");
  });

  it("lets the wheel chain from the list to the page", () => {
    const { container } = render(
      <VirtualList
        ariaLabel="list"
        estimateSize={40}
        fill
        getKey={(item) => item}
        items={items}
        renderItem={(item) => <span>{item}</span>}
      />,
    );

    expect(container.firstElementChild).toHaveClass("overflow-y-auto");
    expect(container.firstElementChild).not.toHaveClass("overscroll-contain");
  });
});
