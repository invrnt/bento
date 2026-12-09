import { describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, readFileSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { SigningError } from "../src/errors.ts";
import * as signing from "../src/signing.ts";
import { HAVE_SSH_KEYGEN, REPO, run, TempDir, throwsType } from "./helpers.ts";

function assets(directory: string, files: Record<string, string> = { "a.zip": "alpha", "b.deb": "beta" }): string {
  mkdirSync(directory, { recursive: true });
  for (const [name, content] of Object.entries(files)) writeFileSync(join(directory, name), content);
  return directory;
}

describe("checksums", () => {
  const t = new TempDir();

  test("SHA256SUMS covers every asset and detects changes", () => {
    const directory = assets(t.path("assets"));
    signing.writeSums(directory);
    expect([...signing.parseSums(readFileSync(join(directory, "SHA256SUMS"), "utf8")).keys()].sort()).toEqual([
      "a.zip",
      "b.deb",
    ]);
    expect(signing.checkSums(directory)).toEqual([]);
    writeFileSync(join(directory, "a.zip"), "tampered");
    writeFileSync(join(directory, "c.txt"), "new");
    const problems = signing.checkSums(directory);
    expect(problems).toContain("a.zip does not match its SHA-256");
    expect(problems).toContain("c.txt is not listed in SHA256SUMS");
  });

  test("sha256sum accepts the format", () => {
    const directory = assets(t.path("assets"));
    signing.writeSums(directory);
    if (Bun.which("sha256sum")) run(["sha256sum", "--check", "--strict", "SHA256SUMS"], { cwd: directory });
  });

  test("refuses collisions, links, directories and empty files", () => {
    const setups: Record<string, (d: string) => void> = {
      case: (d) => writeFileSync(join(d, "A.ZIP"), "x"),
      dir: (d) => mkdirSync(join(d, "sub")),
      link: (d) => symlinkSync(join(d, "a.zip"), join(d, "l.zip")),
      empty: (d) => writeFileSync(join(d, "e.bin"), ""),
    };
    for (const [name, setup] of Object.entries(setups)) {
      const directory = assets(t.path(name));
      setup(directory);
      throwsType(() => signing.writeSums(directory), SigningError);
    }
  });

  test("rejects malformed lines", () => {
    for (const line of ["abc  file", `${"0".repeat(64)} file`, `${"0".repeat(64)}  dir/file`]) {
      throwsType(() => signing.parseSums(`${line}\n`), SigningError);
    }
  });
});

describe.skipIf(!HAVE_SSH_KEYGEN)("signatures", () => {
  const t = new TempDir();

  function signed(): [string, string, string] {
    const key = t.sshKey();
    const directory = assets(t.path("assets"));
    signing.writeSums(directory);
    signing.sign(directory, key);
    const allowed = t.path("allowed_signers");
    writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
    return [key, directory, allowed];
  }

  test("sign and verify", () => {
    const [, directory, allowed] = signed();
    expect(signing.verify(directory, allowed)).toContain('Good "bento-release" signature');
  });

  test("tampered SHA256SUMS fails", () => {
    const [, directory, allowed] = signed();
    const sums = join(directory, "SHA256SUMS");
    writeFileSync(sums, readFileSync(sums, "utf8").replace("a.zip", "x.zip"));
    throwsType(() => signing.verify(directory, allowed), SigningError);
  });

  test("another key and an empty allowed_signers fail", () => {
    const [, directory] = signed();
    const stranger = t.sshKey("stranger");
    const other = t.path("other_signers");
    writeFileSync(other, `${signing.allowedSignersLine(signing.publicKeyOf(stranger))}\n`);
    throwsType(() => signing.verify(directory, other), SigningError);
    const empty = t.path("empty");
    writeFileSync(empty, "# comments only\n");
    throwsType(() => signing.verify(directory, empty), SigningError);
  });

  test("a signature from another namespace is rejected", () => {
    const [key, directory, allowed] = signed();
    unlinkSync(join(directory, "SHA256SUMS.sig"));
    run(["ssh-keygen", "-Y", "sign", "-f", key, "-n", "git", join(directory, "SHA256SUMS")]);
    throwsType(() => signing.verify(directory, allowed), SigningError);
  });

  test("public key from a private key without .pub file", () => {
    const key = t.sshKey();
    const expected = readFileSync(`${key}.pub`, "utf8").split(/\s+/).slice(0, 2);
    unlinkSync(`${key}.pub`);
    expect(signing.publicKeyOf(key).split(/\s+/).slice(0, 2)).toEqual(expected);
  });

  test("rewriting SHA256SUMS drops a stale signature", () => {
    const [, directory] = signed();
    signing.writeSums(directory);
    expect(existsSync(join(directory, "SHA256SUMS.sig"))).toBe(false);
  });
});

describe("allowed_signers", () => {
  test("the committed file has only valid entries", () => {
    for (const entry of signing.allowedSignersEntries(join(REPO, "scripts/release/allowed_signers"))) {
      const fields = entry.split(/\s+/);
      expect(fields[0]).toBe(signing.PRINCIPAL);
      expect(fields[1]).toBe(`namespaces="${signing.NAMESPACE}"`);
      expect(fields[2]?.startsWith("ssh-")).toBe(true);
    }
  });
});
