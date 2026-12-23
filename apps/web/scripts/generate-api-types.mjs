#!/usr/bin/env node
// Generates `src/api/generated/schema.ts` from the backend's checked-in OpenAPI snapshot, the same file the Android
// client is generated from (`apps/android/core/api/openapi.json`). Dependency-free and deterministic: the same snapshot
// always yields byte-identical output, so `--check` can fail CI on a stale file.
//
//   node scripts/generate-api-types.mjs           # rewrite the generated file
//   node scripts/generate-api-types.mjs --check   # exit 1 when it differs from the snapshot
//
// Mapping (OpenAPI 3.1 as FastAPI/Pydantic v2 emit it): every component schema becomes one exported type with the
// same name; `$ref` -> that name, `anyOf`/`oneOf` -> union, `enum`/`const` -> literal union, `prefixItems` -> tuple,
// `additionalProperties` -> `Record<string, T>`, `{}` -> `unknown`. Optionality: a schema only reachable from responses
// has every property required (Pydantic always serializes every field, defaults included); a schema reachable from a
// request body or parameter keeps the snapshot's `required` list, since the client may omit defaulted fields. The
// engine leaves out a property marked `x-omitted-when-null` in the snapshot instead of sending `null`: it is optional.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const snapshotPath = resolve(here, "../../android/core/api/openapi.json");
export const outputPath = resolve(here, "../src/api/generated/schema.ts");

const identifierPattern = /^[A-Za-z_$][A-Za-z0-9_$]*$/;
const refPrefix = "#/components/schemas/";

/** Renders the TypeScript module for an OpenAPI document. */
export function generate(document, source = "apps/android/core/api/openapi.json") {
  const schemas = document.components?.schemas ?? {};
  const requestSide = requestReachable(document);
  const lines = [
    "// generated — do not edit.",
    `// Source: ${source} (backend OpenAPI snapshot, ${document.openapi ?? "unknown"}).`,
    "// Regenerate: npm --prefix apps/web run generate:api (after refreshing the snapshot).",
    "",
  ];
  for (const name of Object.keys(schemas).sort()) {
    const schema = schemas[name];
    const context = { allRequired: !requestSide.has(name) };
    const doc = docComment(schema.description, "");
    if (doc) lines.push(doc);
    lines.push(`export type ${typeName(name)} = ${render(schema, context, "")};`, "");
  }
  return `${lines.join("\n").trimEnd()}\n`;
}

/** The TypeScript name for a component schema (FastAPI qualifies colliding names with `__`; they stay valid). */
export function typeName(name) {
  const cleaned = name.replace(/[^A-Za-z0-9_$]/g, "_");
  return /^[0-9]/.test(cleaned) ? `_${cleaned}` : cleaned;
}

/** Component schemas referenced, directly or transitively, by any request body or parameter. */
export function requestReachable(document) {
  const roots = [];
  for (const operations of Object.values(document.paths ?? {})) {
    for (const operation of Object.values(operations ?? {})) {
      if (!operation || typeof operation !== "object") continue;
      for (const parameter of operation.parameters ?? []) roots.push(parameter.schema);
      for (const media of Object.values(operation.requestBody?.content ?? {})) roots.push(media.schema);
    }
  }
  const schemas = document.components?.schemas ?? {};
  const seen = new Set();
  const visit = (node) => {
    if (Array.isArray(node)) {
      for (const item of node) visit(item);
      return;
    }
    if (!node || typeof node !== "object") return;
    if (typeof node.$ref === "string" && node.$ref.startsWith(refPrefix)) {
      const name = node.$ref.slice(refPrefix.length);
      if (!seen.has(name)) {
        seen.add(name);
        visit(schemas[name]);
      }
    }
    for (const value of Object.values(node)) visit(value);
  };
  visit(roots);
  return seen;
}

