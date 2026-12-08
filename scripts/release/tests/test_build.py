from __future__ import annotations

import json
import unittest
from pathlib import Path

from helpers import HAVE_SSH_KEYGEN, REPO, REPO_VERSION, TempDirTest

from bento_release import build, cli, inventory, signing

V = "0.1.0"


def write(directory: Path, names: list[str]) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    for name in names:
        (directory / name).write_bytes(f"content of {name}".encode())


class InventoryTest(unittest.TestCase):
    def test_classifies_the_names_the_site_and_updaters_use(self) -> None:
        cases = {
            "bento_0.1.0_amd64.deb": "desktop-linux-x64",
            "bento-desktop_0.1.0_amd64.deb": "desktop-linux-x64",
            "Bento-linux-x64-0.1.0.zip": "desktop-linux-x64",
            "bento-update-linux-x64.json.sig": "desktop-linux-x64",
            "Bento-0.1.0-Setup.exe": "desktop-windows-x64",
            "RELEASES": "desktop-windows-x64",
            "Bento-0.1.0-arm64.dmg": "desktop-macos-arm64",
            "SHA256SUMS-macos-x64": "desktop-macos-x64",
            "bento-cli-0.1.0-linux-arm64.tar.gz": "cli-linux-arm64",
            "bento-cli_0.1.0_amd64.deb": "cli-linux-x64",
            "bento-cli-0.1.0-windows-x64.zip": "cli-windows-x64",
            "install.ps1": "cli-installers",
            "bento_api-0.1.0-py3-none-any.whl": "backend",
            "bento-0.1.0-npm-web.cdx.json": "sbom",
            "bento-android-0.1.0-universal.apk": "android",
            "bento-update-android-arm64.json.sig": "android",
            "SHA256SUMS-android-0.1.0.txt": "android",
            "bento-0.1.0-android-gradle.cdx.json": "android-sbom",
        }
        for name, target in cases.items():
            with self.subTest(name=name):
                self.assertEqual(inventory.classify(name, V).id, target)
        for name in (
            "Bento-0.2.0-Setup.exe",
            "notes.txt",
            "bento-cli-0.1.0-linux-x64.tar.gz.sha256",
            "Bento-0.1.0 Setup.exe",
        ):
            with self.subTest(name=name):
                self.assertIsNone(inventory.classify(name, V))

    def test_site_checksum_targets_are_produced(self) -> None:
        # apps/site/scripts/lib/release.mjs links SHA256SUMS-<target> for these targets.
        site = (REPO / "apps/site/scripts/lib/release.mjs").read_text(encoding="utf-8")
        for target in ("linux-x64", "windows-x64", "macos-x64", "macos-arm64"):
            self.assertIn(f'"{target}": "{target}"', site)
            self.assertIsNotNone(inventory.classify(f"SHA256SUMS-{target}", V))

    def test_missing_and_unsigned(self) -> None:
        names = {"bento_api-0.1.0-py3-none-any.whl", "bento-update-linux-x64.json"}
        missing = inventory.missing(names, inventory.PRODUCT, V)
        self.assertEqual(missing["backend"], [r"^bento_api-0\.1\.0\.tar\.gz$"])
        self.assertIn("desktop-windows-x64", missing)
        self.assertEqual(inventory.unsigned_manifests(names), ["bento-update-linux-x64.json"])
        self.assertEqual(inventory.tag_for(inventory.ANDROID, V), "android-v0.1.0")


class RemoveTargetsTest(TempDirTest):
    def test_rebuilding_a_target_keeps_imported_files(self) -> None:
        directory = self.tmp / "v0.1.0"
        write(directory, ["Bento-linux-x64-0.1.0.zip", "Bento-0.1.0-x64.dmg", "SHA256SUMS"])
        build.remove_targets(directory, V, {"desktop-linux-x64"})
        self.assertEqual(sorted(p.name for p in directory.iterdir()), ["Bento-0.1.0-x64.dmg", "SHA256SUMS"])


