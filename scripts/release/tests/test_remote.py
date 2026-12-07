"""Thin-signer remote release tests against a fake `gh` and local bare remote: zero network calls."""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import shutil
import stat
import sys
import unittest
from pathlib import Path

from helpers import HAVE_SSH_KEYGEN, TempDirTest

from bento_release import build, changelog, cli, inventory, publish, remote, signing

V = "0.1.0"

FAKE_GH = r"""#!PYTHON
import hashlib, json, os, shutil, sys

state_path = os.environ["FAKE_GH_STATE"]
state = json.load(open(state_path))
args = sys.argv[1:]
state.setdefault("calls", []).append(args)


def save():
    json.dump(state, open(state_path, "w"))


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


code = 0
if args[:1] == ["api"]:
    endpoint = args[1]
    if endpoint.startswith("repos/invrnt/bento/actions/workflows/") and "/runs" in endpoint:
        wf = endpoint.split("/actions/workflows/", 1)[1].split("/runs", 1)[0]
        print(json.dumps({"workflow_runs": state.get("workflow_runs", {}).get(wf, [])}))
    elif endpoint.startswith("repos/invrnt/bento/actions/runs/"):
        run_id = endpoint.rsplit("/", 1)[-1]
        run = state.get("runs_by_id", {}).get(run_id)
        if run is None:
            print(f"run {run_id} not found", file=sys.stderr)
            code = 1
        else:
            print(json.dumps(run))
    elif endpoint.startswith("repos/invrnt/bento/releases"):
        print(json.dumps(state.get("releases", [])))
    else:
        print(f"unhandled api endpoint: {endpoint}", file=sys.stderr)
        code = 1
elif args[:2] == ["run", "download"]:
    name = args[args.index("-n") + 1]
    dest = args[args.index("-D") + 1]
    src = state.get("artifacts", {}).get(name)
    if not src or not os.path.isdir(src):
        print(f"artifact {name} not found", file=sys.stderr)
        code = 1
    else:
        shutil.copytree(src, dest, dirs_exist_ok=True)
elif args[:2] == ["release", "upload"]:
    tag = args[2]
    files = [a for a in args[3:] if os.path.isfile(a)]
    rel = next((r for r in state.get("releases", []) if r.get("tag_name") == tag), None)
    if rel is None:
        print(f"release {tag} not found", file=sys.stderr)
        code = 1
    else:
        assets = {a["name"]: a for a in rel.get("assets", [])}
        for f in files:
            aname = os.path.basename(f).replace(" ", ".")
            digest = sha256_file(f)
            if os.environ.get("FAKE_GH_CORRUPT_UPLOAD") == aname:
                digest = "0" * 64
            assets[aname] = {"name": aname, "size": os.path.getsize(f), "digest": f"sha256:{digest}"}
        rel["assets"] = list(assets.values())
elif args[:2] == ["release", "create"]:
    tag = args[2]
    notes_file = args[args.index("--notes-file") + 1] if "--notes-file" in args else None
    files = [a for a in args[3:] if os.path.isfile(a) and a != notes_file]
    assets = []
    for f in files:
        aname = os.path.basename(f).replace(" ", ".")
        digest = sha256_file(f)
        if os.environ.get("FAKE_GH_CORRUPT_UPLOAD") == aname:
            digest = "0" * 64
        assets.append({"name": aname, "size": os.path.getsize(f), "digest": f"sha256:{digest}"})
    state.setdefault("releases", []).append(
        {"tag_name": tag, "draft": "--draft" in args, "latest": False, "assets": assets}
    )
elif args[:2] == ["release", "edit"]:
    tag = args[2]
    rel = next((r for r in state.get("releases", []) if r.get("tag_name") == tag), None)
    if rel is None:
        print(f"release {tag} not found", file=sys.stderr)
        code = 1
    else:
        if "--draft=false" in args:
            rel["draft"] = False
        if "--latest" in args:
            rel["latest"] = True
        if "--latest=false" in args:
            rel["latest"] = False
else:
    print(f"unhandled gh command: {args}", file=sys.stderr)
    code = 1

save()
sys.exit(code)
"""