function render(schema, context, indent) {
  if (schema === true || schema === undefined || schema === null) return "unknown";
  if (schema === false) return "never";
  if (typeof schema.$ref === "string") {
    if (!schema.$ref.startsWith(refPrefix)) throw new Error(`Unsupported $ref: ${schema.$ref}`);
    return typeName(schema.$ref.slice(refPrefix.length));
  }
  if ("const" in schema) return JSON.stringify(schema.const);
  if (Array.isArray(schema.enum)) return union(schema.enum.map((value) => JSON.stringify(value)));
  for (const key of ["anyOf", "oneOf"]) {
    if (Array.isArray(schema[key])) return union(schema[key].map((member) => render(member, context, indent)));
  }
  if (Array.isArray(schema.allOf)) {
    const members = [...new Set(schema.allOf.map((member) => render(member, context, indent)))];
    return members.length === 1 ? members[0] : members.map(wrap).join(" & ");
  }
  if (Array.isArray(schema.type)) {
    return union(schema.type.map((type) => render({ ...schema, type }, context, indent)));
  }
  switch (schema.type) {
    case "string":
      return schema.format === "binary" ? "Blob" : "string";
    case "integer":
    case "number":
      return "number";
    case "boolean":
      return "boolean";
    case "null":
      return "null";
    case "array":
      if (Array.isArray(schema.prefixItems)) {
        return `[${schema.prefixItems.map((item) => render(item, context, indent)).join(", ")}]`;
      }
      return schema.items === undefined ? "unknown[]" : `${wrap(render(schema.items, context, indent))}[]`;
    case "object":
      return renderObject(schema, context, indent);
    case undefined:
      return schema.properties ? renderObject(schema, context, indent) : "unknown";
    default:
      throw new Error(`Unsupported schema type: ${JSON.stringify(schema.type)}`);
  }
}

function renderObject(schema, context, indent) {
  const properties = Object.entries(schema.properties ?? {});
  const extra = schema.additionalProperties;
  const hasExtra = extra !== undefined && extra !== false;
  const extraType = hasExtra ? render(extra === true ? {} : extra, context, indent) : null;
  if (properties.length === 0) return extraType === null ? "Record<string, unknown>" : `Record<string, ${extraType}>`;
  const required = new Set(schema.required ?? []);
  const inner = `${indent}  `;
  const members = [];
  for (const [key, property] of properties.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
    const doc = docComment(property?.description, inner);
    if (doc) members.push(doc);
    const sent = context.allRequired && !property?.["x-omitted-when-null"];
    const optional = sent || required.has(key) ? "" : "?";
    const name = identifierPattern.test(key) ? key : JSON.stringify(key);
    members.push(`${inner}${name}${optional}: ${render(property, context, inner)};`);
  }
  // Declared properties must fit the index signature, so extra keys are typed loosely.
  if (extraType !== null) members.push(`${inner}[key: string]: unknown;`);
  return `{\n${members.join("\n")}\n${indent}}`;
}

function union(members) {
  const unique = [...new Set(members)];
  if (unique.includes("unknown")) return "unknown";
  return unique.length === 0 ? "never" : unique.map(wrap).join(" | ");
}

/** Parenthesizes unions and intersections so they compose (`(A | B)[]`). */
function wrap(type) {
  if (!/[|&]/.test(type) || type.startsWith("{")) return type;
  return /^\(.*\)$/.test(type) && balanced(type.slice(1, -1)) ? type : `(${type})`;
}

function balanced(text) {
  let depth = 0;
  for (const char of text) {
    if ("([{<".includes(char)) depth += 1;
    else if (")]}>".includes(char)) depth -= 1;
    if (depth < 0) return false;
  }
  return depth === 0;
}

function docComment(text, indent) {
  if (typeof text !== "string" || !text.trim()) return null;
  const body = text.trim().replaceAll("*/", "*\\/").split("\n");
  if (body.length === 1) return `${indent}/** ${body[0]} */`;
  return [`${indent}/**`, ...body.map((line) => `${indent} *${line ? ` ${line}` : ""}`), `${indent} */`].join("\n");
}

function main(argv) {
  const check = argv.includes("--check");
  const document = JSON.parse(readFileSync(snapshotPath, "utf8"));
  const source = relative(resolve(here, "../../.."), snapshotPath).split("\\").join("/");
  const output = generate(document, source);
  let current = null;
  try {
    current = readFileSync(outputPath, "utf8");
  } catch {
    current = null;
  }
  const display = relative(process.cwd(), outputPath) || outputPath;
  if (check) {
    if (current === output) return 0;
    console.error(`${display} is stale: run \`npm --prefix apps/web run generate:api\` and commit the result.`);
    return 1;
  }
  if (current !== output) {
    mkdirSync(dirname(outputPath), { recursive: true });
    writeFileSync(outputPath, output);
  }
  console.log(`${current === output ? "unchanged" : "wrote"} ${display}`);
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