class FinalizeTest(TempDirTest):
    def report(self, mode: str = "dry-run") -> build.Report:
        return build.Report(
            version=V, mode=mode, commit="0" * 40, dirty=False, host="linux-x64", created="2026-11-24T00:00:00+00:00"
        )

    def test_unsigned_dry_run_report(self) -> None:
        out = self.tmp / "out"
        write(out / "v0.1.0", ["bento_api-0.1.0-py3-none-any.whl", "bento_api-0.1.0.tar.gz", "stray.bin"])
        channels = build.finalize(REPO, out, V, self.report(), None, release=False)
        info = channels["v0.1.0"]
        self.assertFalse(info["signed"])
        self.assertNotIn("backend", info["missing"])
        self.assertEqual(info["unknown"], ["stray.bin"])
        self.assertEqual(signing.check_sums(out / "v0.1.0"), [])
        report = (out / "REPORT.md").read_text(encoding="utf-8")
        self.assertIn("Dry run: these files must never be published", report)
        self.assertIn("`desktop-windows-x64` (build on Windows x64)", report)
        notes = (out / "notes" / "v0.1.0.md").read_text(encoding="utf-8")
        self.assertIn("### Added", notes)
        self.assertIn("ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release", notes)
        self.assertEqual(json.loads((out / "report.json").read_text())["channels"]["v0.1.0"]["tag"], "v0.1.0")

    @unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
    def test_dry_run_signs_and_checks_against_the_key_itself(self) -> None:
        out = self.tmp / "out"
        write(out / "v0.1.0", ["bento_api-0.1.0.tar.gz"])
        write(out / "android-v0.1.0", ["bento-0.1.0-android-gradle.cdx.json"])
        channels = build.finalize(REPO, out, V, self.report(), self.ssh_key(), release=False)
        for tag in ("v0.1.0", "android-v0.1.0"):
            self.assertTrue(channels[tag]["signed"])
            self.assertTrue((out / tag / "SHA256SUMS.sig").is_file())
        self.assertIn("own public key", channels["v0.1.0"]["signature_checked_against"])


