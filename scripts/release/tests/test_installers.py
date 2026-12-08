"""The installers carry the release key and refuse a SHA256SUMS whose signature does not verify."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tarfile
import unittest

from helpers import HAVE_SSH_KEYGEN, REPO, TempDirTest

from bento_release import signing

INSTALLERS = ("scripts/install/install.sh", "scripts/install/install-desktop.sh", "scripts/install/install.ps1")
EMBEDDED_SH = re.compile(r"^RELEASE_ALLOWED_SIGNERS='([^']*)'", re.MULTILINE)
EMBEDDED_PS1 = re.compile(r"^\$ReleaseAllowedSigners = '([^']*)'", re.MULTILINE)
VERSION = "9.9.9"


def embedded_signers(path: str) -> list[str]:
    text = (REPO / path).read_text(encoding="utf-8")
    pattern = EMBEDDED_PS1 if path.endswith(".ps1") else EMBEDDED_SH
    found = pattern.findall(text)
    if len(found) != 1:
        raise AssertionError(f"{path}: expected one embedded release key block, found {len(found)}")
    return [line.strip() for line in found[0].splitlines() if line.strip()]


class EmbeddedKeyTest(unittest.TestCase):
    def test_installers_embed_exactly_the_committed_allowed_signers(self) -> None:
        committed = signing.allowed_signers_entries(REPO / "scripts/release/allowed_signers")
        self.assertTrue(committed)
        for path in INSTALLERS:
            with self.subTest(installer=path):
                self.assertEqual(embedded_signers(path), committed)

    def test_installers_fetch_and_check_the_signature(self) -> None:
        for path in INSTALLERS:
            text = (REPO / path).read_text(encoding="utf-8")
            with self.subTest(installer=path):
                self.assertIn("SHA256SUMS.sig", text)
                self.assertRegex(text, r'"-Y",? "verify"|-Y verify -f')


@unittest.skipUnless(HAVE_SSH_KEYGEN and shutil.which("sh") and shutil.which("curl"), "needs ssh-keygen, sh and curl")
class InstallShSignatureTest(TempDirTest):
    """Runs scripts/install/install.sh against a file:// release folder signed with a throwaway key."""

    def setUp(self) -> None:
        super().setUp()
        self.release = self.tmp / "release"
        self.release.mkdir()
        os_name = {"Linux": "linux", "Darwin": "macos"}.get(os.uname().sysname)
        arch = {"x86_64": "x64", "amd64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(os.uname().machine)
        if not os_name or not arch:
            self.skipTest("unsupported host for install.sh")
        app = self.tmp / "bento"
        app.mkdir()
        (app / "bento").write_text("#!/bin/sh\necho bento\n")
        (app / "bento").chmod(0o755)
        with tarfile.open(self.release / f"bento-cli-{VERSION}-{os_name}-{arch}.tar.gz", "w:gz") as archive:
            archive.add(app, arcname="bento")
        signing.write_sums(self.release)
        self.key = self.ssh_key()
        self.allowed = self.tmp / "allowed_signers"
        self.allowed.write_text(signing.allowed_signers_line(signing.public_key_of(self.key)) + "\n")
        self.home = self.tmp / "home"
        self.home.mkdir()

    def install(self, **extra: str) -> subprocess.CompletedProcess[str]:
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "TMPDIR": str(self.tmp),
            "BENTO_CLI_VERSION": VERSION,
            "BENTO_CLI_BASE_URL": f"file://{self.release}",
            **extra,
        }
        return subprocess.run(
            ["sh", str(REPO / "scripts/install/install.sh")], env=env, capture_output=True, text=True, check=False
        )

    def installed(self) -> bool:
        return (self.home / ".local/bin/bento").exists()

    def test_good_signature_installs(self) -> None:
        signing.sign(self.release, self.key)
        result = self.install(BENTO_ALLOWED_SIGNERS=str(self.allowed))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.installed())
        self.assertNotIn("signature was not checked", result.stdout)

    def test_missing_signature_is_refused(self) -> None:
        result = self.install(BENTO_ALLOWED_SIGNERS=str(self.allowed))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA256SUMS.sig", result.stderr)
        self.assertFalse(self.installed())

    def test_tampered_sums_are_refused(self) -> None:
        signing.sign(self.release, self.key)
        sums = self.release / "SHA256SUMS"
        sums.write_text(sums.read_text() + "0" * 64 + "  extra.bin\n")
        result = self.install(BENTO_ALLOWED_SIGNERS=str(self.allowed))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not signed by the Bento release key", result.stderr)
        self.assertFalse(self.installed())

    def test_embedded_release_key_rejects_another_key(self) -> None:
        signing.sign(self.release, self.key)
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not signed by the Bento release key", result.stderr)
        self.assertFalse(self.installed())

    def test_without_ssh_keygen_only_the_checksum_is_checked(self) -> None:
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        for tool in ("sh", "uname", "tar", "gzip", "awk", "sed", "grep", "mktemp", "curl", "sha256sum", "shasum"):
            found = shutil.which(tool)
            if found:
                os.symlink(found, bin_dir / tool)
        for tool in ("tr", "mkdir", "chmod", "rm", "mv", "ln", "cat", "head", "printf"):
            found = shutil.which(tool)
            if found and not (bin_dir / tool).exists():
                os.symlink(found, bin_dir / tool)
        result = self.install(PATH=str(bin_dir))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("signature was not checked", result.stdout)
        self.assertTrue(self.installed())


@unittest.skipUnless(HAVE_SSH_KEYGEN and shutil.which("bash"), "needs ssh-keygen and bash")
class ArchPkgbuildTest(TempDirTest):
    """packaging/arch/update-pkgbuild.sh takes the tarball checksum from a signed SHA256SUMS only."""

    def run_update(self, release, allowed, pkgbuild) -> subprocess.CompletedProcess[str]:
        env = {**os.environ, "BENTO_ALLOWED_SIGNERS": str(allowed), "PKGBUILD": str(pkgbuild), "TMPDIR": str(self.tmp)}
        script = REPO / "packaging/arch/update-pkgbuild.sh"
        return subprocess.run(
            ["bash", str(script), VERSION, str(release)], env=env, capture_output=True, text=True, check=False
        )

    def test_fills_version_and_real_checksum_and_refuses_bad_signature(self) -> None:
        release = self.tmp / "release"
        release.mkdir()
        (release / f"Bento-linux-x64-{VERSION}.tar.xz").write_bytes(b"tarball")
        signing.write_sums(release)
        key = self.ssh_key()
        signing.sign(release, key)
        allowed = self.tmp / "allowed_signers"
        allowed.write_text(signing.allowed_signers_line(signing.public_key_of(key)) + "\n")
        pkgbuild = self.tmp / "PKGBUILD"
        shutil.copy2(REPO / "packaging/arch/PKGBUILD", pkgbuild)

        result = self.run_update(release, allowed, pkgbuild)
        self.assertEqual(result.returncode, 0, result.stderr)
        text = pkgbuild.read_text()
        self.assertIn(f"pkgver={VERSION}\n", text)
        self.assertIn(f"sha256sums=('{signing.sha256(release / f'Bento-linux-x64-{VERSION}.tar.xz')}')", text)
        self.assertNotIn("SKIP", text)

        before = text
        (release / "SHA256SUMS").write_text(f"{'0' * 64}  Bento-linux-x64-{VERSION}.tar.xz\n")
        result = self.run_update(release, allowed, pkgbuild)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not verify", result.stderr)
        self.assertEqual(pkgbuild.read_text(), before)


if __name__ == "__main__":
    unittest.main()
