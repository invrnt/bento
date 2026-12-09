/** The smart search model mirror hook against a temporary manifest, tiny fake model files and a fake `gh`. */

import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import * as build from "../src/build.ts";
import { main } from "../src/cli.ts";
import { ReleaseError } from "../src/errors.ts";
import * as models from "../src/models.ts";
import { host } from "../src/runner.ts";
import * as signing from "../src/signing.ts";
import { git, HAVE_SSH_KEYGEN, installFakeGh, REPO, REPO_VERSION, TempDir, throwsType } from "./helpers.ts";

const REVISION = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";
const TAG = "models-embeddinggemma-2-6ea3e3a3";
const WEIGHTS = Buffer.from("GGUF fake weights for the mirror test\n".repeat(64));
const WEIGHTS_SHA = createHash("sha256").update(WEIGHTS).digest("hex");
const NAME = "embeddinggemma-2-Q8_0.gguf";

function manifest(options: { mirror?: string; sha256?: string; size?: number } = {}): object {
  return {
    schema_version: 1,
    default_model_id: "embeddinggemma-2-q8_0",
    models: [
      {
        model_id: "embeddinggemma-2-q8_0",
        revision: REVISION,
        display_name: "EmbeddingGemma 2",
        license_spdx: "Apache-2.0",
        source_url: `https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/tree/${REVISION}`,
        files: [
          {
            name: NAME,
            role: "weights",
            urls: [
              `https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/${REVISION}/${NAME}`,
              options.mirror ?? models.mirrorUrl(TAG, NAME),
            ],
            size_bytes: options.size ?? WEIGHTS.length,
            sha256: options.sha256 ?? WEIGHTS_SHA,
          },
        ],
      },
      {
        model_id: "qwen3-embedding-0.6b-q8_0",
        revision: "370f27d7550e0def9b39c1f16d3fbaa13aa67728",
        display_name: "Qwen3-Embedding-0.6B",
        license_spdx: "Apache-2.0",
        source_url:
          "https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/tree/370f27d7550e0def9b39c1f16d3fbaa13aa67728",
        files: [
          {
            name: "Qwen3-Embedding-0.6B-Q8_0.gguf",
            role: "weights",
            urls: [
              "https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/370f27d7550e0def9b39c1f16d3fbaa13aa67728/Qwen3-Embedding-0.6B-Q8_0.gguf",
            ],
            size_bytes: 639150592,
            sha256: "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439",
          },
        ],
      },
    ],
  };
}

const PLACEHOLDER = `https://github.com/bento-example/bento/releases/download/${TAG}/${NAME}`;