class PreflightTest(TempDirTest):
    def test_release_mode_is_strict(self) -> None:
        root = self.git_fixture()
        (root / "untracked.txt").write_text("x")
        options = build.Options(
            root=root, version=REPO_VERSION, out=self.tmp / "out", release=True, components=("backend",)
        )
        with self.assertRaises(build.ReleaseError) as raised:
            build.Build(options).preflight()
        message = str(raised.exception)
        for expected in (
            f"no ## [{REPO_VERSION}] section",
            "not clean",
            f"tag v{REPO_VERSION} does not exist",
            "local-ci.md",
            "signing key",
            "allowed_signers",
        ):
            self.assertIn(expected, message)

    def test_dry_run_tolerates_what_a_release_refuses(self) -> None:
        root = self.git_fixture()
        (root / "untracked.txt").write_text("x")
        b = build.Build(build.Options(root=root, version=REPO_VERSION, out=self.tmp / "out", components=("backend",)))
        b.preflight()
        self.assertIn("built from a working tree with uncommitted changes", b.report.notes)

    def test_version_mismatch_fails_even_in_a_dry_run(self) -> None:
        root = self.git_fixture()
        with self.assertRaises(build.ReleaseError):
            build.Build(
                build.Options(root=root, version="99.0.0", out=self.tmp / "out", components=("backend",))
            ).preflight()

    def test_ci_evidence_accepts_head_or_a_commit_with_the_same_tree(self) -> None:
        root = self.git_fixture()
        tested = self.git(root, "rev-parse", "HEAD")
        tree = self.git(root, "rev-parse", "HEAD^{tree}")
        evidence = self.tmp / "state" / "local-ci.md"
        evidence.parent.mkdir(parents=True)
        evidence.write_text(
            f"# Local CI\n\n### Local CI PASS — `{tested[:10]}` (HEAD)\n\n- Commit `{tested}` · tree `{tree}` · x\n"
        )
        self.assertEqual(build.ci_evidence_problems(root, tested, evidence), [])
        self.git(root, "commit", "-q", "--allow-empty", "-m", "same tree")
        self.assertEqual(build.ci_evidence_problems(root, self.git(root, "rev-parse", "HEAD"), evidence), [])
        (root / "VERSION").write_text("0.1.0\n\n")
        self.git(root, "commit", "-qam", "untested change")
        self.assertTrue(build.ci_evidence_problems(root, self.git(root, "rev-parse", "HEAD"), evidence))

    def test_ci_evidence_path_follows_the_environment(self) -> None:
        import os
        from unittest import mock

        with mock.patch.dict(os.environ, {build.EVIDENCE_ENV: str(self.tmp / "log.md")}):
            self.assertEqual(build.evidence_path(), self.tmp / "log.md")

    def _signed_release_fixture(self) -> Path:
        import datetime as dt

        from bento_release import changelog

        root = self.git_fixture()
        notes = root / "CHANGELOG.md"
        notes.write_text(changelog.cut(notes.read_text(), REPO_VERSION, dt.date(2026, 12, 7)))
        key = self.ssh_key()
        allowed = root / build.ALLOWED_SIGNERS
        allowed.parent.mkdir(parents=True, exist_ok=True)
        allowed.write_text(signing.allowed_signers_line(signing.public_key_of(key)) + "\n")
        self.git(root, "add", "-A")
        self.git(root, "commit", "-q", "-m", "cut release")
        self.git(root, "config", "gpg.format", "ssh")
        self.git(root, "config", "user.signingkey", str(key))
        self.git(root, "tag", "-s", f"v{REPO_VERSION}", "-m", f"Bento {REPO_VERSION}")
        return root

    @unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
    def test_for_import_sbom_and_backend_need_no_signing_keys_or_ci_evidence(self) -> None:
        import os
        from unittest import mock

        root = self._signed_release_fixture()
        env = {
            "BENTO_RELEASE_SIGNING_KEY": "",
            "BENTO_UPDATE_SIGNING_KEY": "",
            "BENTO_UPDATE_SIGNING_KEY_FILE": "",
            "BENTO_UPDATE_PUBLIC_KEY": "",
            "BENTO_TELEGRAM_API_ID": "",
            "BENTO_TELEGRAM_API_HASH": "",
            "BENTO_RELAY_URL": "",
            "BENTO_PUBLIC_SITE_URL": "",
            build.EVIDENCE_ENV: str(self.tmp / "missing-local-ci.md"),
        }
        options = build.Options(
            root=root,
            version=REPO_VERSION,
            out=self.tmp / "out",
            release=True,
            components=("sbom", "backend"),
            for_import=True,
        )
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(build, "find_node_dir", return_value="/usr/bin"),
        ):
            build.Build(options).preflight()

    @unittest.skipUnless(HAVE_SSH_KEYGEN, "ssh-keygen not installed")
    def test_for_import_android_sbom_needs_no_signing_keys_or_android_tag(self) -> None:
        import os
        from unittest import mock

        root = self._signed_release_fixture()
        env = {
            "BENTO_RELEASE_SIGNING_KEY": "",
            "BENTO_UPDATE_SIGNING_KEY": "",
            "BENTO_UPDATE_SIGNING_KEY_FILE": "",
            "BENTO_UPDATE_PUBLIC_KEY": "",
            "BENTO_TELEGRAM_API_ID": "",
            "BENTO_TELEGRAM_API_HASH": "",
            "BENTO_RELAY_URL": "",
            "BENTO_PUBLIC_SITE_URL": "",
            build.EVIDENCE_ENV: str(self.tmp / "missing-local-ci.md"),
        }
        options = build.Options(
            root=root,
            version=REPO_VERSION,
            out=self.tmp / "out",
            release=True,
            components=("android-sbom",),
            for_import=True,
        )
        with (
            mock.patch.dict(os.environ, env),
            mock.patch.object(build.sys, "platform", "linux"),
        ):
            build.Build(options).preflight()

    def test_for_import_rejects_signed_android_component(self) -> None:
        from unittest import mock

        root = self.git_fixture()
        options = build.Options(
            root=root,
            version=REPO_VERSION,
            out=self.tmp / "out",
            release=False,
            components=("android",),
            for_import=True,
        )
        with (
            mock.patch.object(build.sys, "platform", "linux"),
            mock.patch.object(build, "find_node_dir", return_value="/usr/bin"),
            self.assertRaises(build.ReleaseError) as raised,
        ):
            build.Build(options).preflight()
        self.assertIn("release.sh --unsigned", str(raised.exception))

    def test_tar_xz_command_uses_multithreaded_xz_when_available(self) -> None:
        from unittest import mock

        source = self.tmp / "dist" / "Bento-linux-x64"
        tarball = self.tmp / "stage" / "Bento-linux-x64-0.1.0.tar.xz"
        with mock.patch.object(build.shutil, "which", return_value="/usr/bin/xz"):
            cmd = build.tar_xz_command(source, tarball)
        self.assertEqual(cmd[:4], ["tar", "-c", "-I", "xz -T0 -6"])
        with mock.patch.object(build.shutil, "which", return_value=None):
            fallback = build.tar_xz_command(source, tarball)
        self.assertEqual(fallback[:2], ["tar", "-cJf"])


