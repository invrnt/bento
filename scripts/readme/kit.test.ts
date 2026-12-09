import { expect, test } from "bun:test";
import { Ctx, escapeXml, measure, n, oklch, Scene, sortedChars } from "./kit";

test("numbers, colors and text measure like the Python kit did", () => {
  expect([n(0.125), n(-0.001), n(12), n(3.456), n(2.5)]).toEqual(["0.12", "0", "12", "3.46", "2.5"]);
  expect(oklch(0.515, 0.2, 268)).toBe("#3857d8");
  expect(measure("Hello world", 14, 600)).toBe(77.16799999999999);
  expect(escapeXml(`<a href="x">'&'</a>`)).toBe("&lt;a href=&quot;x&quot;&gt;&#x27;&amp;&#x27;&lt;/a&gt;");
  expect(sortedChars(new Set(["b", "é", "A"]))).toBe("Abé");
});

test("keyword arguments ride in a trailing object", () => {
  const s = new Scene(new Ctx("en", "light", false), 10, { title: "t" });
  expect(s.text(1, 2, "Hi", 12, { font: "mono", fill: "#000" })).toBe(
    '<text x="1" y="2" font-size="12" fill="#000" class="m">Hi</text>',
  );
  expect(s.rect(0, 0, 4, 4, 2, null, "#111")).toBe(
    '<rect x="0" y="0" width="4" height="4" rx="2" fill="none" stroke="#111" stroke-width="1"/>',
  );
});