FAKE_SIGN_MANIFEST = """import fs from "node:fs";
if (!process.env.BENTO_UPDATE_SIGNING_KEY) {
  console.error("BENTO_UPDATE_SIGNING_KEY is not set");
  process.exit(1);
}
for (const file of process.argv.slice(2)) {
  const data = fs.readFileSync(file);
  fs.writeFileSync(`${file}.sig`, `fake-ed25519-sig:${data.length}\\n`);
}
"""

FAKE_ANDROID_RELEASE_SH = """#!/usr/bin/env bash
set -euo pipefail
SIGN_ONLY=0
VERSION=""
OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --sign-only) SIGN_ONLY=1; shift ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    *) echo "unexpected arg: $1" >&2; exit 2 ;;
  esac
done
[ "$SIGN_ONLY" = 1 ] || { echo "expected --sign-only" >&2; exit 2; }
[ -n "${BENTO_ANDROID_KEYSTORE:-}" ] || { echo "missing BENTO_ANDROID_KEYSTORE" >&2; exit 2; }
[ -n "${BENTO_UPDATE_SIGNING_KEY:-}" ] || { echo "missing BENTO_UPDATE_SIGNING_KEY" >&2; exit 2; }
[ -f "$OUT/bento-android-$VERSION-arm64-v8a.apk" ] || { echo "missing arm64 apk" >&2; exit 2; }
[ -f "$OUT/bento-android-$VERSION-universal.apk" ] || { echo "missing universal apk" >&2; exit 2; }
[ -f "$OUT/mapping/bento-android-$VERSION-arm64-v8a-mapping.txt" ] || { echo "missing arm64 mapping" >&2; exit 2; }
[ -f "$OUT/mapping/bento-android-$VERSION-universal-mapping.txt" ] || { echo "missing universal mapping" >&2; exit 2; }

printf 'signed-arm64-%s\\n' "$VERSION" > "$OUT/bento-android-$VERSION-arm64-v8a.apk"
printf 'signed-universal-%s\\n' "$VERSION" > "$OUT/bento-android-$VERSION-universal.apk"
printf '{"version":"%s","arch":"arm64"}\\n' "$VERSION" > "$OUT/bento-update-android-arm64.json"
printf 'sig-arm64\\n' > "$OUT/bento-update-android-arm64.json.sig"
printf '{"version":"%s","arch":"universal"}\\n' "$VERSION" > "$OUT/bento-update-android-universal.json"
printf 'sig-universal\\n' > "$OUT/bento-update-android-universal.json.sig"
{
  printf '%s  %s\\n' "$(sha256sum "$OUT/bento-android-$VERSION-arm64-v8a.apk" | cut -d' ' -f1)" "bento-android-$VERSION-arm64-v8a.apk"
  printf '%s  %s\\n' "$(sha256sum "$OUT/bento-android-$VERSION-universal.apk" | cut -d' ' -f1)" "bento-android-$VERSION-universal.apk"
} > "$OUT/SHA256SUMS-android-$VERSION.txt"
"""


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class RemoteFixtureBase(TempDirTest):
    def setUp(self) -> None:
        super().setUp()
        self.root = self.git_fixture()
        notes = self.root / "CHANGELOG.md"
        notes.write_text(changelog.cut(notes.read_text(), V, dt.date(2026, 12, 1)), encoding="utf-8")

        self.key = self.ssh_key()
        line = signing.allowed_signers_line(signing.public_key_of(self.key))
        allowed = self.root / build.ALLOWED_SIGNERS
        allowed.parent.mkdir(parents=True, exist_ok=True)
        allowed.write_text(line + "\n", encoding="utf-8")

        sign_script = self.root / "apps/desktop/scripts/sign-update-manifest.mjs"
        sign_script.parent.mkdir(parents=True, exist_ok=True)
        sign_script.write_text(FAKE_SIGN_MANIFEST, encoding="utf-8")

        android_sh = self.root / "apps/android/scripts/release.sh"
        android_sh.parent.mkdir(parents=True, exist_ok=True)
        android_sh.write_text(FAKE_ANDROID_RELEASE_SH, encoding="utf-8")
        android_sh.chmod(android_sh.stat().st_mode | stat.S_IEXEC)

        self.git(self.root, "add", "-A")
        self.git(self.root, "commit", "-q", "-m", "fixture setup")
        self.git(self.root, "config", "gpg.format", "ssh")
        self.git(self.root, "config", "user.signingkey", str(self.key))
        self.commit = self.git(self.root, "rev-parse", "HEAD")

        self.remote_repo = self.tmp / "remote.git"
        self.git(self.tmp, "init", "-q", "--bare", str(self.remote_repo))
        self.git(self.root, "remote", "add", "origin", str(self.remote_repo))

        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        gh = bin_dir / "gh"
        gh.write_text(FAKE_GH.replace("PYTHON", sys.executable), encoding="utf-8")
        gh.chmod(gh.stat().st_mode | stat.S_IEXEC)

        self.state_path = self.tmp / "gh-state.json"
        self.write_state({"calls": [], "workflow_runs": {}, "runs_by_id": {}, "releases": [], "artifacts": {}})

        self.update_key_file = self.tmp / "keys" / "update.pem"
        self.update_key_file.write_text("-----BEGIN PRIVATE KEY-----\nfake\n-----END PRIVATE KEY-----\n")

        self.keystore_file = self.tmp / "keys" / "release.jks"
        self.keystore_file.write_bytes(b"fake-keystore")

        self._saved_env = {
            k: os.environ.get(k)
            for k in (
                "PATH",
                "FAKE_GH_STATE",
                "FAKE_GH_CORRUPT_UPLOAD",
                "BENTO_UPDATE_SIGNING_KEY",
                "BENTO_UPDATE_SIGNING_KEY_FILE",
                "BENTO_RELEASE_SIGNING_KEY",
                "BENTO_LOCAL_CI_LOG",
                "BENTO_ANDROID_KEYSTORE",
                "BENTO_ANDROID_KEYSTORE_PASSWORD",
                "BENTO_ANDROID_KEY_ALIAS",
                "BENTO_ANDROID_KEY_PASSWORD",
            )
        }
        os.environ["PATH"] = f"{bin_dir}{os.pathsep}{os.environ['PATH']}"
        os.environ["FAKE_GH_STATE"] = str(self.state_path)
        os.environ.pop("FAKE_GH_CORRUPT_UPLOAD", None)
        os.environ.pop("BENTO_UPDATE_SIGNING_KEY", None)
        os.environ["BENTO_UPDATE_SIGNING_KEY_FILE"] = str(self.update_key_file)
        os.environ["BENTO_RELEASE_SIGNING_KEY"] = str(self.key)
        os.environ["BENTO_LOCAL_CI_LOG"] = str(self.tmp / "missing-local-ci.md")
        os.environ["BENTO_ANDROID_KEYSTORE"] = str(self.keystore_file)
        os.environ["BENTO_ANDROID_KEYSTORE_PASSWORD"] = "test-store-pass"
        os.environ["BENTO_ANDROID_KEY_ALIAS"] = "bento"
        os.environ["BENTO_ANDROID_KEY_PASSWORD"] = "test-key-pass"

        self.out = self.tmp / "out"

    def tearDown(self) -> None:
        for k, v in self._saved_env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        super().tearDown()

    def read_state(self) -> dict:
        return json.loads(self.state_path.read_text(encoding="utf-8"))

    def write_state(self, state: dict) -> None:
        self.state_path.write_text(json.dumps(state), encoding="utf-8")

    def calls(self) -> list[list[str]]:
        return self.read_state().get("calls", [])

    def set_passing_ci(self, sha: str | None = None) -> None:
        sha = sha or self.commit
        state = self.read_state()
        for wf in remote.CI_WORKFLOWS:
            state["workflow_runs"][wf] = [{"id": 100, "head_sha": sha, "status": "completed", "conclusion": "success"}]
        self.write_state(state)

    def set_release_run(
        self, run_id: int = 777, sha: str | None = None, *, status: str = "completed", conclusion: str = "success"
    ) -> None:
        sha = sha or self.commit
        run = {
            "id": run_id,
            "path": f".github/workflows/{remote.RELEASE_WORKFLOW}",
            "head_sha": sha,
            "status": status,
            "conclusion": conclusion,
        }
        state = self.read_state()
        state["workflow_runs"][remote.RELEASE_WORKFLOW] = [run]
        state["runs_by_id"][str(run_id)] = run
        self.write_state(state)


@unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
class ActionsCiEvidenceTest(RemoteFixtureBase):
    def test_passes_on_exact_sha_and_same_tree_sha(self) -> None:
        self.set_passing_ci(self.commit)
        self.assertEqual(remote.actions_ci_evidence_problems(self.root, self.commit), [])
        self.assertEqual(remote.ci_evidence_problems(self.root, self.commit), [])

        # Empty commit has a different SHA but identical git tree.
        self.git(self.root, "commit", "-q", "--allow-empty", "-m", "same tree")
        new_head = self.git(self.root, "rev-parse", "HEAD")
        self.assertNotEqual(new_head, self.commit)
        self.assertEqual(remote.actions_ci_evidence_problems(self.root, new_head), [])

        # A real tree change must fail.
        (self.root / "extra.txt").write_text("changed\n", encoding="utf-8")
        self.git(self.root, "add", "extra.txt")
        self.git(self.root, "commit", "-q", "-m", "new tree")
        changed_head = self.git(self.root, "rev-parse", "HEAD")
        problems = remote.actions_ci_evidence_problems(self.root, changed_head)
        self.assertEqual(len(problems), 3)

    def test_fails_when_android_journeys_failed_or_missing(self) -> None:
        self.set_passing_ci(self.commit)
        state = self.read_state()
        state["workflow_runs"]["android-journeys.yml"] = [
            {"id": 102, "head_sha": self.commit, "status": "completed", "conclusion": "failure"}
        ]
        self.write_state(state)
        problems = remote.actions_ci_evidence_problems(self.root, self.commit)
        self.assertEqual(len(problems), 1)
        self.assertIn("android-journeys.yml", problems[0])
        self.assertIn("completed/failure", problems[0])

        state["workflow_runs"]["android-journeys.yml"] = []
        self.write_state(state)
        problems = remote.actions_ci_evidence_problems(self.root, self.commit)
        self.assertEqual(len(problems), 1)
        self.assertIn("android-journeys.yml", problems[0])

    def test_combined_check_falls_back_to_local_ci_log(self) -> None:
        # Actions has no runs at all, but local CI log has a PASS for HEAD.
        tree = self.git(self.root, "rev-parse", "HEAD^{tree}")
        evidence = self.tmp / "local-ci.md"
        evidence.write_text(
            f"# Local CI\n\n### Local CI PASS — `{self.commit[:10]}` (HEAD)\n\n"
            f"- Commit `{self.commit}` · tree `{tree}` · ok\n",
            encoding="utf-8",
        )
        self.assertEqual(remote.ci_evidence_problems(self.root, self.commit, evidence=evidence), [])
        # Local pass short-circuits before hitting gh api.
        self.assertEqual(self.calls(), [])


@unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
class ResolveReleaseRunTest(RemoteFixtureBase):
    def test_discovers_latest_successful_run_for_head(self) -> None:
        state = self.read_state()
        state["workflow_runs"][remote.RELEASE_WORKFLOW] = [
            {"id": 900, "head_sha": "a" * 40, "status": "completed", "conclusion": "success"},
            {"id": 899, "head_sha": self.commit, "status": "completed", "conclusion": "failure"},
            {"id": 898, "head_sha": self.commit, "status": "completed", "conclusion": "success"},
        ]
        self.write_state(state)
        run = remote.resolve_release_run(self.commit, V)
        self.assertEqual(run["id"], 898)

    def test_explicit_run_id_enforces_status_and_commit(self) -> None:
        self.set_release_run(555, self.commit)
        self.assertEqual(remote.resolve_release_run(self.commit, V, run_id=555)["id"], 555)

        self.set_release_run(556, "b" * 40)
        with self.assertRaises(build.ReleaseError):
            remote.resolve_release_run(self.commit, V, run_id=556)

        self.set_release_run(557, self.commit, status="in_progress", conclusion="")
        with self.assertRaises(build.ReleaseError):
            remote.resolve_release_run(self.commit, V, run_id=557)

        with self.assertRaises(build.ReleaseError):
            remote.resolve_release_run(self.commit, V, run_id="not-a-number")


@unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
class PublishRemoteProductTest(RemoteFixtureBase):
    def allowed_missing(self) -> set[str]:
        return {
            "desktop-windows-x64",
            "desktop-macos-x64",
            "desktop-macos-arm64",
            "cli-linux-x64",
            "cli-linux-arm64",
            "cli-macos-x64",
            "cli-macos-arm64",
            "cli-windows-x64",
            "addons-linux-x64",
            "addons-linux-arm64",
            "addons-macos-x64",
            "addons-macos-arm64",
            "addons-windows-x64",
            "sbom",
        }

    def stage_product_cloud_fixtures(
        self,
        *,
        draft: bool = True,
        extra_draft_assets: list[dict] | None = None,
        mutate_draft_digest: str | None = None,
        drop_digest_for: str | None = None,
        tamper_metadata_manifest: bool = False,
        report_commit: str | None = None,
        report_mode: str = "release",
        report_failed: bool = False,
        omit_release: bool = False,
    ) -> dict[str, str]:
        self.set_passing_ci()
        self.set_release_run(777)

        product_files: dict[str, bytes] = {
            f"bento_api-{V}-py3-none-any.whl": b"wheel-bytes",
            f"bento_api-{V}.tar.gz": b"sdist-bytes",
            "install.sh": b"#!/bin/sh\necho hi\n",
            "install.ps1": b"Write-Host hi\n",
            f"bento_{V}_amd64.deb": b"deb-bytes",
            f"Bento-linux-x64-{V}.zip": b"zip-bytes",
            f"Bento-linux-x64-{V}.tar.xz": b"tarxz-bytes",
            "install-desktop.sh": b"#!/bin/sh\necho desktop\n",
            "bento-update-linux-x64.json": b'{"version":"0.1.0","platform":"linux","arch":"x64"}\n',
            "SHA256SUMS-linux-x64": b"linux sums\n",
        }
        hashes = {name: sha256_bytes(data) for name, data in product_files.items()}

        meta = self.tmp / "cloud-artifacts" / remote.METADATA_ARTIFACT
        shutil.rmtree(meta, ignore_errors=True)
        (meta / "reports").mkdir(parents=True)
        (meta / "notes").mkdir(parents=True)

        sums_lines = [f"{hashes[name]}  {name}\n" for name in sorted(hashes)]
        (meta / "SHA256SUMS-staged").write_text("".join(sums_lines), encoding="utf-8")

        manifest_bytes = (
            b'{"version":"0.1.0","tampered":true}\n'
            if tamper_metadata_manifest
            else product_files["bento-update-linux-x64.json"]
        )
        (meta / "bento-update-linux-x64.json").write_bytes(manifest_bytes)
        (meta / "SHA256SUMS-linux-x64").write_bytes(product_files["SHA256SUMS-linux-x64"])
        (meta / "notes" / f"v{V}.md").write_text("Release notes\n", encoding="utf-8")
        (meta / "manifest.json").write_text(
            json.dumps({"version": V, "commit": report_commit or self.commit, "mode": report_mode}),
            encoding="utf-8",
        )
        (meta / "reports" / "linux-x64.json").write_text(
            json.dumps(
                {
                    "version": V,
                    "mode": report_mode,
                    "commit": report_commit or self.commit,
                    "dirty": False,
                    "host": "linux-x64",
                    "created": "2026-12-07T00:00:00+00:00",
                    "components": {
                        "backend@linux-x64": {"status": "failed" if report_failed else "built"},
                        "desktop@linux-x64": {"status": "built"},
                    },
                }
            ),
            encoding="utf-8",
        )

        assets = []
        for name, data in sorted(product_files.items()):
            digest = "f" * 64 if mutate_draft_digest == name else hashes[name]
            entry: dict[str, object] = {"name": name, "size": len(data)}
            if drop_digest_for != name:
                entry["digest"] = f"sha256:{digest}"
            assets.append(entry)
        if extra_draft_assets:
            assets.extend(extra_draft_assets)

        state = self.read_state()
        state["artifacts"][remote.METADATA_ARTIFACT] = str(meta)
        state["releases"] = (
            [] if omit_release else [{"tag_name": f"v{V}", "draft": draft, "latest": False, "assets": assets}]
        )
        self.write_state(state)
        return hashes

    def test_happy_path_signs_and_publishes_only_tiny_sig_files(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        staged_hashes = self.stage_product_cloud_fixtures()

        remote.publish_remote_product(
            self.root,
            self.out,
            V,
            signing_key=self.key,
            allow_missing=self.allowed_missing(),
            assume_yes=True,
        )

        calls = self.calls()
        download_calls = [c for c in calls if c[:2] == ["run", "download"]]
        self.assertEqual(len(download_calls), 1)
        self.assertIn(remote.METADATA_ARTIFACT, download_calls[0])

        upload_calls = [c for c in calls if c[:2] == ["release", "upload"]]
        self.assertEqual(len(upload_calls), 1)
        uploaded_names = sorted(
            Path(a).name for a in upload_calls[0][3:] if not a.startswith("-") and a != remote.REPOSITORY
        )
        self.assertEqual(uploaded_names, ["SHA256SUMS", "SHA256SUMS.sig", "bento-update-linux-x64.json.sig"])

        edit_calls = [c for c in calls if c[:2] == ["release", "edit"]]
        self.assertEqual(len(edit_calls), 1)
        self.assertEqual(edit_calls[0][-2:], ["--draft=false", "--latest"])

        # Local signed SHA256SUMS verifies against allowed_signers and includes every remote asset + new .sig.
        product_dir = self.out / f"v{V}"
        signing.verify(product_dir, self.root / build.ALLOWED_SIGNERS)
        parsed = signing.parse_sums((product_dir / signing.SUMS).read_text(encoding="utf-8"))
        for name, digest in staged_hashes.items():
            self.assertEqual(parsed[name], digest)
        self.assertEqual(
            parsed["bento-update-linux-x64.json.sig"],
            signing.sha256(product_dir / "bento-update-linux-x64.json.sig"),
        )
        self.assertNotIn(signing.SUMS, parsed)
        self.assertNotIn(signing.SIGNATURE, parsed)

        rel = self.read_state()["releases"][0]
        self.assertFalse(rel["draft"])
        self.assertTrue(rel["latest"])

    def test_refuses_digest_mismatch_between_draft_and_staged(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures(mutate_draft_digest=f"bento_{V}_amd64.deb")
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("digest mismatch", str(raised.exception))
        self.assertFalse(any(c[:2] in (["release", "upload"], ["release", "edit"]) for c in self.calls()))

    def test_refuses_manifest_mismatch_between_metadata_and_draft(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures(tamper_metadata_manifest=True)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("bento-update-linux-x64.json", str(raised.exception))
        self.assertFalse(any(c[:2] in (["release", "upload"], ["release", "edit"]) for c in self.calls()))

    def test_refuses_missing_draft_or_already_published(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures(omit_release=True)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("no draft GitHub release", str(raised.exception))

        self.stage_product_cloud_fixtures(draft=False)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("already published", str(raised.exception))

    def test_refuses_missing_digest_or_unknown_asset_on_draft(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures(drop_digest_for="install.sh")
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("missing a sha256 digest", str(raised.exception))

        self.stage_product_cloud_fixtures(
            extra_draft_assets=[{"name": "stray.bin", "size": 4, "digest": f"sha256:{'a' * 64}"}]
        )
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("stray.bin", str(raised.exception))

    def test_refuses_runner_report_with_wrong_commit_or_failed_component(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures(report_commit="c" * 40)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("commit", str(raised.exception))

        self.stage_product_cloud_fixtures(report_failed=True)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("failed", str(raised.exception))

        self.stage_product_cloud_fixtures(report_mode="dry-run")
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("dry-run", str(raised.exception))

    def test_refuses_to_publish_if_post_upload_digest_mismatches(self) -> None:
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.stage_product_cloud_fixtures()
        os.environ["FAKE_GH_CORRUPT_UPLOAD"] = "SHA256SUMS.sig"
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_product(
                self.root, self.out, V, signing_key=self.key, allow_missing=self.allowed_missing(), assume_yes=True
            )
        self.assertIn("post-upload draft verification failed", str(raised.exception))
        self.assertFalse(any(c[:2] == ["release", "edit"] for c in self.calls()))
        self.assertTrue(self.read_state()["releases"][0]["draft"])


@unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
class PublishRemoteAndroidTest(RemoteFixtureBase):
    def stage_android_cloud_fixtures(
        self,
        *,
        sboms_nested: bool = False,
        tamper_unsigned_apk: bool = False,
        existing_release: bool = False,
    ) -> None:
        self.set_passing_ci()
        self.set_release_run(888)

        art = self.tmp / "cloud-artifacts" / remote.ANDROID_ARTIFACT
        shutil.rmtree(art, ignore_errors=True)
        (art / "mapping").mkdir(parents=True)

        files = {
            f"bento-android-{V}-arm64-v8a.apk": b"unsigned-arm64-apk",
            f"bento-android-{V}-universal.apk": b"unsigned-universal-apk",
            f"mapping/bento-android-{V}-arm64-v8a-mapping.txt": b"arm64 mapping\n",
            f"mapping/bento-android-{V}-universal-mapping.txt": b"universal mapping\n",
        }
        sums_lines = []
        for rel_path, data in sorted(files.items()):
            target = art / rel_path
            target.write_bytes(data)
            sums_lines.append(f"{sha256_bytes(data)}  {rel_path}\n")
        (art / "SHA256SUMS-unsigned").write_text("".join(sums_lines), encoding="utf-8")

        if tamper_unsigned_apk:
            (art / f"bento-android-{V}-arm64-v8a.apk").write_bytes(b"corrupted-in-transit")

        sbom_dir = art / f"android-v{V}" if sboms_nested else art
        sbom_dir.mkdir(parents=True, exist_ok=True)
        (sbom_dir / f"bento-{V}-android-gradle.cdx.json").write_text('{"bomFormat":"CycloneDX"}\n', encoding="utf-8")
        (sbom_dir / f"bento-{V}-android-python.cdx.json").write_text('{"bomFormat":"CycloneDX"}\n', encoding="utf-8")

        state = self.read_state()
        state["artifacts"][remote.ANDROID_ARTIFACT] = str(art)
        state["releases"] = (
            [{"tag_name": f"android-v{V}", "draft": False, "latest": False, "assets": []}] if existing_release else []
        )
        self.write_state(state)

    def test_happy_path_signs_verifies_and_publishes_android(self) -> None:
        publish.create_tags(self.root, V, [inventory.ANDROID])
        for sboms_nested in (False, True):
            with self.subTest(sboms_nested=sboms_nested):
                # Reset remote tag & state between subtests.
                self.git(self.remote_repo, "tag", "-d", f"android-v{V}") if self.git(
                    self.remote_repo, "tag", "-l", f"android-v{V}"
                ) else None
                self.write_state({"calls": [], "workflow_runs": {}, "runs_by_id": {}, "releases": [], "artifacts": {}})
                self.stage_android_cloud_fixtures(sboms_nested=sboms_nested)

                remote.publish_remote_android(self.root, self.out, V, signing_key=self.key, assume_yes=True)

                self.assertEqual(
                    self.git(self.remote_repo, "rev-parse", f"android-v{V}^{{commit}}"),
                    self.commit,
                )
                android_dir = self.out / f"android-v{V}"
                self.assertEqual(signing.check_sums(android_dir), [])
                signing.verify(android_dir, self.root / build.ALLOWED_SIGNERS)
                self.assertTrue(
                    (self.out / "private" / "mapping" / f"bento-android-{V}-arm64-v8a-mapping.txt").is_file()
                )
                self.assertTrue((self.out / "notes" / f"android-v{V}.md").is_file())

                edit_calls = [c for c in self.calls() if c[:2] == ["release", "edit"]]
                self.assertEqual(len(edit_calls), 1)
                self.assertEqual(edit_calls[0][-2:], ["--draft=false", "--latest=false"])

                rel = self.read_state()["releases"][0]
                self.assertEqual(rel["tag_name"], f"android-v{V}")
                self.assertFalse(rel["draft"])
                self.assertFalse(rel["latest"])

    def test_refuses_sha256sums_unsigned_mismatch(self) -> None:
        publish.create_tags(self.root, V, [inventory.ANDROID])
        self.stage_android_cloud_fixtures(tamper_unsigned_apk=True)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_android(self.root, self.out, V, signing_key=self.key, assume_yes=True)
        self.assertIn("SHA256SUMS-unsigned verification failed", str(raised.exception))
        self.assertFalse(any(c[:2] in (["release", "create"], ["release", "edit"]) for c in self.calls()))
        self.assertEqual(self.git(self.remote_repo, "tag", "-l", f"android-v{V}"), "")

    def test_refuses_when_android_release_already_exists(self) -> None:
        publish.create_tags(self.root, V, [inventory.ANDROID])
        self.stage_android_cloud_fixtures(existing_release=True)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_android(self.root, self.out, V, signing_key=self.key, assume_yes=True)
        self.assertIn("already exists on GitHub", str(raised.exception))
        self.assertFalse(any(c[:2] == ["run", "download"] for c in self.calls()))

    def test_refuses_android_publish_on_remote_digest_mismatch(self) -> None:
        publish.create_tags(self.root, V, [inventory.ANDROID])
        self.stage_android_cloud_fixtures()
        os.environ["FAKE_GH_CORRUPT_UPLOAD"] = f"bento-android-{V}-universal.apk"
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote_android(self.root, self.out, V, signing_key=self.key, assume_yes=True)
        self.assertIn("uploaded draft digests do not match", str(raised.exception))
        self.assertFalse(any(c[:2] == ["release", "edit"] for c in self.calls()))
        self.assertTrue(self.read_state()["releases"][0]["draft"])

    def test_rejects_path_traversal_in_unsigned_sums(self) -> None:
        with self.assertRaises(build.ReleaseError):
            remote._parse_relative_sums(f"{'a' * 64}  ../escape.apk\n", "SHA256SUMS-unsigned")
        with self.assertRaises(build.ReleaseError):
            remote._parse_relative_sums(f"{'a' * 64}  /etc/passwd\n", "SHA256SUMS-unsigned")


@unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
class PublishRemoteAllChannelsTest(RemoteFixtureBase):
    def test_channel_all_preflights_both_before_mutating_github(self) -> None:
        # Only product tag exists; android tag is missing -> neither channel should mutate GitHub.
        publish.create_tags(self.root, V, [inventory.PRODUCT])
        self.set_passing_ci()
        self.set_release_run(999)
        with self.assertRaises(build.ReleaseError) as raised:
            remote.publish_remote(
                self.root,
                self.out,
                V,
                [inventory.PRODUCT, inventory.ANDROID],
                signing_key=self.key,
                assume_yes=True,
            )
        self.assertIn(f"android-v{V}", str(raised.exception))
        self.assertFalse(
            any(c[:2] in (["release", "upload"], ["release", "create"], ["release", "edit"]) for c in self.calls())
        )


class PublishRemoteCliTest(unittest.TestCase):
    def test_publish_remote_parser_options(self) -> None:
        args = cli.parser().parse_args(
            [
                "publish-remote",
                "--run-id",
                "12345",
                "--channel",
                "product",
                "--version",
                "0.2.0",
                "--out",
                "/tmp/out",
                "--signing-key",
                "/tmp/key",
                "--allow-missing",
                "sbom",
                "--skip-ci-evidence",
                "--yes",
            ]
        )
        self.assertEqual(args.func, cli.cmd_publish_remote)
        self.assertEqual(args.run_id, "12345")
        self.assertEqual(args.channel, "product")
        self.assertEqual(args.version, "0.2.0")
        self.assertEqual(args.out, "/tmp/out")
        self.assertEqual(args.signing_key, "/tmp/key")
        self.assertEqual(args.allow_missing, "sbom")
        self.assertTrue(args.skip_ci_evidence)
        self.assertTrue(args.yes)


if __name__ == "__main__":
    unittest.main()