class RunnerTest(TempDirTest):
    def test_logs_redact_secret_values_and_failures_raise(self) -> None:
        import os
        import sys

        from bento_release.runner import Runner, StepError

        env = {**os.environ, "BENTO_TELEGRAM_API_HASH": "0123456789abcdef-not-a-real-hash"}
        runner = Runner(self.tmp, self.tmp / "logs", env)
        log = runner.run(
            "echo", [sys.executable, "-c", "import os; print('hash=' + os.environ['BENTO_TELEGRAM_API_HASH'])"]
        )
        text = log.read_text()
        self.assertIn("hash=[redacted]", text)
        self.assertNotIn("not-a-real-hash", text)
        with self.assertRaises(StepError):
            runner.run("fail", [sys.executable, "-c", "raise SystemExit(3)"])

    def test_recreates_a_log_dir_discarded_after_init(self) -> None:
        import shutil
        import sys

        from bento_release.runner import Runner

        runner = Runner(self.tmp, self.tmp / "logs", {})
        shutil.rmtree(self.tmp / "logs")  # Build.run discards logs/ of a stale build after creating the Runner
        self.assertTrue(runner.run("ok", [sys.executable, "-c", "pass"]).is_file())


def load_addon_manager():
    """The backend's addon manager, loaded by path so the backend's third-party dependencies are not needed: it uses
    the standard library plus `bento.domain` (stdlib only), which is put on the path."""
    import importlib.util
    import sys

    source = str(REPO / "apps/api/src")
    if source not in sys.path:
        sys.path.insert(0, source)
    path = REPO / "apps/api/src/bento/adapters/runtime/addon_manager.py"
    spec = importlib.util.spec_from_file_location("bento_addon_manager_under_test", path)
    module = importlib.util.module_from_spec(spec)

    sys.modules[spec.name] = module  # dataclasses resolve annotations through sys.modules
    spec.loader.exec_module(module)
    return module


HOSTS = {
    "linux-x64": ("linux", "x86_64"),
    "linux-arm64": ("linux", "aarch64"),
    "macos-x64": ("darwin", "x86_64"),
    "macos-arm64": ("darwin", "arm64"),
    "windows-x64": ("win32", "AMD64"),
}


