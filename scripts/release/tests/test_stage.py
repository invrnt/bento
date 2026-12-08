"""Tests for `bento-release stage-ci`: merging per-runner CI artifacts for Draft Release staging."""

from __future__ import annotations

import datetime as dt
import json
import unittest
from pathlib import Path

from helpers import REPO_VERSION, TempDirTest

from bento_release import build, changelog, cli, signing, stage

V = REPO_VERSION


def _runner_files(version: str) -> dict[str, tuple[str, list[str], list[str]]]:
    """Exact 11 CI product artifact folders: (host, components, filenames)."""
    return {
        "release-desktop-cli-linux-x64": (
            "linux-x64",
            ["desktop@linux-x64", "cli@linux-x64"],
            [
                f"bento-desktop_{version}_amd64.deb",
                f"Bento-linux-x64-{version}.zip",
                f"Bento-linux-x64-{version}.tar.xz",
                "install-desktop.sh",
                "bento-update-linux-x64.json",
                "SHA256SUMS-linux-x64",
                f"bento-cli-{version}-linux-x64.tar.gz",
                f"bento-cli_{version}_amd64.deb",
                "install.sh",
                "install.ps1",
            ],
        ),
        "release-desktop-cli-linux-arm64": (
            "linux-arm64",
            ["cli@linux-arm64"],
            [
                f"bento-cli-{version}-linux-arm64.tar.gz",
                f"bento-cli_{version}_arm64.deb",
                "install.sh",
                "install.ps1",
            ],
        ),
        "release-desktop-cli-windows-x64": (
            "windows-x64",
            ["desktop@windows-x64", "cli@windows-x64"],
            [
                f"Bento-{version}-Setup.exe",
                f"bento-{version}-full.nupkg",
                "RELEASES",
                "bento-update-win32-x64.json",
                "SHA256SUMS-windows-x64",
                f"bento-cli-{version}-windows-x64.zip",
                "install.sh",
                "install.ps1",
            ],
        ),
        "release-desktop-cli-macos-x64": (
            "macos-x64",
            ["desktop@macos-x64", "cli@macos-x64"],
            [
                f"Bento-{version}-x64.dmg",
                f"Bento-darwin-x64-{version}.zip",
                "bento-update-darwin-x64.json",
                "SHA256SUMS-macos-x64",
                f"bento-cli-{version}-macos-x64.tar.gz",
                "install.sh",
                "install.ps1",
            ],
        ),
        "release-desktop-cli-macos-arm64": (
            "macos-arm64",
            ["desktop@macos-arm64", "cli@macos-arm64"],
            [
                f"Bento-{version}-arm64.dmg",
                f"Bento-darwin-arm64-{version}.zip",
                "bento-update-darwin-arm64.json",
                "SHA256SUMS-macos-arm64",
                f"bento-cli-{version}-macos-arm64.tar.gz",
                "install.sh",
                "install.ps1",
            ],
        ),
        "release-addons-linux-x64": (
            "linux-x64",
            ["addons@linux-x64"],
            ["bento-ocr-linux-x64.tar.gz", "bento-llama-server-linux-x64.tar.gz"],
        ),
        "release-addons-linux-arm64": (
            "linux-arm64",
            ["addons@linux-arm64"],
            ["bento-ocr-linux-arm64.tar.gz", "bento-llama-server-linux-arm64.tar.gz"],
        ),
        "release-addons-windows-x64": (
            "windows-x64",
            ["addons@windows-x64"],
            ["bento-ocr-win32-x64.zip", "bento-llama-server-win32-x64.zip"],
        ),
        "release-addons-macos-x64": (
            "macos-x64",
            ["addons@macos-x64"],
            ["bento-ocr-darwin-x64.tar.gz", "bento-llama-server-darwin-x64.tar.gz"],
        ),
        "release-addons-macos-arm64": (
            "macos-arm64",
            ["addons@macos-arm64"],
            ["bento-ocr-darwin-arm64.tar.gz", "bento-llama-server-darwin-arm64.tar.gz"],
        ),
        "release-sbom-backend": (
            "linux-x64",
            ["sbom@linux-x64", "backend@linux-x64"],
            [
                f"bento_api-{version}-py3-none-any.whl",
                f"bento_api-{version}.tar.gz",
                f"bento-{version}-python.cdx.json",
                f"bento-{version}-npm-web.cdx.json",
                f"bento-{version}-npm-desktop.cdx.json",
            ],
        ),
    }


