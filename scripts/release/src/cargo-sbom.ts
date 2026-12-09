/**
 * A CycloneDX 1.5 SBOM of the crates one Rust workspace member links, read straight from `apps/engine/Cargo.lock`
 * (no cargo plugin). Components use the same `pkg:cargo` purls and SHA-256 checksums as the desktop app's
 * embedded SBOM (apps/desktop/scripts/generate-sbom.mjs). The lock file is not per target, so the closure is a
 * superset: it also lists crates only another platform links.
 */

import { createHash } from "node:crypto";
import { ReleaseError } from "./errors.ts";

export interface LockPackage {
  name: string;
  version: string;
  source?: string;
  checksum?: string;
  dependencies: string[];
}

export function parseCargoLock(text: string): LockPackage[] {
  return text
    .split("[[package]]")
    .slice(1)
    .map((block) => {
      const field = (key: string) => block.match(new RegExp(`^\\s*${key}\\s*=\\s*"([^"]+)"`, "m"))?.[1];
      const list = block.match(/^\s*dependencies\s*=\s*\[([^\]]*)\]/m)?.[1] ?? "";
      return {
        name: field("name") ?? "",
        version: field("version") ?? "",
        source: field("source"),
        checksum: field("checksum"),
        dependencies: [...list.matchAll(/"([^"]+)"/g)].map((m) => m[1] as string),
      };
    })
    .filter((pkg) => pkg.name && pkg.version);
}

/** The packages `root` links, itself excluded; a dependency is `name`, `name version` or `name version (source)`. */
export function closure(packages: LockPackage[], root: string): LockPackage[] {
  const resolve = (reference: string): LockPackage | undefined => {
    const [name, version] = reference.split(" ");
    const candidates = packages.filter((pkg) => pkg.name === name && (!version || pkg.version === version));
    return candidates[0];
  };
  const start = packages.filter((pkg) => pkg.name === root && !pkg.source);
  if (start.length !== 1) throw new ReleaseError(`Cargo.lock has no workspace crate named ${root}`);
  const seen = new Set<LockPackage>(start);
  const queue = [...start];
  while (queue.length) {
    for (const reference of (queue.shift() as LockPackage).dependencies) {
      const pkg = resolve(reference);
      if (!pkg) throw new ReleaseError(`Cargo.lock: ${reference} is not a locked package`);
      if (!seen.has(pkg)) {
        seen.add(pkg);
        queue.push(pkg);
      }
    }
  }
  seen.delete(start[0] as LockPackage);
  return [...seen];
}

export const cargoPurl = (pkg: LockPackage): string =>
  `pkg:cargo/${encodeURIComponent(pkg.name)}@${encodeURIComponent(pkg.version)}`;

function uuidFromHex(hex: string): string {
  const value = `${hex.slice(0, 12)}4${hex.slice(13, 16)}a${hex.slice(17, 20)}${hex.slice(20, 32)}`;
  return `${value.slice(0, 8)}-${value.slice(8, 12)}-${value.slice(12, 16)}-${value.slice(16, 20)}-${value.slice(20)}`;
}

/** Workspace members (no `source`) are Bento itself and stay out of `components`. */
export function cargoSbom(
  lockText: string,
  root: string,
  product: { name: string; version: string; timestamp: string },
): Record<string, unknown> {
  const lockDigest = createHash("sha256").update(lockText).digest("hex");
  const components = closure(parseCargoLock(lockText), root)
    .filter((pkg) => pkg.source)
    .map((pkg) => {
      const purl = cargoPurl(pkg);
      return {
        type: "library",
        name: pkg.name,
        version: pkg.version,
        "bom-ref": purl,
        purl,
        ...(pkg.checksum && /^[0-9a-f]{64}$/.test(pkg.checksum)
          ? { hashes: [{ alg: "SHA-256", content: pkg.checksum }] }
          : {}),
      };
    })
    .sort((a, b) => (a["bom-ref"] < b["bom-ref"] ? -1 : a["bom-ref"] > b["bom-ref"] ? 1 : 0));
  return {
    bomFormat: "CycloneDX",
    specVersion: "1.5",
    serialNumber: `urn:uuid:${uuidFromHex(createHash("sha256").update(`${root}\n${lockDigest}`).digest("hex"))}`,
    version: 1,
    metadata: {
      timestamp: product.timestamp,
      component: { type: "application", name: product.name, version: product.version },
      properties: [
        { name: "bento:cargo-lock-sha256", value: lockDigest },
        { name: "bento:cargo-root-crate", value: root },
      ],
    },
    components,
  };
}
