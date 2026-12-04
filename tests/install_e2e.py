#!/usr/bin/env python3
"""Black-box file-install acceptance for the standalone Argo CD Zed adapter.

Supports both online public GitHub Release verification and --assets-dir
candidate verification. Does not start Zed or claim GUI/LSP acceptance.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import traceback
import urllib.request
import zipfile


ROOT = Path(__file__).resolve().parents[1]
EXTENSION = tomllib.loads((ROOT / "extension.toml").read_text())
ID = EXTENSION["id"]
VERSION = EXTENSION["version"]
REPO = EXTENSION["repository"].removeprefix("https://github.com/")
NATIVE_REPO = "lazysnail1024/argocd-lsp"
ARCHIVE = f"{REPO.split('/')[-1]}-{VERSION}.zip"
NATIVE_VERSION = (ROOT / "native-server-version").read_text().strip()
EXPECTED_SOURCE = None
DOWNLOADS = []
REPORT_PATH = None
CASES = []


def api(path, repo=REPO):
    headers = {"User-Agent": "zed-install-e2e", "Accept": "application/vnd.github+json"}
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = "Bearer " + token
    request = urllib.request.Request("https://api.github.com/repos/" + repo + path, headers=headers)
    with urllib.request.urlopen(request, timeout=60) as response:
        return json.load(response)


IS_WINDOWS = sys.platform == "win32"
SCRIPT = ROOT / ("install.ps1" if IS_WINDOWS else "install.sh")


def download(version, output):
    output.mkdir(parents=True)
    name = f"{REPO.split('/')[-1]}-{version}.zip"
    tag = f"v{version}"
    base = f"https://github.com/{REPO}/releases/download/{tag}"
    release = api("/releases/tags/" + tag)
    assert release["tag_name"] == tag and release["draft"] is False and release["published_at"], (
        "Wrong or unpublished adapter release"
    )
    selected = {}
    for asset in ("SHA256SUMS", name):
        matches = [item for item in release["assets"] if item["name"] == asset]
        assert len(matches) == 1 and matches[0]["state"] == "uploaded", (
            "Missing or duplicated release asset"
        )
        selected[asset] = matches[0]
        request = urllib.request.Request(f"{base}/{asset}", headers={"User-Agent": "zed-install-e2e"})
        with urllib.request.urlopen(request, timeout=120) as response:
            (output / asset).write_bytes(response.read())
        if REPORT_PATH:
            retained = REPORT_PATH / "downloads" / version
            retained.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(output / asset, retained / asset)
        DOWNLOADS.append({
            "releaseID": release["id"],
            "tag": release["tag_name"],
            "assetID": selected[asset]["id"],
            "url": f"{base}/{asset}",
            "sha256": hashlib.sha256((output / asset).read_bytes()).hexdigest(),
        })
    digest = hashlib.sha256((output / name).read_bytes()).hexdigest()
    lines = (output / "SHA256SUMS").read_text().splitlines()
    assert lines.count(f"{digest}  {name}") == 1, f"Published SHA256SUMS mismatch: {name}"
    return name


def find_older_release(current_version):
    releases = api("/releases?per_page=30")
    for release in releases:
        tag = release.get("tag_name", "")
        if (release.get("draft") is False and release.get("published_at")
                and tag.startswith("v") and tag != "v" + current_version):
            version = tag.removeprefix("v")
            expected_archive = f"{REPO.split('/')[-1]}-{version}.zip"
            asset_names = {item.get("name") for item in release.get("assets", []) if item.get("state") == "uploaded"}
            if {"SHA256SUMS", expected_archive}.issubset(asset_names):
                return version
    return None


def snapshot(folder):
    if not folder.exists():
        return None
    return {str(p.relative_to(folder)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in folder.rglob("*") if p.is_file()}


def check_identity(folder, version):
    manifest = json.loads((folder / "MANIFEST.json").read_text())
    assert manifest["extensionId"] == ID and manifest["version"] == version
    assert (folder / "extension.wasm").stat().st_size > 1000
    assert (folder / "extension.toml").is_file()
    if version == VERSION:
        assert manifest["sourceCommit"] == EXPECTED_SOURCE, (
            "Installed adapter source differs from expected commit"
        )
        assert manifest["nativeServerVersion"] == NATIVE_VERSION, (
            "Installed adapter native pin differs"
        )
    for name, digest in manifest["files"].items():
        path = folder / name
        assert path.is_file() and hashlib.sha256(path.read_bytes()).hexdigest() == digest, (
            "Installed payload differs: " + name
        )


def check_installer_defaults():
    shell_defaults = re.findall(r"(?m)^version=([^\r\n]+)$", (ROOT / "install.sh").read_text())
    powershell_defaults = re.findall(
        r"(?m)^\s*\[string\]\$Version\s*=\s*'([^']+)',\s*$",
        (ROOT / "install.ps1").read_text(),
    )
    assert shell_defaults == [VERSION], "Shell installer default differs from source adapter version"
    assert powershell_defaults == [VERSION], "PowerShell installer default differs from source adapter version"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--report", type=Path)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--assets-dir", type=Path,
                        help="Verify a local candidate package directory instead of downloading a published GitHub Release")
    args = parser.parse_args()
    global EXPECTED_SOURCE, REPORT_PATH, CASES
    REPORT_PATH = args.report
    if REPORT_PATH:
        REPORT_PATH.mkdir(parents=True, exist_ok=True)
        (REPORT_PATH / "report.json").write_text(json.dumps({
            "passed": False, "status": "running", "command": sys.argv,
            "sourceCommit": args.source_commit,
        }) + "\n")
    EXPECTED_SOURCE = args.source_commit
    assert len(EXPECTED_SOURCE) == 40 and all(c in "0123456789abcdef" for c in EXPECTED_SOURCE)
    check_installer_defaults()

    native_release_id = None
    if args.assets_dir is None:
        native = api("/releases/tags/v" + NATIVE_VERSION, repo=NATIVE_REPO)
        assert native["tag_name"] == "v" + NATIVE_VERSION and native["draft"] is False and native["published_at"]
        required = {"SHA256SUMS"} | {
            "argocd-ls-" + NATIVE_VERSION + "-" + platform + (".exe" if platform.startswith("windows") else "")
            for platform in ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64", "windows-amd64"]
        }
        for name in required:
            matches = [asset for asset in native["assets"] if asset["name"] == name]
            assert len(matches) == 1 and matches[0]["state"] == "uploaded" and matches[0]["size"] > 0, (
                "Missing native platform asset: " + name
            )
        native_release_id = native["id"]

    cases = CASES
    with tempfile.TemporaryDirectory(prefix="zed-alpha-file-install-") as temporary:
        root = Path(temporary)
        home = root / "User Home With Spaces"
        home.mkdir()
        env = os.environ.copy()
        env["HOME"] = str(home)
        env["XDG_DATA_HOME"] = str(root / "XDG Data With Spaces")
        env["LOCALAPPDATA"] = str(root / "Local App Data With Spaces")
        installed = ((Path(env["LOCALAPPDATA"]) / "Zed/extensions/installed") if IS_WINDOWS
                     else ((home / "Library/Application Support/Zed/extensions/installed")
                           if sys.platform == "darwin" else
                           (Path(env["XDG_DATA_HOME"]) / "zed/extensions/installed")))
        target = installed / ID
        state_dir = installed.parent / ".alpha-installer"
        previous = state_dir / f"{ID}.previous"

        def run(label, *options, expected_success=True, script=SCRIPT, process_env=env,
                windows_host="powershell.exe"):
            if IS_WINDOWS:
                command = [windows_host, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                           "-File", str(script), *options]
            else:
                command = ["sh", str(script), *options]
            result = subprocess.run(command, env=process_env, capture_output=True, text=True,
                                    timeout=240)
            successful = result.returncode == 0
            cases.append({
                "case": label, "exitCode": result.returncode,
                "expectedSuccess": expected_success,
                "command": command, "passed": successful == expected_success,
                "output": (result.stdout + result.stderr)[-800:],
            })
            if args.report:
                args.report.mkdir(parents=True, exist_ok=True)
                (args.report / (label + ".stdout")).write_text(result.stdout)
                (args.report / (label + ".stderr")).write_text(result.stderr)
                (args.report / "report.json").write_text(json.dumps(
                    {"repository": REPO, "platform": sys.platform, "cases": cases},
                    indent=2) + "\n")
            assert successful == expected_success, f"{label}: {result.stdout}\n{result.stderr}"
            assert not list(state_dir.glob(f".{ID}.install.*")), f"{label}: staging was not cleaned"
            assert sorted(p.name for p in installed.iterdir()) == [ID], (
                f"{label}: backup or staging leaked into Zed's installed directory"
            )
            return result

        def opts(assets_path):
            return (["-AssetsDir", str(assets_path)] if IS_WINDOWS else
                    ["--assets-dir", str(assets_path)])

        def rollback():
            return ("-Rollback",) if IS_WINDOWS else ("--rollback",)

        assets = root / "actual release assets"
        if args.assets_dir is not None:
            candidate_dir = args.assets_dir.resolve()
            assets.mkdir(parents=True)
            for asset_name in ("SHA256SUMS", ARCHIVE):
                shutil.copyfile(candidate_dir / asset_name, assets / asset_name)
            run("initial-offline-install", *opts(assets))
        else:
            # Exercise the actual online download path (shell curl / Windows Invoke-WebRequest).
            run("online-real-release")
            download(VERSION, assets)

        check_identity(target, VERSION)
        original = snapshot(target)
        assert original and previous.exists() is False
        original_timestamp = (target / "extension.wasm").stat().st_mtime_ns
        run("no-backup-rollback-refused", *rollback(), expected_success=False)
        assert snapshot(target) == original

        result = run("idempotent-reinstall", *opts(assets))
        assert "Already installed" in result.stdout, (
            f"Idempotence was not detected: {result.stdout!r} {result.stderr!r}; "
            f"same tree: {snapshot(target) == original}; backup: {previous.exists()}"
        )
        assert snapshot(target) == original and not previous.exists()
        assert (target / "extension.wasm").stat().st_mtime_ns == original_timestamp

        older_version = find_older_release(VERSION) if args.assets_dir is None else None
        if older_version is not None:
            older_assets = root / "older real release assets"
            download(older_version, older_assets)
            options = (["-Version", older_version] if IS_WINDOWS else
                       ["--version", older_version])
            run("install-real-older-release", *options, *opts(older_assets))
            check_identity(target, older_version)
        else:
            (target / "old-adapter-marker.txt").write_text("previous install\n")
        old = snapshot(target)
        run("upgrade-and-retain-backup", *opts(assets))
        assert snapshot(target) == original and snapshot(previous) == old
        run("explicit-rollback", *rollback())
        assert snapshot(target) == old and snapshot(previous) == original
        run("rollback-is-reversible", *rollback())
        assert snapshot(target) == original and snapshot(previous) == old

        def unchanged():
            assert snapshot(target) == original and snapshot(previous) == old

        bad_hash = root / "bad checksum"
        shutil.copytree(assets, bad_hash)
        sums = bad_hash / "SHA256SUMS"
        sums.write_text(sums.read_text().replace(
            hashlib.sha256((assets / ARCHIVE).read_bytes()).hexdigest(), "0" * 64))
        run("reject-mismatched-checksum", *opts(bad_hash), expected_success=False)
        unchanged()

        bad_zip = root / "corrupt downloaded archive"
        shutil.copytree(assets, bad_zip)
        with (bad_zip / ARCHIVE).open("ab") as stream:
            stream.write(b"corrupt!")
        run("reject-corrupt-download", *opts(bad_zip), expected_success=False)
        unchanged()

        bad_payload = root / "invalid zip with matching checksum"
        shutil.copytree(assets, bad_payload)
        (bad_payload / ARCHIVE).write_bytes(b"invalid zip")
        checksum = hashlib.sha256((bad_payload / ARCHIVE).read_bytes()).hexdigest()
        (bad_payload / "SHA256SUMS").write_text(f"{checksum}  {ARCHIVE}\n")
        run("reject-invalid-zip-even-when-hash-matches", *opts(bad_payload),
            expected_success=False)
        unchanged()

        bad_identity = root / "wrong identity with matching checksum"
        shutil.copytree(assets, bad_identity)
        archive = bad_identity / ARCHIVE
        replacement = root / "wrong-identity.zip"
        with zipfile.ZipFile(archive) as source, zipfile.ZipFile(replacement, "w") as output:
            for member in source.infolist():
                data = source.read(member)
                if member.filename == f"{ID}/MANIFEST.json":
                    data = data.replace(f'"extensionId": "{ID}"'.encode(),
                                        b'"extensionId": "wrong-lsp"')
                output.writestr(member, data)
        shutil.move(replacement, archive)
        checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
        (bad_identity / "SHA256SUMS").write_text(f"{checksum}  {ARCHIVE}\n")
        run("reject-wrong-adapter-identity", *opts(bad_identity), expected_success=False)
        unchanged()

        # Fault-inject the activation move *after* the active and previous trees
        # have been rotated. Verify full recovery, including the older backup.
        injected = root / SCRIPT.name
        contents = SCRIPT.read_text()
        if IS_WINDOWS:
            anchor = ("    Move-Item -LiteralPath $staged -Destination $target\n"
                      "    $activated = $true")
            mutation = '    throw "injected activation failure"\n    $activated = $true'
        else:
            anchor = 'mv "$staged" "$target"\nactivated=true'
            mutation = 'false # injected activation failure\nactivated=true'
        assert contents.count(anchor) == 1, "Activation fault injection lost its target"
        injected.write_text(contents.replace(anchor, mutation))
        # Make the current tree different so the activation path is reached.
        (target / "need-replacement.txt").write_text("mutated\n")
        before_failure = snapshot(target)
        run("recover-after-activation-failure", *opts(assets), expected_success=False,
            script=injected)
        assert snapshot(target) == before_failure and snapshot(previous) == old
        run("repair-after-failure", *opts(assets))
        assert snapshot(target) == original and snapshot(previous) == before_failure

        # A hard interruption may leave only the last backup. The next invocation
        # restores it before proceeding with the requested installation.
        shutil.move(target, root / "active-before-interruption")
        run("recover-missing-active-directory", *opts(assets))
        assert snapshot(target) == original and snapshot(previous) == before_failure
        if IS_WINDOWS:
            run("powershell-7-compatibility", *opts(assets), windows_host="pwsh")

        # Check Linux's HOME fallback separately from XDG_DATA_HOME.
        if sys.platform == "linux":
            fallback = env.copy()
            fallback.pop("XDG_DATA_HOME")
            run("linux-home-default", *opts(assets), process_env=fallback)
            check_identity(home / ".local/share/zed/extensions/installed" / ID, VERSION)

    mode = "candidate-assets" if args.assets_dir is not None else "published-release"
    report = {
        "repository": REPO,
        "nativeRepository": NATIVE_REPO,
        "mode": mode,
        "version": VERSION,
        "platform": sys.platform,
        "installerDefaultsMatchSource": True,
        "scope": "filesystem-only; Zed GUI not launched",
        "cases": cases,
        "passed": True,
        "sourceCommit": EXPECTED_SOURCE,
        "nativeVersion": NATIVE_VERSION,
        "nativeReleaseID": native_release_id,
        "downloads": DOWNLOADS,
    }
    if args.report:
        args.report.mkdir(parents=True, exist_ok=True)
        (args.report / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"PASS {REPO} ({mode}): {len(cases)} isolated filesystem acceptance cases on {sys.platform}")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        if REPORT_PATH:
            REPORT_PATH.mkdir(parents=True, exist_ok=True)
            (REPORT_PATH / "failure.stderr").write_text(traceback.format_exc())
            (REPORT_PATH / "report.json").write_text(json.dumps({
                "passed": False, "status": "failed",
                "scope": "filesystem-only; Zed GUI not launched",
                "command": sys.argv, "repository": REPO, "version": VERSION,
                "sourceCommit": EXPECTED_SOURCE, "nativeVersion": NATIVE_VERSION,
                "downloads": DOWNLOADS, "cases": CASES, "error": repr(error),
            }, indent=2) + "\n")
        raise
