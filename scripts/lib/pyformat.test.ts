import { expect, test } from "bun:test";
import { pyFixed, pyRound } from "./pyformat";

test("pyFixed matches Python's fixed-point formatting", () => {
  expect(pyFixed(0.125, 2)).toBe("0.12");
  expect(pyFixed(0.375, 2)).toBe("0.38");
  expect(pyFixed(4.25, 1)).toBe("4.2");
  expect(pyFixed(4.35, 1)).toBe("4.3"); // 4.35 is 4.3499999... as a double
  expect(pyFixed(2.675, 2)).toBe("2.67");
  expect(pyFixed(-0.004, 2)).toBe("-0.00");
  expect(pyFixed(-0, 2)).toBe("-0.00");
  expect(pyFixed(1e21, 1)).toBe("1000000000000000000000.0");
  expect(pyFixed(12.5, 0)).toBe("12");
  expect(pyFixed(Number.NaN, 1)).toBe("nan");
  expect(pyFixed(33.3333333, 3)).toBe("33.333");
});

test("pyRound rounds ties to even", () => {
  expect([pyRound(16.5), pyRound(19.5), pyRound(-0.5), pyRound(2.4), pyRound(2.6)]).toEqual([16, 20, 0, 2, 3]);
});
