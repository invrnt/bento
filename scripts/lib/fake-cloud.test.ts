import { expect, test } from "bun:test";
import { documentUpload, fromWire, vaultChannels } from "./fake-cloud";

test("wire values decode to plain JSON", () => {
  expect(
    fromWire({
      __dc: "FakeChat",
      f: { id: 5, kind: { __enum: "TelegramChatKind", v: "channel" }, tags: { __tuple: [1, 2] } },
    }),
  ).toEqual({ id: 5, kind: "channel", tags: [1, 2] });
  expect([...fromWire({ __bytes: "AQI=" })]).toEqual([1, 2]);
  expect(documentUpload(new Uint8Array([1]), "a.txt").f).toEqual({
    source: { __bytes: "AQ==" },
    filename: "a.txt",
    mime_type: null,
    kind: null,
  });
});

test("vault channels come from the about markers", () => {
  expect(
    vaultChannels([
      { id: 1, about: "Bento\nbento:v1:files:vlt_abc" },
      { id: 2, about: "bento:v1:inbox:vlt_abc\n" },
      { id: 3, about: "nothing" },
    ]),
  ).toEqual({ files: 1, inbox: 2 });
});
