import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { generate, outputPath, requestReachable, snapshotPath, typeName } from "./generate-api-types.mjs";

const document = {
  openapi: "3.1.0",
  paths: {
    "/api/things": {
      get: {
        responses: { 200: { content: { "application/json": { schema: { $ref: "#/components/schemas/ThingOut" } } } } },
      },
      post: {
        requestBody: { content: { "application/json": { schema: { $ref: "#/components/schemas/ThingIn" } } } },
        responses: { 200: { content: { "application/json": { schema: { $ref: "#/components/schemas/ThingOut" } } } } },
      },
    },
  },
  components: {
    schemas: {
      ThingIn: {
        properties: {
          label: { anyOf: [{ type: "string" }, { type: "null" }] },
          name: { type: "string" },
          tags: { items: { type: "string" }, type: "array" },
          options: { $ref: "#/components/schemas/Options" },
        },
        required: ["name"],
        type: "object",
      },
      Options: { properties: { size: { type: "integer" } }, type: "object" },
      ThingOut: {
        description: "A thing.",
        properties: {
          box: { prefixItems: [{ type: "integer" }, { type: "integer" }], type: "array" },
          counts: { additionalProperties: { type: "integer" }, type: "object" },
          degrees: { enum: [90, -90, 180] },
          extra: { additionalProperties: true, type: "object" },
          ids: { items: { anyOf: [{ type: "string" }, { type: "integer" }] }, type: "array" },
          kind: { description: "Where it came from.", type: "string" },
          owner: { anyOf: [{ type: "string" }, { type: "null" }], "x-omitted-when-null": true },
          parent: { anyOf: [{ $ref: "#/components/schemas/ThingOut" }, { type: "null" }] },
          raw: {},
        },
        required: ["kind"],
        type: "object",
      },
      bento__routes_a__ImportRequest: { properties: { all: { type: "boolean" } }, type: "object" },
    },
  },
};

describe("generate-api-types", () => {
  it("treats request-side schemas, transitively, apart from response-only ones", () => {
    expect([...requestReachable(document)].sort()).toEqual(["Options", "ThingIn"]);
  });

  it("makes response-only fields required, except those the engine leaves out", () => {
    const output = generate(document, "openapi.json");

    expect(output).toContain(`export type ThingIn = {
  label?: string | null;
  name: string;
  options?: Options;
  tags?: string[];
};`);
    expect(output).toContain(`/** A thing. */
export type ThingOut = {
  box: [number, number];
  counts: Record<string, number>;
  degrees: 90 | -90 | 180;
  extra: Record<string, unknown>;
  ids: (string | number)[];
  /** Where it came from. */
  kind: string;
  owner?: string | null;
  parent: ThingOut | null;
  raw: unknown;
};`);
    expect(output).toContain("export type Options = {\n  size?: number;\n};");
  });

  it("emits a header, sorted names and valid identifiers for FastAPI-qualified names", () => {
    const output = generate(document, "openapi.json");

    expect(output.startsWith("// generated — do not edit.\n")).toBe(true);
    expect(output.indexOf("export type Options")).toBeLessThan(output.indexOf("export type ThingIn"));
    expect(output).toContain("export type bento__routes_a__ImportRequest = {");
    expect(typeName("Body_upload-asset")).toBe("Body_upload_asset");
    expect(typeName("1Thing")).toBe("_1Thing");
    expect(output.endsWith("};\n")).toBe(true);
  });

  it("is deterministic", () => {
    expect(generate(document)).toBe(generate(structuredClone(document)));
  });

  it("matches the checked-in file (run `npm run generate:api` after refreshing the OpenAPI snapshot)", () => {
    const snapshot = JSON.parse(readFileSync(snapshotPath, "utf8"));

    expect(readFileSync(outputPath, "utf8")).toBe(generate(snapshot));
  });
});
