"""`bento-release stage-ci`: verify and merge per-runner CI artifacts into a Draft Release staging folder.

Runs inside GitHub Actions (`release-build.yml`'s `stage-draft` job) after all matrix jobs finish:
verifies every per-runner `report.json` and `SHA256SUMS`, merges `v<version>/` product assets into
`<out>/v<version>/`, checks the full product inventory, and writes `<out>/metadata/` (the tiny
artifact a maintainer downloads locally to sign without pulling the ~2.3 GB release).
"""

from __future__ import annotations

import datetime as _dt
import json
import shutil
from pathlib import Path

from bento_release import changelog, inventory, signing
from bento_release.build import ReleaseError, Report, channel_dir, git, release_notes_document
from bento_release.runner import say


def stage_ci(
    root: Path,
    out: Path,
    version: str,
    sources: list[Path],
    *,
    allow_missing: set[str] | None = None,
) -> dict[str, object]:
    """Verifies and merges per-runner `dist/release/<version>` directories into `<out>/v<version>` + `<out>/metadata`."""
    if not sources:
        raise ReleaseError("stage-ci requires at least one source artifact directory")
    allow = allow_missing or set()
    product_target_ids = {target.id for target in inventory.targets(inventory.PRODUCT)}
    unknown_allow = allow - product_target_ids
    if unknown_allow:
        raise ReleaseError(f"unknown product target(s) for --allow-missing: {', '.join(sorted(unknown_allow))}")

    commit = git(root, "rev-parse", "HEAD")
    product_tag = inventory.tag_for(inventory.PRODUCT, version)
    android_tag = inventory.tag_for(inventory.ANDROID, version)
    changelog_text = changelog.read(root)
    problems = changelog.validate(changelog_text)
    if problems:
        raise ReleaseError("CHANGELOG.md: " + "; ".join(problems))
    notes_body, _ = changelog.release_notes(changelog_text, version, allow_unreleased=False)

    staged_assets = out / product_tag
    metadata_dir = out / "metadata"
    reports_dir = metadata_dir / "reports"
    notes_dir = metadata_dir / "notes"
    shutil.rmtree(staged_assets, ignore_errors=True)
    shutil.rmtree(metadata_dir, ignore_errors=True)
    staged_assets.mkdir(parents=True, exist_ok=True)
    reports_dir.mkdir(parents=True, exist_ok=True)
    notes_dir.mkdir(parents=True, exist_ok=True)

    seen_hashes: dict[str, str] = {}
    seen_sizes: dict[str, int] = {}
    source_summaries: list[dict[str, object]] = []
    used_report_names: set[str] = set()

    for index, source in enumerate(sources):
        if not source.is_dir():
            raise ReleaseError(f"source artifact directory not found: {source}")
        report_path = source / "report.json"
        if not report_path.is_file():
            raise ReleaseError(f"{source} is not a bento-release output folder (no report.json)")
        report = Report.load(report_path)
        if report.version != version:
            raise ReleaseError(f"{source} is version {report.version}, not {version}")
        if report.mode != "release":
            raise ReleaseError(f"{source} is a {report.mode} build; refusing to stage non-release artifacts")
        if report.commit != commit:
            raise ReleaseError(f"{source} was built from {report.commit[:10]}, HEAD is {commit[:10]}")
        if report.dirty:
            raise ReleaseError(f"{source} was built from a dirty working tree")
        if not report.components:
            raise ReleaseError(f"{source} has no built components in report.json")
        failed = [name for name, info in report.components.items() if info.get("status") != "built"]
        if failed:
            raise ReleaseError(f"{source} has failed components: {', '.join(failed)}")

        origin = channel_dir(source, inventory.PRODUCT, version)
        if not origin.is_dir():
            raise ReleaseError(f"{source} has no {product_tag}/ directory")
        sum_problems = signing.check_sums(origin)
        if sum_problems:
            raise ReleaseError(f"{origin}: checksum verification failed: {'; '.join(sum_problems)}")
        sums = signing.parse_sums((origin / signing.SUMS).read_text(encoding="utf-8"))

        for path in signing.asset_files(origin):
            owner = inventory.classify(path.name, version)
            if owner is None or owner.channel != inventory.PRODUCT:
                raise ReleaseError(f"{path.name} is not part of a {product_tag} release")
            digest = sums[path.name]
            size = path.stat().st_size
            if path.name in seen_hashes:
                if seen_hashes[path.name] != digest:
                    raise ReleaseError(f"{path.name} differs across runners (conflict in {source.name})")
                continue
            destination = staged_assets / path.name
            shutil.copy2(path, destination)
            destination.chmod(0o644)
            seen_hashes[path.name] = digest
            seen_sizes[path.name] = size

        base = source.name or f"source-{index}"
        report_name = f"{base}.json"
        if report_name in used_report_names:
            report_name = f"{base}-{index}.json"
        used_report_names.add(report_name)
        report_dest = reports_dir / report_name
        shutil.copy2(report_path, report_dest)
        report_dest.chmod(0o644)
        source_summaries.append(
            {
                "name": source.name,
                "host": report.host,
                "components": sorted(report.components),
                "report": f"reports/{report_name}",
            }
        )

    names = {path.name for path in staged_assets.iterdir() if path.is_file()}
    unknown = sorted(
        name for name in names if name not in signing.EXCLUDED and inventory.classify(name, version) is None
    )
    if unknown:
        raise ReleaseError(f"{product_tag}: files outside the inventory: {', '.join(unknown)}")
    missing = {
        target_id: patterns
        for target_id, patterns in inventory.missing(names, inventory.PRODUCT, version).items()
        if target_id not in allow
    }
    if missing:
        details = "; ".join(f"{tid} ({', '.join(pats)})" for tid, pats in sorted(missing.items()))
        raise ReleaseError(f"{product_tag}: missing product targets: {details}")

    staged_sums_path = metadata_dir / "SHA256SUMS-staged"
    staged_sums_path.write_text(
        "".join(f"{seen_hashes[name]}  {name}\n" for name in sorted(seen_hashes)),
        encoding="utf-8",
    )
    staged_sums_path.chmod(0o644)

    copied_sums: list[str] = []
    copied_manifests: list[str] = []
    for path in sorted(staged_assets.iterdir()):
        if not path.is_file():
            continue
        if path.name.startswith("SHA256SUMS-"):
            target_path = metadata_dir / path.name
            shutil.copy2(path, target_path)
            target_path.chmod(0o644)
            copied_sums.append(path.name)
        elif inventory.UPDATE_MANIFEST.match(path.name):
            target_path = metadata_dir / path.name
            shutil.copy2(path, target_path)
            target_path.chmod(0o644)
            copied_manifests.append(path.name)

    product_notes = notes_dir / f"{product_tag}.md"
    android_notes = notes_dir / f"{android_tag}.md"
    product_notes.write_text(release_notes_document(notes_body, product_tag, inventory.PRODUCT), encoding="utf-8")
    android_notes.write_text(release_notes_document(notes_body, android_tag, inventory.ANDROID), encoding="utf-8")
    product_notes.chmod(0o644)
    android_notes.chmod(0o644)

    manifest: dict[str, object] = {
        "schema_version": 1,
        "version": version,
        "tag": product_tag,
        "android_tag": android_tag,
        "mode": "release",
        "commit": commit,
        "created": _dt.datetime.now(_dt.UTC).replace(microsecond=0).isoformat(),
        "assets": [
            {"name": name, "size": seen_sizes[name], "sha256": seen_hashes[name]} for name in sorted(seen_hashes)
        ],
        "platform_checksums": copied_sums,
        "update_manifests": copied_manifests,
        "notes": [f"notes/{product_tag}.md", f"notes/{android_tag}.md"],
        "sources": source_summaries,
    }
    manifest_path = metadata_dir / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    manifest_path.chmod(0o644)

    say(f"staged {len(seen_hashes)} product assets from {len(sources)} runner folders -> {staged_assets}")
    return manifest
