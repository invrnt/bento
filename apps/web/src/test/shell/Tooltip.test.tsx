import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { IconButton } from "../../components/IconButton";

describe("Tooltip", () => {
  it("centres on the trigger by default and lines up with its end edge on request", () => {
    render(
      <>
        <IconButton icon={<span />} label="Centrado" tooltipSide="bottom" />
        <IconButton icon={<span />} label="Al borde" tooltipAlign="end" tooltipSide="bottom" />
      </>,
    );
    const [centered, end] = screen.getAllByRole("tooltip", { hidden: true });
    expect(centered).toHaveClass("left-1/2", "-translate-x-1/2");
    expect(end).toHaveClass("right-0");
    expect(end).not.toHaveClass("left-1/2");
  });
});
