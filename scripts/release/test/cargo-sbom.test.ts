import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { cargoSbom, closure, parseCargoLock } from "../src/cargo-sbom.ts";
import { ReleaseError } from "../src/errors.ts";
import { REPO, throwsType } from "./helpers.ts";

const LOCK = `version = 4

[[package]]
name = "app"
version = "0.2.0"
dependencies = [
 "lib",
 "serde 1.0.0",
]

[[package]]
name = "lib"
version = "0.2.0"
dependencies = [
 "rand",
]

[[package]]
name = "other"
version = "0.2.0"
dependencies = [
 "serde 2.0.0",
]

[[package]]
name = "rand"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "${"a".repeat(64)}"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "${"b".repeat(64)}"

[[package]]
name = "serde"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "${"c".repeat(64)}"
`;

describe("Cargo SBOM", () => {
  test("lists the locked crates one workspace member links, nothing else", () => {
    const names = closure(parseCargoLock(LOCK), "app").map((pkg) => `${pkg.name}@${pkg.version}`);
    expect(names.sort()).toEqual(["lib@0.2.0", "rand@0.9.0", "serde@1.0.0"]);
    const bom = cargoSbom(LOCK, "app", { name: "App", version: "0.1.1", timestamp: "2026-12-08T00:00:00+00:00" }) as {
      specVersion: string;
      metadata: { component: { version: string } };
      components: { purl: string; hashes?: { content: string }[] }[];
    };
    expect(bom.specVersion).toBe("1.5");
    expect(bom.metadata.component.version).toBe("0.1.1");
    expect(bom.components.map((c) => c.purl)).toEqual(["pkg:cargo/rand@0.9.0", "pkg:cargo/serde@1.0.0"]);
    expect(bom.components[1]?.hashes?.[0]?.content).toBe("b".repeat(64));
    expect(JSON.stringify(cargoSbom(LOCK, "app", { name: "App", version: "0.1.1", timestamp: "t" }))).toBe(
      JSON.stringify(cargoSbom(LOCK, "app", { name: "App", version: "0.1.1", timestamp: "t" })),
    );
    throwsType(() => closure(parseCargoLock(LOCK), "missing"), ReleaseError);
  });

  test("the engine's real lock resolves for the CLI and the Android library", () => {
    const lock = readFileSync(join(REPO, "apps/engine/Cargo.lock"), "utf8");
    for (const crate of ["bento-cli", "bento-ffi"]) {
      const bom = cargoSbom(lock, crate, { name: crate, version: "0.0.0", timestamp: "t" }) as {
        components: { purl: string }[];
      };
      expect(bom.components.length).toBeGreaterThan(20);
      expect(bom.components.every((c) => c.purl.startsWith("pkg:cargo/"))).toBe(true);
    }
  });
});