describe("model mirror", () => {
  const t = new TempDir();
  let manifestPath = "";
  let source = "";
  let licenses = "";
  let out = "";

  const writeManifest = (data: object): void => writeFileSync(manifestPath, JSON.stringify(data));

  function setUp(): void {
    manifestPath = t.path("manifest.json");
    writeManifest(manifest());
    source = t.path("downloads");
    mkdirSync(source);
    writeFileSync(join(source, NAME), WEIGHTS);
    licenses = t.path("licenses");
    mkdirSync(licenses);
    writeFileSync(join(licenses, "Apache-2.0.txt"), "Apache License\nVersion 2.0, January 2004\n");
    out = t.path("models-out");
  }

  const stageIt = (root = t.tmp, key: string | null = null): Map<string, string[]> =>
    models.stage(root, source, out, { manifestPath, licenses, key });

  test("the real manifest and licenses are where the tool looks", () => {
    expect(existsSync(join(REPO, models.MANIFEST))).toBe(true);
    expect(statSync(join(REPO, models.LICENSES)).isDirectory()).toBe(true);
  });

  test("only files with a GitHub mirror are planned", () => {
    setUp();
    const [grouped, problems] = models.plan(t.tmp, manifestPath);
    expect(problems).toEqual([]);
    expect([...grouped.keys()]).toEqual([TAG]);
    expect(grouped.get(TAG)?.map((item) => item.name)).toEqual([NAME]);
    expect(models.mirrorTag("EmbeddingGemma 2", REVISION)).toBe(TAG);
    expect(models.mirrorUrl(TAG, "x.gguf")).toBe(`https://github.com/invrnt/bento/releases/download/${TAG}/x.gguf`);
  });

  test("placeholder repositories and wrong tags are refused", () => {
    setUp();
    const problemsFor = (data: object): string => {
      writeManifest(data);
      return models.plan(t.tmp, manifestPath)[1].join("\n");
    };
    expect(problemsFor(manifest({ mirror: PLACEHOLDER }))).toContain("bento-example/bento");
    expect(
      problemsFor(
        manifest({
          mirror: `https://github.com/invrnt/bento/releases/download/models-embeddinggemma-2-deadbeef/${NAME}`,
        }),
      ),
    ).toContain("6ea3e3a3");
    expect(
      problemsFor(manifest({ mirror: `https://github.com/invrnt/bento/releases/download/${TAG}/renamed.gguf` })),
    ).toContain("named renamed.gguf");
    expect(problemsFor(manifest({ size: 3 * 1024 ** 3 }))).toContain("2 GiB");
  });

  test("a missing or foreign manifest is an error", () => {
    setUp();
    throwsType(() => models.plan(t.tmp, t.path("absent.json")), ReleaseError);
    writeManifest({ schema_version: 2, models: [] });
    throwsType(() => models.plan(t.tmp, manifestPath), ReleaseError);
  });

  test("stages verified files with the license and checksums", () => {
    setUp();
    expect(stageIt().get(TAG)).toEqual(["LICENSE-Apache-2.0.txt", "SHA256SUMS", NAME]);
    const directory = join(out, TAG);
    expect(signing.checkSums(directory)).toEqual([]);
    expect(readFileSync(join(directory, "LICENSE-Apache-2.0.txt"), "utf8")).toContain("Apache License");
    const notes = readFileSync(models.notesPath(out, TAG), "utf8");
    expect(notes).toContain(WEIGHTS_SHA);
    expect(notes).toContain("Hugging Face");
    expect(notes).toContain("not a Bento version");
  });

  test("a file that does not match the pin is never staged", () => {
    setUp();
    writeFileSync(join(source, NAME), Buffer.concat([WEIGHTS.subarray(0, -1), Buffer.from("!")]));
    expect(throwsType(() => stageIt(), ReleaseError)).toContain("does not match the manifest");
    expect(existsSync(join(out, TAG))).toBe(false);
    writeFileSync(join(source, NAME), Buffer.concat([WEIGHTS, Buffer.from("extra")]));
    expect(throwsType(() => stageIt(), ReleaseError)).toContain("bytes, the manifest pins");
    unlinkSync(join(source, NAME));
    expect(throwsType(() => stageIt(), ReleaseError)).toContain("Hugging Face");
  });

  test("the license text is required", () => {
    setUp();
    unlinkSync(join(licenses, "Apache-2.0.txt"));
    expect(throwsType(() => stageIt(), ReleaseError)).toContain("license");
    expect(existsSync(join(out, TAG))).toBe(false);
  });

  test("an unpublishable manifest stages nothing", () => {
    setUp();
    writeManifest(manifest({ mirror: PLACEHOLDER }));
    throwsType(() => stageIt(), ReleaseError);
    expect(existsSync(out)).toBe(false);
  });

  describe.skipIf(!HAVE_SSH_KEYGEN)("publishing", () => {
    let root = "";
    let key = "";
    let allowed = "";
    let calls: () => string[][] = () => [];

    function setUpPublish(): void {
      setUp();
      root = t.gitFixture();
      key = t.sshKey();
      allowed = t.path("allowed_signers");
      writeFileSync(allowed, `${signing.allowedSignersLine(signing.publicKeyOf(key))}\n`);
      calls = installFakeGh(t).calls;
    }

    const publishIt = (): string[] =>
      models.publish(root, out, null, { manifestPath, assumeYes: true, allowedSigners: allowed });

    test("publishes a draft then a non-latest release", () => {
      setUpPublish();
      stageIt(root, key);
      expect(publishIt()).toEqual([TAG]);
      expect(calls().map((call) => call.slice(0, 3))).toEqual([
        ["release", "view", TAG],
        ["release", "create", TAG],
        ["release", "view", TAG],
        ["release", "edit", TAG],
      ]);
      const create = calls()[1] as string[];
      for (const flag of ["--draft", "--latest=false", "--target", "--notes-file"]) expect(create).toContain(flag);
      expect(create[create.indexOf("--target") + 1]).toBe(git(root, "rev-parse", "HEAD"));
      const uploaded = new Set(
        create
          .filter((arg) => existsSync(arg) && statSync(arg).isFile() && !arg.endsWith(".md"))
          .map((p) => basename(p)),
      );
      expect([...uploaded].sort()).toEqual(["LICENSE-Apache-2.0.txt", "SHA256SUMS", "SHA256SUMS.sig", NAME].sort());
      expect(calls()[3]?.slice(-2)).toEqual(["--draft=false", "--latest=false"]);
    });

    test("refuses unsigned, tampered or unknown mirrors", () => {
      setUpPublish();
      stageIt(root);
      let problems = models.publishProblems(root, out, [TAG], { manifestPath, allowedSigners: allowed }).join("\n");
      expect(problems).toContain("SHA256SUMS.sig is missing");
      stageIt(root, key);
      writeFileSync(join(out, TAG, NAME), "tampered");
      problems = models
        .publishProblems(root, out, [TAG, "models-other-00000000"], { manifestPath, allowedSigners: allowed })
        .join("\n");
      expect(problems).toContain("does not match");
      expect(problems).toContain("models-other-00000000 is not a mirror tag");
      throwsType(publishIt, ReleaseError);
      expect(calls()).toEqual([]);
    });

    test("an existing release or an incomplete upload is not published", () => {
      setUpPublish();
      stageIt(root, key);
      process.env.FAKE_GH_DROP_ONE = "1";
      throwsType(publishIt, ReleaseError);
      expect(calls().map((call) => call[1])).not.toContain("edit");
      delete process.env.FAKE_GH_DROP_ONE;
      expect(throwsType(publishIt, ReleaseError)).toContain("already exists");
    });
  });

  test("the models subcommand", () => {
    setUp();
    expect(main(["models", "plan", "--manifest", manifestPath])).toBe(0);
    writeManifest(manifest({ mirror: PLACEHOLDER }));
    expect(main(["models", "plan", "--manifest", manifestPath])).toBe(1);
    expect(main(["models", "stage", "--manifest", manifestPath])).toBe(2);
  });
});

describe("llama-server preflight", () => {
  const t = new TempDir();
  test("a slim build does not require the bundled llama-server", () => {
    const root = t.gitFixture();
    delete process.env[build.BUNDLE_LLAMA_SERVER_ENV];
    host.which = (command: string) => (command === "cmake" ? null : `/usr/bin/${command}`);
    host.findNodeDir = () => "/usr/bin";
    new build.Build({ root, version: REPO_VERSION, out: t.path("out"), components: ["cli"] }).preflight();
  });
});