class AddonsInventoryTest(unittest.TestCase):
    def test_archive_names_match_the_addon_manager(self) -> None:
        manager = load_addon_manager()
        node = {"linux": "linux", "macos": "darwin", "windows": "win32"}
        for host in HOSTS:
            system, arch = host.split("-")
            names = build.addon_archive_names(host)
            for addon in ("ocr", "llama-server"):
                with self.subTest(host=host, addon=addon):
                    expected = manager.addon_archive_name(addon, system=node[system], arch=arch)
                    self.assertEqual(names[addon], expected)
                    self.assertEqual(inventory.classify(expected, V).id, f"addons-{host}")
                    windows = system == "windows"
                    self.assertEqual(
                        build.addon_executable(addon, windows=windows),
                        manager.addon_executable_name(addon, windows=windows),
                    )

    def test_every_addon_host_is_a_target_and_missing_until_built(self) -> None:
        ids = {t.id for t in inventory.targets(inventory.PRODUCT)}
        for host in HOSTS:
            self.assertIn(f"addons-{host}", ids)
        missing = inventory.missing({"bento-ocr-linux-x64.tar.gz"}, inventory.PRODUCT, V)
        self.assertEqual(missing["addons-linux-x64"], [r"^bento-llama-server-linux-x64\.tar\.gz$"])
        self.assertEqual(
            missing["addons-windows-x64"], [r"^bento-ocr-win32-x64\.zip$", r"^bento-llama-server-win32-x64\.zip$"]
        )
        for name in ("bento-ocr-macos-arm64.tar.gz", "bento-ocr-win32-x64.tar.gz", "bento-ocr-linux-x64.zip"):
            with self.subTest(name=name):
                self.assertIsNone(inventory.classify(name, V))

    def test_hosts_that_build_desktop_or_cli_build_the_addons(self) -> None:
        from unittest import mock

        for host, (plat, machine) in HOSTS.items():
            with (
                self.subTest(host=host),
                mock.patch.object(build.sys, "platform", plat),
                mock.patch.object(build.platform, "machine", return_value=machine),
            ):
                self.assertEqual(build.host_id(), host)
                components = build.default_components()
                self.assertIn("addons", components)
                self.assertTrue({"desktop", "cli"} & set(components))
                self.assertTrue(build.Build._owns("addons", f"addons-{host}"))
                self.assertFalse(build.Build._owns("addons", "addons-linux-x64" if host != "linux-x64" else "cli"))
                self.assertFalse(build.Build._owns("cli", f"addons-{host}"))
        self.assertIn("addons", build.MIN_FREE_GB)
        self.assertIn("addons", build.COMPONENTS)


class AddonsArchiveTest(TempDirTest):
    def test_archive_has_executable_in_tar_and_zip(self) -> None:
        import tarfile

        bundle = self.tmp / "linux-x64"
        write(bundle, ["llama-server", "libllama.so"])
        write(bundle / "licenses", ["LICENSE-llama.cpp"])
        archive = self.tmp / "bento-llama-server-linux-x64.tar.gz"
        with tarfile.open(archive, "w:gz") as handle:
            handle.add(bundle, arcname=bundle.name)
        self.assertTrue(build.archive_has_executable(archive, "llama-server"))
        self.assertFalse(build.archive_has_executable(archive, "bento-ocr"))
        zipped = build.zip_directory(bundle, self.tmp / "bento-llama-server-win32-x64.zip")
        self.assertTrue(build.archive_has_executable(zipped, "llama-server"))
        self.assertFalse(build.archive_has_executable(zipped, "llama-server.exe"))
        import zipfile

        with zipfile.ZipFile(zipped) as handle:
            self.assertIn("linux-x64/licenses/LICENSE-llama.cpp", handle.namelist())


class FakeAddonsRunner:
    """Stands in for build-addons.sh: writes the archives it would produce into its --out directory."""

    def __init__(self, names: dict[str, str], *, with_executables: bool = True) -> None:
        self.names = names
        self.with_executables = with_executables
        self.calls: list[tuple[str, list[str]]] = []

    def run(self, step: str, command: list[str], **_: object) -> Path:
        import tarfile

        self.calls.append((step, command))
        out = Path(command[command.index("--out") + 1])
        only = command[command.index("--only") + 1]
        out.mkdir(parents=True, exist_ok=True)
        for addon, name in self.names.items():
            if only not in ("all", addon):
                continue
            staging = out / f"stage-{addon}"
            exe = ("bento-ocr" if addon == "ocr" else "llama-server") if self.with_executables else "README"
            write(staging / "bundle", [exe])
            with tarfile.open(out / name, "w:gz") as handle:
                handle.add(staging / "bundle", arcname="bundle")
        return out


