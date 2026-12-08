"""Thin-signer remote release (`bento-release publish-remote`).

Cloud runners (`release-build.yml`) compile the ~2.3 GB of desktop, CLI, addon, backend, SBOM, and
unsigned Android artifacts and stage the unsigned product assets into a Draft GitHub Release. This
module never downloads or uploads those multi-gigabyte binaries: it verifies CI evidence and every
draft asset's SHA-256 digest from GitHub's API against `SHA256SUMS-staged`, signs only the update
manifests and unified `SHA256SUMS` locally, uploads the tiny signature files, re-verifies every
remote digest, and publishes. For Android it downloads only the unsigned APKs + SBOMs, signs them
locally with `apps/android/scripts/release.sh --sign-only`, creates and verifies the `android-vX.Y.Z`
draft release, and publishes with `--latest=false`.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

from bento_release import build, changelog, inventory, publish, signing
from bento_release.build import ALLOWED_SIGNERS, ReleaseError, channel_dir, git, signed_tag_at, update_key_text
from bento_release.runner import find_node_dir, say

REPOSITORY = publish.REPOSITORY
CI_WORKFLOWS = ("ci.yml", "android.yml", "android-journeys.yml")
RELEASE_WORKFLOW = "release-build.yml"
METADATA_ARTIFACT = "release-metadata"
ANDROID_ARTIFACT = "android-unsigned-apks"

_HEX_SHA = re.compile(r"^[0-9a-fA-F]{7,40}$")
_HEX_SHA256 = re.compile(r"^[0-9a-f]{64}$")
_ANDROID_KEYSTORE_ENV = (
    "BENTO_ANDROID_KEYSTORE",
    "BENTO_ANDROID_KEYSTORE_PASSWORD",
    "BENTO_ANDROID_KEY_ALIAS",
    "BENTO_ANDROID_KEY_PASSWORD",
)


# ---------------------------------------------------------------------------------------------- gh helpers


def _gh(*args: str, capture: bool = False) -> str:
    gh = shutil.which("gh")
    if not gh:
        raise ReleaseError("the GitHub CLI (gh) is required for remote releases")
    result = subprocess.run(
        [gh, *args],
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        detail = (result.stderr or "").strip().splitlines()
        suffix = f": {detail[-1]}" if detail else ""
        raise ReleaseError(f"gh {' '.join(args[:3])} failed (exit {result.returncode}){suffix}")
    return result.stdout or ""


def _gh_api(endpoint: str) -> Any:
    raw = _gh("api", endpoint, capture=True)
    try:
        return json.loads(raw)
    except json.JSONDecodeError as error:
        raise ReleaseError(f"gh api {endpoint} returned invalid JSON: {error}") from None


def _find_release_by_tag(tag: str, *, repository: str = REPOSITORY) -> dict[str, Any] | None:
    """Finds a release (including drafts) by tag via the list endpoint.

    `GET /repos/{owner}/{repo}/releases/tags/{tag}` returns 404 for drafts, so draft discovery must
    query the releases list endpoint.
    """
    releases = _gh_api(f"repos/{repository}/releases?per_page=30")
    if not isinstance(releases, list):
        raise ReleaseError(f"unexpected response from GitHub releases API for {tag}")
    matches = [rel for rel in releases if isinstance(rel, dict) and rel.get("tag_name") == tag]
    if len(matches) > 1:
        raise ReleaseError(f"multiple GitHub releases found for tag {tag}; clean up duplicate drafts first")
    return matches[0] if matches else None


def _extract_remote_digests(release: dict[str, Any], tag: str) -> dict[str, str]:
    """Returns `{asset_name: sha256_hex}` from a GitHub release payload; refuses missing/invalid digests."""
    digests: dict[str, str] = {}
    for asset in release.get("assets", []):
        if not isinstance(asset, dict):
            raise ReleaseError(f"{tag}: malformed asset entry in GitHub release response")
        name = asset.get("name")
        if not isinstance(name, str) or not name:
            raise ReleaseError(f"{tag}: release asset is missing a name")
        if name in digests:
            raise ReleaseError(f"{tag}: duplicate release asset {name}")
        digest = asset.get("digest")
        if not isinstance(digest, str) or not digest.startswith("sha256:"):
            raise ReleaseError(f"{tag}: asset {name} is missing a sha256 digest from GitHub")
        hex_digest = digest.removeprefix("sha256:").lower()
        if not _HEX_SHA256.fullmatch(hex_digest):
            raise ReleaseError(f"{tag}: asset {name} has an invalid sha256 digest from GitHub")
        digests[name] = hex_digest
    return digests


def _node_env() -> dict[str, str]:
    env = dict(os.environ)
    node_dir = find_node_dir()
    if node_dir:
        env["PATH"] = node_dir + os.pathsep + env.get("PATH", "")
    return env


def _confirm(version: str, *, assume_yes: bool) -> None:
    if assume_yes:
        return
    if not sys.stdin.isatty():
        raise ReleaseError("publishing needs --yes when stdin is not a terminal")
    if input(f"Type the version ({version}) to publish: ").strip() != version:
        raise ReleaseError("not confirmed")


# ---------------------------------------------------------------------------------------------- CI evidence


def actions_ci_evidence_problems(
    root: Path,
    commit: str,
    *,
    workflows: tuple[str, ...] = CI_WORKFLOWS,
    repository: str = REPOSITORY,
) -> list[str]:
    """Verifies each required GitHub Actions workflow has a completed success run for `commit` or its tree."""
    tree = git(root, "rev-parse", f"{commit}^{{tree}}")
    tree_cache: dict[str, str] = {commit: tree}

    def matches_commit_or_tree(sha: str) -> bool:
        if not sha or not _HEX_SHA.fullmatch(sha):
            return False
        if sha == commit:
            return True
        if sha not in tree_cache:
            tree_cache[sha] = git(root, "rev-parse", "-q", "--verify", f"{sha}^{{tree}}", check=False)
        return bool(tree_cache[sha]) and tree_cache[sha] == tree

    problems: list[str] = []
    for workflow in workflows:
        try:
            data = _gh_api(f"repos/{repository}/actions/workflows/{workflow}/runs?per_page=20")
        except ReleaseError as error:
            problems.append(f"GitHub Actions {workflow}: {error}")
            continue
        runs = data.get("workflow_runs", []) if isinstance(data, dict) else []
        matching = [
            run for run in runs if isinstance(run, dict) and matches_commit_or_tree(str(run.get("head_sha") or ""))
        ]
        if any(run.get("status") == "completed" and run.get("conclusion") == "success" for run in matching):
            continue
        if matching:
            latest = matching[0]
            problems.append(
                f"GitHub Actions {workflow}: latest run for {commit[:10]} is "
                f"{latest.get('status')}/{latest.get('conclusion')}, not completed/success"
            )
        else:
            problems.append(
                f"GitHub Actions {workflow}: no completed successful run for {commit[:10]} (tree {tree[:10]})"
            )
    return problems


def ci_evidence_problems(
    root: Path,
    commit: str,
    *,
    evidence: Path | None = None,
    workflows: tuple[str, ...] = CI_WORKFLOWS,
    repository: str = REPOSITORY,
) -> list[str]:
    """Passes if either local CI evidence or GitHub Actions CI evidence has a PASS for `commit` (or its tree)."""
    local_problems = build.ci_evidence_problems(root, commit, evidence)
    if not local_problems:
        return []
    actions_problems = actions_ci_evidence_problems(root, commit, workflows=workflows, repository=repository)
    if not actions_problems:
        return []
    return [*actions_problems, f"local CI fallback: {'; '.join(local_problems)}"]


# ---------------------------------------------------------------------------------------------- release run discovery


def resolve_release_run(
    commit: str,
    version: str,
    run_id: int | str | None = None,
    *,
    repository: str = REPOSITORY,
    workflow: str = RELEASE_WORKFLOW,
) -> dict[str, Any]:
    """Finds and verifies the completed, successful `release-build.yml` run for `commit`."""
    if run_id is not None:
        run_id_str = str(run_id).strip()
        if not run_id_str.isdigit():
            raise ReleaseError(f"invalid workflow run id: {run_id}")
        run = _gh_api(f"repos/{repository}/actions/runs/{run_id_str}")
        if not isinstance(run, dict):
            raise ReleaseError(f"unexpected response for workflow run {run_id_str}")
        path = str(run.get("path") or "")
        if path and not path.endswith(workflow):
            raise ReleaseError(f"workflow run {run_id_str} is {path}, expected {workflow}")
        if run.get("status") != "completed" or run.get("conclusion") != "success":
            raise ReleaseError(
                f"workflow run {run_id_str} is {run.get('status')}/{run.get('conclusion')}, expected completed/success"
            )
        if run.get("head_sha") != commit:
            raise ReleaseError(
                f"workflow run {run_id_str} is for commit {str(run.get('head_sha') or '')[:10]}, "
                f"expected HEAD {commit[:10]}"
            )
        return run

    data = _gh_api(f"repos/{repository}/actions/workflows/{workflow}/runs?per_page=20")
    runs = data.get("workflow_runs", []) if isinstance(data, dict) else []
    matching = [run for run in runs if isinstance(run, dict) and run.get("head_sha") == commit]
    for run in matching:
        if run.get("status") == "completed" and run.get("conclusion") == "success":
            return run
    if matching:
        latest = matching[0]
        raise ReleaseError(
            f"latest {workflow} run for v{version} ({commit[:10]}) is "
            f"{latest.get('status')}/{latest.get('conclusion')}, not completed/success"
        )
    raise ReleaseError(f"no {workflow} run found for v{version} at HEAD {commit[:10]}")


# ---------------------------------------------------------------------------------------------- metadata validation


def _validate_release_metadata(metadata_dir: Path, version: str, commit: str) -> dict[str, str]:
    """Validates `manifest.json` (if present), every `reports/*.json`, and parses `SHA256SUMS-staged`."""
    problems: list[str] = []

    manifest_path = metadata_dir / "manifest.json"
    if manifest_path.is_file():
        try:
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as error:
            problems.append(f"manifest.json is invalid JSON: {error}")
        else:
            if not isinstance(manifest, dict):
                problems.append("manifest.json must be a JSON object")
            else:
                if "version" in manifest and manifest["version"] != version:
                    problems.append(f"manifest.json is version {manifest['version']}, expected {version}")
                if "commit" in manifest and manifest["commit"] != commit:
                    problems.append(
                        f"manifest.json is for commit {str(manifest['commit'])[:10]}, expected {commit[:10]}"
                    )
                if "mode" in manifest and manifest["mode"] != "release":
                    problems.append(f"manifest.json mode is {manifest['mode']}, expected release")

    reports_dir = metadata_dir / "reports"
    report_files = sorted(reports_dir.glob("*.json")) if reports_dir.is_dir() else []
    if not report_files:
        problems.append(f"{METADATA_ARTIFACT} contains no reports/*.json")
    for report_file in report_files:
        try:
            data = json.loads(report_file.read_text(encoding="utf-8"))
        except json.JSONDecodeError as error:
            problems.append(f"{report_file.name}: invalid JSON ({error})")
            continue
        if not isinstance(data, dict):
            problems.append(f"{report_file.name}: report must be a JSON object")
            continue
        if data.get("version") != version:
            problems.append(f"{report_file.name}: version is {data.get('version')}, expected {version}")
        if data.get("commit") != commit:
            problems.append(
                f"{report_file.name}: commit is {str(data.get('commit') or '')[:10]}, expected {commit[:10]}"
            )
        if data.get("mode") != "release":
            problems.append(f"{report_file.name}: mode is {data.get('mode')}, expected release")
        if data.get("dirty"):
            problems.append(f"{report_file.name}: built from a dirty working tree")
        components = data.get("components")
        if not isinstance(components, dict):
            problems.append(f"{report_file.name}: missing components map")
            continue
        failed = [
            name
            for name, info in components.items()
            if not isinstance(info, dict) or info.get("status") not in {"built", "imported"}
        ]
        if failed:
            problems.append(f"{report_file.name}: failed or unbuilt components: {', '.join(sorted(failed))}")

    staged_path = metadata_dir / "SHA256SUMS-staged"
    if not staged_path.is_file():
        problems.append(f"{METADATA_ARTIFACT} is missing SHA256SUMS-staged")
        raise ReleaseError("metadata validation failed:\n  - " + "\n  - ".join(problems))

    try:
        raw_staged = signing.parse_sums(staged_path.read_text(encoding="utf-8"))
    except signing.SigningError as error:
        problems.append(f"SHA256SUMS-staged: {error}")
        raise ReleaseError("metadata validation failed:\n  - " + "\n  - ".join(problems)) from None

    if not raw_staged:
        problems.append("SHA256SUMS-staged is empty")

    staged: dict[str, str] = {}
    seen_lower: dict[str, str] = {}
    for raw_name, digest in raw_staged.items():
        name = publish.github_asset_name(raw_name)
        if name in signing.EXCLUDED:
            problems.append(f"SHA256SUMS-staged must not list excluded file {name}")
            continue
        if name.endswith(".sig") and inventory.UPDATE_MANIFEST.match(name.removesuffix(".sig")):
            problems.append(f"SHA256SUMS-staged must not list pre-signed manifest signature {name}")
            continue
        owner = inventory.classify(name, version)
        if owner is None or owner.channel != inventory.PRODUCT:
            problems.append(f"SHA256SUMS-staged lists unknown or non-product asset {name}")
            continue
        key = name.lower()
        if key in seen_lower:
            problems.append(f"SHA256SUMS-staged has colliding asset names: {seen_lower[key]} and {name}")
            continue
        seen_lower[key] = name
        staged[name] = digest.lower()

    if problems:
        raise ReleaseError("metadata validation failed:\n  - " + "\n  - ".join(problems))
    return staged


def _parse_relative_sums(text: str, label: str) -> dict[str, str]:
    """Parses `<sha256>  <relative-path>` lines, allowing subdirectories like `mapping/...` without traversal."""
    entries: dict[str, str] = {}
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        digest, separator, name = line.partition("  ")
        name = name.removeprefix("*")
        if (
            not separator
            or not _HEX_SHA256.fullmatch(digest)
            or not name
            or "\\" in name
            or name.startswith("/")
            or any(part in {"", ".", ".."} for part in name.split("/"))
        ):
            raise ReleaseError(f"{label} line {number} is not `<sha256>  <relative-file>`")
        if name in entries:
            raise ReleaseError(f"{label} lists {name} twice")
        entries[name] = digest
    return entries


def _verify_relative_sums(directory: Path, entries: dict[str, str], label: str) -> None:
    """Verifies every path in `entries` is a regular file inside `directory` matching its SHA-256."""
    base = directory.resolve()
    problems: list[str] = []
    for rel_path, expected in entries.items():
        candidate = directory / rel_path
        # Refuse symlinks at the file or any intermediate directory inside `directory`.
        current = candidate
        symlinked = False
        while current != directory:
            if current.is_symlink():
                symlinked = True
                break
            current = current.parent
        if symlinked:
            problems.append(f"{rel_path} must not be a symlink")
            continue
        resolved = candidate.resolve()
        if not resolved.is_relative_to(base):
            problems.append(f"{rel_path} escapes {directory}")
            continue
        if not candidate.is_file():
            problems.append(f"{rel_path} is listed in {label} but missing")
            continue
        if candidate.stat().st_size == 0:
            problems.append(f"{rel_path} is empty")
            continue
        actual = signing.sha256(candidate)
        if actual != expected:
            problems.append(f"{rel_path} does not match {label} (got {actual[:12]}, expected {expected[:12]})")
    if problems:
        raise ReleaseError(f"{label} verification failed:\n  - " + "\n  - ".join(problems))


def _write_sums_from_map(directory: Path, hashes: dict[str, str]) -> Path:
    """Writes `SHA256SUMS` from a `{filename: sha256}` map without requiring the files on disk."""
    filtered = {name: digest for name, digest in hashes.items() if name not in signing.EXCLUDED}
    if not filtered:
        raise ReleaseError("no assets to record in SHA256SUMS")
    lines = [f"{filtered[name]}  {name}\n" for name in sorted(filtered)]
    output = directory / signing.SUMS
    output.write_text("".join(lines), encoding="utf-8")
    stale = directory / signing.SIGNATURE
    if stale.exists():
        stale.unlink()
    return output


def _diff_digests(actual: dict[str, str], expected: dict[str, str], tag: str) -> list[str]:
    return [
        *(f"{tag}: {name} is missing on the GitHub draft release" for name in sorted(set(expected) - set(actual))),
        *(
            f"{tag}: unexpected extra asset {name} on the GitHub draft release"
            for name in sorted(set(actual) - set(expected))
        ),
        *(
            f"{tag}: {name} digest mismatch (GitHub {actual[name][:12]} != expected {expected[name][:12]})"
            for name in sorted(set(actual) & set(expected))
            if actual[name] != expected[name]
        ),
    ]


# ---------------------------------------------------------------------------------------------- product thin-signer


def _product_preflight(
    root: Path,
    version: str,
    commit: str,
    signing_key: Path | None,
    *,
    skip_ci_evidence: bool,
    repository: str = REPOSITORY,
) -> str:
    tag = inventory.tag_for(inventory.PRODUCT, version)
    problems: list[str] = []
    if git(root, "status", "--porcelain"):
        problems.append("the working tree is not clean")
    problems += signed_tag_at(root, tag, commit)
    if not signing.allowed_signers_entries(root / ALLOWED_SIGNERS):
        problems.append(f"{ALLOWED_SIGNERS} has no release key")
    if signing_key is None:
        problems.append("pass --signing-key or set BENTO_RELEASE_SIGNING_KEY")
    elif not signing_key.is_file():
        problems.append(f"signing key not found: {signing_key}")
    try:
        update_key = update_key_text()
    except ReleaseError as error:
        problems.append(str(error))
        update_key = None
    else:
        if update_key is None:
            problems.append("set BENTO_UPDATE_SIGNING_KEY_FILE or BENTO_UPDATE_SIGNING_KEY")
    if not skip_ci_evidence:
        problems += ci_evidence_problems(root, commit, repository=repository)
    if problems:
        raise ReleaseError("refusing to publish remote product release:\n  - " + "\n  - ".join(problems))
    assert update_key is not None
    return update_key


def _find_metadata_manifests(metadata_dir: Path, tag: str) -> dict[str, Path]:
    found = {
        p.name: p
        for p in sorted(metadata_dir.iterdir())
        if p.is_file() and inventory.DESKTOP_UPDATE_MANIFEST.match(p.name)
    }
    if found:
        return found
    nested = metadata_dir / tag
    if nested.is_dir():
        return {
            p.name: p
            for p in sorted(nested.iterdir())
            if p.is_file() and inventory.DESKTOP_UPDATE_MANIFEST.match(p.name)
        }
    return {}


def publish_remote_product(
    root: Path,
    out: Path,
    version: str,
    *,
    run_id: int | str | None = None,
    signing_key: Path | None = None,
    allow_missing: set[str] | None = None,
    skip_ci_evidence: bool = False,
    assume_yes: bool = False,
    repository: str = REPOSITORY,
) -> None:
    """Thin-signer publish for `v<version>`: verifies remote draft digests, signs locally, publishes."""
    allow = set(allow_missing or ())
    commit = git(root, "rev-parse", "HEAD")
    tag = inventory.tag_for(inventory.PRODUCT, version)
    update_key = _product_preflight(
        root, version, commit, signing_key, skip_ci_evidence=skip_ci_evidence, repository=repository
    )
    assert signing_key is not None

    run = resolve_release_run(commit, version, run_id=run_id, repository=repository)
    resolved_run_id = str(run["id"])

    work = out / "work"
    metadata_dir = work / "metadata"
    sign_dir = work / "sign"
    shutil.rmtree(metadata_dir, ignore_errors=True)
    shutil.rmtree(sign_dir, ignore_errors=True)
    metadata_dir.mkdir(parents=True, exist_ok=True)
    sign_dir.mkdir(parents=True, exist_ok=True)

    _gh("run", "download", resolved_run_id, "-n", METADATA_ARTIFACT, "-D", str(metadata_dir), "--repo", repository)

    expected_staged = _validate_release_metadata(metadata_dir, version, commit)

    draft = _find_release_by_tag(tag, repository=repository)
    if draft is None:
        raise ReleaseError(f"no draft GitHub release found for {tag}")
    if not draft.get("draft"):
        raise ReleaseError(f"release {tag} is already published on GitHub (draft=false); never modifying it")

    remote_digests = _extract_remote_digests(draft, tag)

    problems = _diff_digests(remote_digests, expected_staged, tag)
    for name in sorted(remote_digests):
        owner = inventory.classify(name, version)
        if owner is None or owner.channel != inventory.PRODUCT:
            problems.append(f"{tag}: draft release asset {name} is outside the product inventory")
    for target_id, patterns in inventory.missing(set(remote_digests), inventory.PRODUCT, version).items():
        if target_id not in allow:
            problems.append(
                f"{tag}: {target_id} is missing ({', '.join(patterns)}); build it or pass --allow-missing {target_id}"
            )
    if problems:
        raise ReleaseError("draft release verification failed:\n  - " + "\n  - ".join(problems))

    remote_manifests = sorted(name for name in remote_digests if inventory.DESKTOP_UPDATE_MANIFEST.match(name))
    local_manifests = _find_metadata_manifests(metadata_dir, tag)
    manifest_problems: list[str] = [
        *(
            f"{tag}: {name} is on the draft release but missing from {METADATA_ARTIFACT}"
            for name in sorted(set(remote_manifests) - set(local_manifests))
        ),
        *(
            f"{tag}: {name} is in {METADATA_ARTIFACT} but missing from the draft release"
            for name in sorted(set(local_manifests) - set(remote_manifests))
        ),
    ]
    for name in sorted(set(remote_manifests) & set(local_manifests)):
        local_sha = signing.sha256(local_manifests[name])
        if local_sha != remote_digests[name]:
            manifest_problems.append(
                f"{tag}: {name} in {METADATA_ARTIFACT} ({local_sha[:12]}) does not match "
                f"draft release asset ({remote_digests[name][:12]})"
            )
    if manifest_problems:
        raise ReleaseError("update manifest verification failed:\n  - " + "\n  - ".join(manifest_problems))

    for name in remote_manifests:
        shutil.copy2(local_manifests[name], sign_dir / name)

    if remote_manifests:
        build.sign_update_manifests(root, sign_dir, update_key, _node_env())

    sig_files = sorted(sign_dir.glob("bento-update-*.json.sig"))
    local_sig_hashes = {p.name: signing.sha256(p) for p in sig_files}

    combined = {**remote_digests, **local_sig_hashes}
    unsigned = inventory.unsigned_manifests(set(combined))
    if unsigned:
        raise ReleaseError(f"{tag}: update manifests still without signature: {', '.join(unsigned)}")

    sums_path = _write_sums_from_map(sign_dir, combined)
    sig_path = signing.sign(sign_dir, signing_key)
    signing.verify(sign_dir, root / ALLOWED_SIGNERS)

    upload_files = [*sig_files, sums_path, sig_path]
    # Keep a local record of the signed metadata in dist/release/<version>/v<version>/.
    product_dir = channel_dir(out, inventory.PRODUCT, version)
    product_dir.mkdir(parents=True, exist_ok=True)
    for path in upload_files:
        shutil.copy2(path, product_dir / path.name)
        (product_dir / path.name).chmod(0o644)

    say("about to sign and publish remote product release (this is public and cannot be undone cleanly):")
    say(
        f"  gh release upload {tag} ({len(upload_files)} signed files from run {resolved_run_id}); "
        f"gh release edit {tag} --draft=false --latest"
    )
    if allow:
        say(f"  missing targets accepted: {', '.join(sorted(allow))}")
    _confirm(version, assume_yes=assume_yes)

    _gh("release", "upload", tag, "--repo", repository, "--clobber", *map(str, upload_files))

    refreshed = _find_release_by_tag(tag, repository=repository)
    if refreshed is None or not refreshed.get("draft"):
        raise ReleaseError(f"{tag}: draft release disappeared or changed state before publishing")
    final_remote = _extract_remote_digests(refreshed, tag)
    expected_final = {
        **combined,
        signing.SUMS: signing.sha256(sums_path),
        signing.SIGNATURE: signing.sha256(sig_path),
    }
    final_problems = _diff_digests(final_remote, expected_final, tag)
    if final_problems:
        raise ReleaseError(
            "post-upload draft verification failed (draft was NOT published):\n  - " + "\n  - ".join(final_problems)
        )

    _gh("release", "edit", tag, "--repo", repository, "--draft=false", "--latest")
    shutil.rmtree(metadata_dir, ignore_errors=True)
    shutil.rmtree(sign_dir, ignore_errors=True)
    say(f"published https://github.com/{repository}/releases/tag/{tag}")
    say("next: update apps/site/site.config.json with the exact asset names (docs/dev/releasing.md)")


# ---------------------------------------------------------------------------------------------- android thin-signer


def _android_preflight(
    root: Path,
    version: str,
    commit: str,
    signing_key: Path | None,
    *,
    skip_ci_evidence: bool,
    repository: str = REPOSITORY,
) -> tuple[str, str]:
    tag = inventory.tag_for(inventory.ANDROID, version)
    problems: list[str] = []
    if git(root, "status", "--porcelain"):
        problems.append("the working tree is not clean")
    problems += signed_tag_at(root, tag, commit)
    if not signing.allowed_signers_entries(root / ALLOWED_SIGNERS):
        problems.append(f"{ALLOWED_SIGNERS} has no release key")
    if signing_key is None:
        problems.append("pass --signing-key or set BENTO_RELEASE_SIGNING_KEY")
    elif not signing_key.is_file():
        problems.append(f"signing key not found: {signing_key}")
    try:
        update_key = update_key_text()
    except ReleaseError as error:
        problems.append(str(error))
        update_key = None
    else:
        if update_key is None:
            problems.append("set BENTO_UPDATE_SIGNING_KEY_FILE or BENTO_UPDATE_SIGNING_KEY")
    for env_name in _ANDROID_KEYSTORE_ENV:
        value = os.environ.get(env_name, "").strip()
        if not value:
            problems.append(f"{env_name} is not set")
        elif env_name == "BENTO_ANDROID_KEYSTORE" and not Path(value).expanduser().is_file():
            problems.append(f"{env_name} does not name a readable file")
    notes_body = ""
    try:
        notes_body, _ = changelog.release_notes(changelog.read(root), version, allow_unreleased=False)
    except changelog.ChangelogError as error:
        problems.append(str(error))
    if not skip_ci_evidence:
        problems += ci_evidence_problems(root, commit, repository=repository)
    if problems:
        raise ReleaseError("refusing to publish remote Android release:\n  - " + "\n  - ".join(problems))
    existing = _find_release_by_tag(tag, repository=repository)
    if existing is not None:
        raise ReleaseError(
            f"release {tag} already exists on GitHub; inspect it (a release is never overwritten automatically)"
        )
    assert update_key is not None
    return update_key, notes_body


def _run_android_signer(root: Path, version: str, signed_dir: Path, env: dict[str, str]) -> None:
    cmd = [
        "bash",
        str(root / "apps/android/scripts/release.sh"),
        "--sign-only",
        "--version",
        version,
        "--out",
        str(signed_dir),
    ]
    result = subprocess.run(cmd, cwd=root, env=env, check=False)
    if result.returncode != 0:
        raise ReleaseError(f"apps/android/scripts/release.sh --sign-only failed (exit {result.returncode})")


def _find_android_sboms(download_dir: Path, tag: str, version: str) -> list[Path]:
    found: list[Path] = []
    for name in (f"bento-{version}-android-gradle.cdx.json", f"bento-{version}-android-python.cdx.json"):
        for candidate in (download_dir / name, download_dir / tag / name):
            if candidate.is_file():
                found.append(candidate)
                break
    return found


def publish_remote_android(
    root: Path,
    out: Path,
    version: str,
    *,
    run_id: int | str | None = None,
    signing_key: Path | None = None,
    allow_missing: set[str] | None = None,
    skip_ci_evidence: bool = False,
    assume_yes: bool = False,
    remote: str = "origin",
    repository: str = REPOSITORY,
) -> None:
    """Thin-signer publish for `android-v<version>`: downloads unsigned APKs, signs locally, publishes."""
    allow = set(allow_missing or ())
    commit = git(root, "rev-parse", "HEAD")
    tag = inventory.tag_for(inventory.ANDROID, version)
    update_key, notes_body = _android_preflight(
        root, version, commit, signing_key, skip_ci_evidence=skip_ci_evidence, repository=repository
    )
    assert signing_key is not None

    run = resolve_release_run(commit, version, run_id=run_id, repository=repository)
    resolved_run_id = str(run["id"])

    work = out / "work"
    download_dir = work / "android"
    signed_dir = work / "android-signed"
    shutil.rmtree(download_dir, ignore_errors=True)
    shutil.rmtree(signed_dir, ignore_errors=True)
    download_dir.mkdir(parents=True, exist_ok=True)
    signed_dir.mkdir(parents=True, exist_ok=True)

    _gh("run", "download", resolved_run_id, "-n", ANDROID_ARTIFACT, "-D", str(download_dir), "--repo", repository)

    unsigned_sums_path = download_dir / "SHA256SUMS-unsigned"
    if not unsigned_sums_path.is_file():
        raise ReleaseError(f"{ANDROID_ARTIFACT} is missing SHA256SUMS-unsigned")
    unsigned_entries = _parse_relative_sums(unsigned_sums_path.read_text(encoding="utf-8"), "SHA256SUMS-unsigned")
    if not unsigned_entries:
        raise ReleaseError("SHA256SUMS-unsigned is empty")
    expected_unsigned = (
        f"bento-android-{version}-arm64-v8a.apk",
        f"bento-android-{version}-universal.apk",
        f"mapping/bento-android-{version}-arm64-v8a-mapping.txt",
        f"mapping/bento-android-{version}-universal-mapping.txt",
    )
    missing_entries = [name for name in expected_unsigned if name not in unsigned_entries]
    if missing_entries:
        raise ReleaseError(f"SHA256SUMS-unsigned does not cover: {', '.join(missing_entries)}")
    _verify_relative_sums(download_dir, unsigned_entries, "SHA256SUMS-unsigned")

    for apk_name in (f"bento-android-{version}-arm64-v8a.apk", f"bento-android-{version}-universal.apk"):
        shutil.copy2(download_dir / apk_name, signed_dir / apk_name)
    if (download_dir / "mapping").is_dir():
        shutil.copytree(download_dir / "mapping", signed_dir / "mapping")

    signer_env = {**_node_env(), "BENTO_UPDATE_SIGNING_KEY": update_key}
    _run_android_signer(root, version, signed_dir, signer_env)

    android_dir = channel_dir(out, inventory.ANDROID, version)
    shutil.rmtree(android_dir, ignore_errors=True)
    android_dir.mkdir(parents=True, exist_ok=True)

    signed_files = (
        sorted(signed_dir.glob(f"bento-android-{version}-*.apk"))
        + sorted(signed_dir.glob("bento-update-android-*.json*"))
        + [signed_dir / f"SHA256SUMS-android-{version}.txt"]
        + _find_android_sboms(download_dir, tag, version)
    )
    build.copy_into(signed_files, android_dir)

    if (signed_dir / "mapping").is_dir():
        private_mapping = out / "private" / "mapping"
        private_mapping.mkdir(parents=True, exist_ok=True)
        for mapping in (signed_dir / "mapping").iterdir():
            if mapping.is_file():
                shutil.copy2(mapping, private_mapping / mapping.name)

    signing.write_sums(android_dir)
    signing.sign(android_dir, signing_key)
    signing.verify(android_dir, root / ALLOWED_SIGNERS)

    problems = [f"{tag}: {problem}" for problem in signing.check_sums(android_dir)]
    names = {p.name for p in android_dir.iterdir() if p.is_file()}
    for target_id, patterns in inventory.missing(names, inventory.ANDROID, version).items():
        if target_id not in allow:
            problems.append(
                f"{tag}: {target_id} is missing ({', '.join(patterns)}); build it or pass --allow-missing {target_id}"
            )
    unsigned = inventory.unsigned_manifests(names)
    if unsigned:
        problems.append(f"{tag}: update manifests without signature: {', '.join(unsigned)}")
    unknown = sorted(
        n
        for n in names
        if n not in signing.EXCLUDED
        and ((owner := inventory.classify(n, version)) is None or owner.channel != inventory.ANDROID)
    )
    if unknown:
        problems.append(f"{tag}: files outside the Android inventory: {', '.join(unknown)}")
    if problems:
        raise ReleaseError("refusing to publish Android release:\n  - " + "\n  - ".join(problems))

    notes_path = out / "notes" / f"{tag}.md"
    notes_path.parent.mkdir(parents=True, exist_ok=True)
    notes_path.write_text(build.release_notes_document(notes_body, tag, inventory.ANDROID), encoding="utf-8")

    files = sorted(p for p in android_dir.iterdir() if p.is_file())
    say("about to publish signed Android release (this is public and cannot be undone cleanly):")
    say(f"  git push {remote} {tag}; gh release create {tag} ({len(files)} assets, latest=no)")
    if allow:
        say(f"  missing targets accepted: {', '.join(sorted(allow))}")
    _confirm(version, assume_yes=assume_yes)

    push_result = subprocess.run(["git", "-C", str(root), "push", remote, f"refs/tags/{tag}"], check=False)
    if push_result.returncode != 0:
        raise ReleaseError(f"git push {remote} {tag} failed")

    _gh(
        "release",
        "create",
        tag,
        "--repo",
        repository,
        "--verify-tag",
        "--draft",
        "--title",
        f"Bento para Android {version}",
        "--notes-file",
        str(notes_path),
        *map(str, files),
    )

    draft = _find_release_by_tag(tag, repository=repository)
    if draft is None or not draft.get("draft"):
        raise ReleaseError(f"{tag}: draft release was not found after creation")
    remote_sizes = {asset["name"]: asset.get("size") for asset in draft.get("assets", []) if isinstance(asset, dict)}
    local_sizes = {publish.github_asset_name(p.name): p.stat().st_size for p in files}
    if remote_sizes != local_sizes:
        raise ReleaseError(
            f"{tag}: uploaded draft asset sizes do not match local files; inspect the draft before retrying"
        )
    remote_digests = _extract_remote_digests(draft, tag)
    local_digests = {publish.github_asset_name(p.name): signing.sha256(p) for p in files}
    digest_problems = _diff_digests(remote_digests, local_digests, tag)
    if digest_problems:
        raise ReleaseError(
            f"{tag}: uploaded draft digests do not match local files (draft was NOT published):\n  - "
            + "\n  - ".join(digest_problems)
        )

    _gh("release", "edit", tag, "--repo", repository, "--draft=false", "--latest=false")
    shutil.rmtree(download_dir, ignore_errors=True)
    shutil.rmtree(signed_dir, ignore_errors=True)
    say(f"published https://github.com/{repository}/releases/tag/{tag}")


# ---------------------------------------------------------------------------------------------- entrypoint


def publish_remote(
    root: Path,
    out: Path,
    version: str,
    channels: list[str],
    *,
    run_id: int | str | None = None,
    signing_key: Path | None = None,
    allow_missing: set[str] | None = None,
    skip_ci_evidence: bool = False,
    assume_yes: bool = False,
    remote: str = "origin",
    repository: str = REPOSITORY,
) -> None:
    """Publishes one or both channels from a completed `release-build.yml` workflow run."""
    if channels == [inventory.PRODUCT]:
        publish_remote_product(
            root,
            out,
            version,
            run_id=run_id,
            signing_key=signing_key,
            allow_missing=allow_missing,
            skip_ci_evidence=skip_ci_evidence,
            assume_yes=assume_yes,
            repository=repository,
        )
        return
    if channels == [inventory.ANDROID]:
        publish_remote_android(
            root,
            out,
            version,
            run_id=run_id,
            signing_key=signing_key,
            allow_missing=allow_missing,
            skip_ci_evidence=skip_ci_evidence,
            assume_yes=assume_yes,
            remote=remote,
            repository=repository,
        )
        return

    commit = git(root, "rev-parse", "HEAD")
    if not skip_ci_evidence:
        ci_problems = ci_evidence_problems(root, commit, repository=repository)
        if ci_problems:
            raise ReleaseError("refusing to publish remote release:\n  - " + "\n  - ".join(ci_problems))

    # Run preflight for every requested channel before mutating GitHub so `--channel all` fails atomically.
    if inventory.PRODUCT in channels:
        _product_preflight(root, version, commit, signing_key, skip_ci_evidence=True, repository=repository)
    if inventory.ANDROID in channels:
        _android_preflight(root, version, commit, signing_key, skip_ci_evidence=True, repository=repository)

    run = resolve_release_run(commit, version, run_id=run_id, repository=repository)
    resolved_run_id = str(run["id"])

    if inventory.PRODUCT in channels:
        publish_remote_product(
            root,
            out,
            version,
            run_id=resolved_run_id,
            signing_key=signing_key,
            allow_missing=allow_missing,
            skip_ci_evidence=True,
            assume_yes=assume_yes,
            repository=repository,
        )
    if inventory.ANDROID in channels:
        publish_remote_android(
            root,
            out,
            version,
            run_id=resolved_run_id,
            signing_key=signing_key,
            allow_missing=allow_missing,
            skip_ci_evidence=True,
            assume_yes=assume_yes,
            remote=remote,
            repository=repository,
        )
