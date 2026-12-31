import { describe, expect, it } from "vitest";

import { initials } from "../../features/account/AccountAvatar";

describe("initials", () => {
  it("takes the first letter of the first and last words", () => {
    expect(initials("Ana García")).toBe("AG");
    expect(initials("  álvaro  de la  peña ")).toBe("ÁP");
    expect(initials("juan")).toBe("J");
  });

  it("keeps characters outside the Basic Multilingual Plane whole", () => {
    expect(initials("𝓙uan Grisales")).toBe("𝓙G");
  });

  it("keeps emoji sequences and combining marks together", () => {
    expect(initials("👩‍💻")).toBe("👩‍💻");
    expect(initials("👍🏽 Juan")).toBe("👍🏽J");
    expect(initials("🇨🇴 Juan")).toBe("🇨🇴J");
    expect(initials("e\u0301lia")).toBe("E\u0301");
  });

  it("falls back to a dot without words", () => {
    expect(initials("   ")).toBe("·");
  });
});