class StageCiTest(TempDirTest):
    def setUp(self) -> None:
        super().setUp()
        self.root = self.git_fixture()
        notes = self.root / "CHANGELOG.md"
        notes.write_text(changelog.cut(notes.read_text(), V, dt.date(2026, 12, 7)))
        self.git(self.root, "add", "-A")
        self.git(self.root, "commit", "-q", "-m", "cut changelog")
        self.commit = self.git(self.root, "rev-parse", "HEAD")
        self.incoming = self.tmp / "incoming"
        self.staged = self.tmp / "staged"

    def _write_runner(
        self,
        folder_name: str,
        host: str,
        components: list[str],
        files: list[str],
        *,
        version: str = V,
        mode: str = "release",
        commit: str | None = None,
        dirty: bool = False,
        status: str = "built",
        override_content: dict[str, bytes] | None = None,
    ) -> Path:
        folder = self.incoming / folder_name
        channel = folder / f"v{version}"
        channel.mkdir(parents=True, exist_ok=True)
        for name in files:
            content = (override_content or {}).get(name, f"content of {name}\n".encode())
            (channel / name).write_bytes(content)
        signing.write_sums(channel)
        report = build.Report(
            version=version,
            mode=mode,
            commit=commit or self.commit,
            dirty=dirty,
            host=host,
            created="2026-12-07T00:00:00+00:00",
            components={comp: {"status": status} for comp in components},
        )
        (folder / "report.json").write_text(json.dumps({**report.__dict__, "channels": {}}, indent=2), encoding="utf-8")
        return folder

    def _populate_all_runners(self) -> list[Path]:
        return [
            self._write_runner(folder, host, components, files)
            for folder, (host, components, files) in _runner_files(V).items()
        ]

    def test_merges_all_runners_and_produces_metadata(self) -> None:
        sources = self._populate_all_runners()
        manifest = stage.stage_ci(self.root, self.staged, V, sources)

        product_dir = self.staged / f"v{V}"
        meta_dir = self.staged / "metadata"
        self.assertTrue(product_dir.is_dir())
        self.assertTrue(meta_dir.is_dir())

        # Staged product dir never carries an unsigned top-level SHA256SUMS or .sig.
        self.assertFalse((product_dir / "SHA256SUMS").exists())
        self.assertFalse((product_dir / "SHA256SUMS.sig").exists())

        # SHA256SUMS-staged matches every merged asset in v<version>/.
        staged_sums = signing.parse_sums((meta_dir / "SHA256SUMS-staged").read_text(encoding="utf-8"))
        present = {p.name: signing.sha256(p) for p in product_dir.iterdir() if p.is_file()}
        self.assertEqual(staged_sums, present)
        self.assertEqual(len(manifest["assets"]), len(present))

        # Per-platform checksums, update manifests, reports, and release notes are all in metadata/.
        for name in (
            "SHA256SUMS-linux-x64",
            "SHA256SUMS-windows-x64",
            "SHA256SUMS-macos-x64",
            "SHA256SUMS-macos-arm64",
            "bento-update-linux-x64.json",
            "bento-update-win32-x64.json",
            "bento-update-darwin-x64.json",
            "bento-update-darwin-arm64.json",
        ):
            self.assertTrue((meta_dir / name).is_file(), f"missing metadata/{name}")
            self.assertEqual(signing.sha256(meta_dir / name), present[name])

        reports = sorted(p.name for p in (meta_dir / "reports").iterdir())
        self.assertEqual(len(reports), 11)
        self.assertIn("release-sbom-backend.json", reports)
        self.assertIn("### Added", (meta_dir / "notes" / f"v{V}.md").read_text(encoding="utf-8"))
        self.assertIn("Bento para Android", (meta_dir / "notes" / f"android-v{V}.md").read_text(encoding="utf-8"))
        saved_manifest = json.loads((meta_dir / "manifest.json").read_text(encoding="utf-8"))
        self.assertEqual(saved_manifest["commit"], self.commit)
        self.assertEqual(saved_manifest["tag"], f"v{V}")

    def test_refuses_dry_run_wrong_commit_and_failed_component(self) -> None:
        sources = self._populate_all_runners()
        sbom = self.incoming / "release-sbom-backend"

        # Dry-run mode rejected.
        data = json.loads((sbom / "report.json").read_text(encoding="utf-8"))
        data["mode"] = "dry-run"
        (sbom / "report.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("non-release", str(raised.exception))

        # Wrong commit rejected.
        data["mode"] = "release"
        data["commit"] = "a" * 40
        (sbom / "report.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("HEAD is", str(raised.exception))

        # Failed component rejected.
        data["commit"] = self.commit
        data["components"]["sbom@linux-x64"]["status"] = "failed"
        (sbom / "report.json").write_text(json.dumps(data), encoding="utf-8")
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("failed components", str(raised.exception))

    def test_refuses_corrupted_asset_and_conflicting_shared_file(self) -> None:
        sources = self._populate_all_runners()

        # Tamper a file without updating per-runner SHA256SUMS.
        tampered = self.incoming / "release-sbom-backend" / f"v{V}" / f"bento_api-{V}.tar.gz"
        original = tampered.read_bytes()
        tampered.write_bytes(b"corrupted")
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("checksum verification failed", str(raised.exception))
        tampered.write_bytes(original)

        # Conflicting install.sh between two runners (with valid per-runner SHA256SUMS).
        mac_dir = self.incoming / "release-desktop-cli-macos-arm64" / f"v{V}"
        (mac_dir / "install.sh").write_bytes(b"different installer\n")
        signing.write_sums(mac_dir)
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("install.sh differs across runners", str(raised.exception))

    def test_refuses_missing_product_target_and_unknown_file(self) -> None:
        sources = self._populate_all_runners()
        # Omit sbom-backend runner -> missing backend & sbom.
        without_sbom = [s for s in sources if s.name != "release-sbom-backend"]
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, without_sbom)
        self.assertIn("missing product targets", str(raised.exception))
        self.assertIn("backend", str(raised.exception))

        # Unknown file in a runner's v<version>/ directory.
        sbom_dir = self.incoming / "release-sbom-backend" / f"v{V}"
        (sbom_dir / "unexpected.bin").write_bytes(b"stray")
        signing.write_sums(sbom_dir)
        with self.assertRaises(build.ReleaseError) as raised:
            stage.stage_ci(self.root, self.staged, V, sources)
        self.assertIn("unexpected.bin is not part of", str(raised.exception))

    def test_cli_parses_stage_ci(self) -> None:
        args = cli.parser().parse_args(["stage-ci", "--out", "/tmp/staged", "incoming/a", "incoming/b"])
        self.assertEqual(args.func, cli.cmd_stage_ci)
        self.assertEqual(args.sources, ["incoming/a", "incoming/b"])


if __name__ == "__main__":
    unittest.main()