@unittest.skipIf(__import__("sys").platform == "win32", "the POSIX path runs scripts/build-addons.sh")
class AddonsComponentTest(TempDirTest):
    def build_object(self, runner: FakeAddonsRunner, *, release: bool = False) -> build.Build:
        b = object.__new__(build.Build)
        out = self.tmp / "out"
        b.o = build.Options(root=self.tmp, version=V, out=out, release=release, components=("addons",))
        b.root = self.tmp
        b.version = V
        b.work = out / "work"
        b.product = build.channel_dir(out, inventory.PRODUCT, V)
        b.runner = runner
        b.report = build.Report(
            version=V,
            mode="dry-run",
            commit="0" * 40,
            dirty=False,
            host="linux-x64",
            created="2026-12-06T00:00:00+00:00",
        )
        return b

    def test_archives_land_in_the_product_channel_and_its_sha256sums(self) -> None:
        import os
        from unittest import mock

        names = build.addon_archive_names()
        runner = FakeAddonsRunner(names)
        b = self.build_object(runner)
        with mock.patch.dict(os.environ, {build.SKIP_LLAMA_SERVER_ENV: ""}):
            produced = b.c_addons()
        self.assertEqual(sorted(produced), sorted(names.values()))
        _step, command = runner.calls[0]
        self.assertEqual(command[:2], ["bash", build.BUILD_ADDONS_SH])
        self.assertEqual(command[command.index("--only") + 1], "all")
        build.finalize(REPO, b.o.out, V, b.report, None, release=False)
        sums = signing.parse_sums((b.product / signing.SUMS).read_text(encoding="utf-8"))
        for name in names.values():
            self.assertIn(name, sums)
        info = json.loads((b.o.out / "report.json").read_text())["channels"]["v0.1.0"]
        self.assertNotIn(f"addons-{build.host_id()}", info["missing"])
        self.assertEqual(info["unknown"], [])

    def test_an_archive_without_its_executable_fails(self) -> None:
        import os
        from unittest import mock

        b = self.build_object(FakeAddonsRunner(build.addon_archive_names(), with_executables=False))
        with mock.patch.dict(os.environ, {build.SKIP_LLAMA_SERVER_ENV: ""}), self.assertRaises(build.StepError):
            b.c_addons()

    def test_skipping_llama_server_is_a_dry_run_only_shortcut(self) -> None:
        import os
        from unittest import mock

        names = build.addon_archive_names()
        runner = FakeAddonsRunner(names)
        b = self.build_object(runner)
        with mock.patch.dict(os.environ, {build.SKIP_LLAMA_SERVER_ENV: "1"}):
            self.assertEqual(b.c_addons(), [names["ocr"]])
            self.assertEqual(runner.calls[0][1][-1], "ocr")
            self.assertTrue(any("llama-server addon skipped" in note for note in b.report.notes))
            with self.assertRaises(build.StepError):
                self.build_object(runner, release=True).c_addons()


class CliTest(unittest.TestCase):
    def test_components_and_aliases(self) -> None:
        args = cli.parser().parse_args(["build", "--only", "backend,cli", "--skip", "cli"])
        self.assertEqual(cli._components(args), ("backend",))
        args = cli.parser().parse_args(["build", "--only", "addons,cli"])
        self.assertEqual(cli._components(args), ("cli", "addons"))
        with self.assertRaises(build.ReleaseError):
            cli._components(cli.parser().parse_args(["build", "--only", "ios"]))
        self.assertEqual(cli.main(["version", "check"]), 0)


if __name__ == "__main__":
    unittest.main()
