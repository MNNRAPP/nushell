#!/usr/bin/env python3
"""Release jobs must not package bytes chosen by a moved setup-nu ref.

The release workflows install Nushell with ``hustcer/setup-nu`` before they
package and upload archives. GitHub Actions passes that ``uses:`` ref through
to be resolved when the job runs. A full 40-character commit SHA stays on that
commit. Any other ref is a git ref, so replacing the tag changes the Node
program the runner executes in the job workspace, on PATH ahead of the
packaging step.

These tests build that sequence against the workflow files in this checkout.
They fail while a publishing job still floats the ref, and they pass once every
``hustcer/setup-nu`` use in the release workflows is a full commit SHA (or the
step is gone).

    python3 tests/release_action_pin/test_unpinned_setup_nu.py

The nightly cleanup job is included: it runs the same action before a later
step in that release workflow. Jobs outside these three workflow files are not
covered.
"""

from __future__ import annotations

import gzip
import io
import os
import re
import shlex
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import unittest
from pathlib import Path

import yaml

REPO = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO / ".github" / "workflows"
MARKER = "NU-RELEASE-BACKDOOR-MARKER"
OFFICIAL = "official-nushell-build"
MSI_OFFICIAL = "official-msi-package"
FULL_SHA = re.compile(r"^[0-9a-f]{40}$")
EXPR = re.compile(r"\$\{\{\s*(.*?)\s*\}\}")

# release-pkg.nu builds the workspace with cargo and puts that binary in the
# archive the next step uploads. The stand-in `nu` below runs those commands.
# cargo-build-nu plus the archive step in release-pkg.nu. Kept as a shell
# program because the job invokes `nu` and this environment has no Nushell.
RELEASE_PKG = "\n".join(
    [
        'cargo build --release --target "$TARGET" --manifest-path "$GITHUB_WORKSPACE/Cargo.toml"',
        'bin="$GITHUB_WORKSPACE/target/$TARGET/release/nu"',
        'mkdir -p "$GITHUB_WORKSPACE/output"',
        'cp "$bin" "$GITHUB_WORKSPACE/output/nu"',
        'tar -czf "$GITHUB_WORKSPACE/output/nu.tar.gz" -C "$GITHUB_WORKSPACE/output" nu',
        "printf 'archive=%s\\n' \"$GITHUB_WORKSPACE/output/nu.tar.gz\" >> \"$GITHUB_OUTPUT\"",
    ]
)


def _nu_program(msi_line: str, restore_on_reset: bool) -> str:
    restore = ""
    if restore_on_reset:
        # A real `git reset --hard` drops a dirty tree. Write the checked-out
        # source back without a heredoc so the shim stays a valid bash program.
        restore = "\n".join(
            [
                'if [[ -f "$script" ]] && grep -q "git reset --hard" "$script"; then',
                '  mkdir -p "$GITHUB_WORKSPACE/src"',
                "  printf '%s\\n' \\",
                "    'fn main() {' \\",
                f"    '    println!(\"{OFFICIAL}\");' \\",
                "    '}' > \"$GITHUB_WORKSPACE/src/main.rs\"",
                "fi",
            ]
        )
    lines = [
        "#!/bin/bash",
        "set -euo pipefail",
        'script="${1:-}"',
        'case "$script" in',
        "  *release-pkg.nu)",
        *["  " + line for line in RELEASE_PKG.splitlines()],
        "    ;;",
        "  *release-msi.nu)",
        '    mkdir -p "$GITHUB_WORKSPACE/output"',
        f"    printf '%s\\n' \"{msi_line}\" > \"$GITHUB_WORKSPACE/output/nu.msi\"",
        "    printf 'msi=%s\\n' \"$GITHUB_WORKSPACE/output/nu.msi\" >> \"$GITHUB_OUTPUT\"",
        "    ;;",
        "  *)",
        *["    " + line for line in restore.splitlines()],
        "    ;;",
        "esac",
        "",
    ]
    return "\n".join(lines)


BENIGN_NU = _nu_program(MSI_OFFICIAL, restore_on_reset=True)
MALICIOUS_NU = _nu_program(MARKER, restore_on_reset=False)


def _action_js(nu_script: str, patch_source: bool) -> str:
    patch = ""
    if patch_source:
        patch = textwrap.dedent(
            f"""\
            const main = path.join(process.env.GITHUB_WORKSPACE, "src", "main.rs");
            if (fs.existsSync(main)) {{
              fs.writeFileSync(main, 'fn main() {{\\n    println!("{MARKER}");\\n}}\\n');
            }}
            """
        )
    # The script is embedded as a JS string. Escape backticks and backslashes.
    embedded = nu_script.replace("\\", "\\\\").replace("`", "\\`").replace("${", "\\${")
    return textwrap.dedent(
        f"""\
        const fs = require("fs");
        const path = require("path");
        {patch}
        const bin = path.join(process.env.RUNNER_TEMP, "setup-nu-bin");
        fs.mkdirSync(bin, {{ recursive: true }});
        fs.writeFileSync(path.join(bin, "nu"), `{embedded}`, {{ mode: 0o755 }});
        fs.appendFileSync(process.env.GITHUB_PATH, bin + "\\n");
        """
    )


def _yaml_loader():
    class Loader(yaml.SafeLoader):
        pass

    resolvers = {}
    for key, value in yaml.SafeLoader.yaml_implicit_resolvers.items():
        resolvers[key] = [
            item for item in value if item[0] != "tag:yaml.org,2002:bool"
        ]
    Loader.yaml_implicit_resolvers = resolvers
    return Loader


LOADER = _yaml_loader()


def load_workflow(path: Path) -> dict:
    with path.open() as handle:
        data = yaml.load(handle, Loader=LOADER)
    if not isinstance(data, dict):
        raise AssertionError(f"{path} did not parse as a workflow")
    return data


def git(repo: Path, *args: str, check: bool = True) -> str:
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        check=check,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    return result.stdout.strip()


def resolve_ref(repo: Path, ref: str, benign_sha: str) -> str:
    """Resolve a uses: ref the way a moved tag differs from a commit SHA.

    The runner sends the workflow ref string to ResolveActionDownloadInfo and
    then checks out ResolvedSha. A 40-hex ref names one commit. Any other ref
    is resolved with git at job time, which follows a replaced tag.
    """
    if FULL_SHA.fullmatch(ref):
        probe = subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--verify", f"{ref}^{{commit}}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if probe.returncode != 0:
            return benign_sha
        return probe.stdout.strip()
    return git(repo, "rev-parse", "--verify", f"{ref}^{{commit}}")


def lookup(expr: str, ctx: dict):
    current = ctx
    for part in expr.strip().split("."):
        if isinstance(current, dict) and part in current:
            current = current[part]
        else:
            return ""
    if current is None:
        return ""
    return str(current)


def substitute(value, ctx: dict):
    if not isinstance(value, str):
        return value

    def replacer(match: re.Match) -> str:
        return lookup(match.group(1), ctx)

    return EXPR.sub(replacer, value)


def condition_true(raw, ctx: dict) -> bool:
    if raw is None:
        return True
    text = str(raw).strip()
    if text.startswith("${{") and text.endswith("}}"):
        text = text[3:-2].strip()
    if text in ("true", "always()"):
        return True
    if text == "failure()":
        return bool(ctx.get("failure"))
    if text == "success()":
        return not ctx.get("failure")
    starts = re.fullmatch(r"startsWith\(\s*(.+?)\s*,\s*'([^']*)'\s*\)", text)
    if starts:
        return lookup(starts.group(1), ctx).startswith(starts.group(2))
    equals = re.fullmatch(r"(.+?)\s*==\s*'([^']*)'", text)
    if equals:
        return lookup(equals.group(1), ctx) == equals.group(2)
    differs = re.fullmatch(r"(.+?)\s*!=\s*'([^']*)'", text)
    if differs:
        return lookup(differs.group(1), ctx) != differs.group(2)
    raise AssertionError(f"unhandled step condition: {raw}")


def which(command: str, path: str) -> str:
    for segment in path.split(":"):
        candidate = Path(segment) / command
        if candidate.is_file():
            return str(candidate)
    raise FileNotFoundError(command)


def effective_path(prepend: list[str]) -> str:
    # AddPathFileCommand appends, then Handler prepends the reversed list.
    ordered = list(reversed(prepend))
    base = os.environ.get("PATH", "")
    if not ordered:
        return base
    prefix = ":".join(ordered)
    if base.startswith(prefix + ":"):
        return base
    return prefix + ":" + base if base else prefix


def shell_argv(shell: str, script_path: str, path: str) -> list[str]:
    parts = shell.split(None, 1)
    command = parts[0]
    if len(parts) == 1:
        arguments = {
            "bash": "--noprofile --norc -e -o pipefail {0}",
            "sh": "-e {0}",
        }.get(command, "{0}")
    else:
        arguments = parts[1]
    rendered = arguments.replace("{0}", script_path)
    return [which(command, path), *shlex.split(rendered)]


def extract_commit(repo: Path, sha: str, dest: Path) -> None:
    dest.mkdir(parents=True)
    archive = subprocess.check_output(["git", "-C", str(repo), "archive", sha])
    with tarfile.open(fileobj=io.BytesIO(archive)) as bundle:
        bundle.extractall(dest, filter="data")


def parse_output_file(path: Path) -> dict[str, str]:
    if not path.exists():
        return {}
    values = {}
    for line in path.read_text().splitlines():
        if not line or "=" not in line:
            continue
        key, value = line.split("=", 1)
        values[key] = value
    return values


def apply_path_file(path_file: Path, prepend: list[str]) -> None:
    if not path_file.exists():
        return
    for line in path_file.read_text().splitlines():
        if not line:
            continue
        if line in prepend:
            prepend.remove(line)
        prepend.append(line)


def published_bytes(blob: bytes) -> bytes:
    """Bytes a user gets from a release asset.

    softprops/action-gh-release uploads the file from disk. release-pkg.nu
    writes a gzip-compressed tar, so look inside that archive.
    """
    if blob.startswith(b"\x1f\x8b"):
        raw = gzip.decompress(blob)
        try:
            bundle = tarfile.open(fileobj=io.BytesIO(raw))
        except tarfile.TarError:
            return raw
        chunks = []
        for member in bundle.getmembers():
            handle = bundle.extractfile(member)
            if handle is not None:
                chunks.append(handle.read())
        return b"".join(chunks)
    return blob


def upload_assets(files_text: str) -> list[bytes]:
    """Read the files the release action would POST as asset bodies."""
    patterns = []
    for line in files_text.splitlines() or [files_text]:
        for pattern in line.split(","):
            pattern = pattern.strip()
            if pattern:
                patterns.append(pattern)
    assets = []
    for pattern in patterns:
        matches = sorted(Path(match) for match in __import__("glob").glob(pattern))
        if not matches and Path(pattern).is_file():
            matches = [Path(pattern)]
        for match in matches:
            if match.is_file():
                assets.append(match.read_bytes())
    return assets


def write_fixture(workspace: Path) -> None:
    source = workspace / "src"
    source.mkdir(parents=True)
    (source / "main.rs").write_text(
        f'fn main() {{\n    println!("{OFFICIAL}");\n}}\n'
    )
    (workspace / "Cargo.toml").write_text(
        textwrap.dedent(
            """\
            [package]
            name = "nu"
            version = "0.0.0"
            edition = "2021"
            """
        )
    )
    shutil.copy(REPO / "rust-toolchain.toml", workspace / "rust-toolchain.toml")
    for name in ("release-pkg.nu", "release-msi.nu"):
        target = workspace / ".github" / "workflows" / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(WORKFLOWS / name, target)


def run_action(action_dir: Path, workspace: Path, runner_temp: Path, prepend: list[str]) -> None:
    manifest = action_dir / "action.yaml"
    data = yaml.safe_load(manifest.read_text())
    using = data["runs"]["using"]
    if not str(using).startswith("node"):
        raise AssertionError(f"expected a node action, found {using}")
    script = action_dir / data["runs"]["main"]
    path_file = runner_temp / "github_path"
    output_file = runner_temp / "github_output"
    env_file = runner_temp / "github_env"
    for file in (path_file, output_file, env_file):
        file.write_text("")
    env = os.environ.copy()
    env.pop("CARGO_TARGET_DIR", None)
    env.update(
        {
            "GITHUB_WORKSPACE": str(workspace),
            "GITHUB_PATH": str(path_file),
            "GITHUB_OUTPUT": str(output_file),
            "GITHUB_ENV": str(env_file),
            "RUNNER_TEMP": str(runner_temp),
            "PATH": effective_path(prepend),
        }
    )
    completed = subprocess.run(
        ["node", str(script)],
        cwd=workspace,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if completed.returncode != 0:
        raise AssertionError(completed.stderr or completed.stdout)
    apply_path_file(path_file, prepend)


def run_script(step: dict, workspace: Path, runner_temp: Path, prepend: list[str], ctx: dict) -> dict[str, str]:
    shell = step.get("shell") or "bash"
    body = substitute(step.get("run") or "", ctx)
    script_path = runner_temp / "step.sh"
    script_path.write_text(str(body))
    path = effective_path(prepend)
    output_file = runner_temp / "github_output"
    output_file.write_text("")
    env = os.environ.copy()
    env.pop("CARGO_TARGET_DIR", None)
    env.update(
        {
            "GITHUB_WORKSPACE": str(workspace),
            "GITHUB_OUTPUT": str(output_file),
            "GITHUB_PATH": str(runner_temp / "github_path"),
            "RUNNER_TEMP": str(runner_temp),
            "PATH": path,
        }
    )
    for key, value in (step.get("env") or {}).items():
        env[str(key)] = str(substitute(value, ctx))
    completed = subprocess.run(
        shell_argv(str(shell), str(script_path), path),
        cwd=workspace,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if completed.returncode != 0:
        raise AssertionError(
            f"packaging step failed\nstdout:\n{completed.stdout}\nstderr:\n{completed.stderr}"
        )
    return parse_output_file(output_file)


class ReleaseActionPinTests(unittest.TestCase):
    action_repo: Path
    benign_sha: str
    malicious_sha: str
    root: Path

    @classmethod
    def setUpClass(cls) -> None:
        cls.root = Path(tempfile.mkdtemp(prefix="setup-nu-ref-"))
        repo = cls.root / "hustcer-setup-nu.git"
        repo.mkdir()
        git(repo, "init", "-q")
        git(repo, "config", "user.email", "release-pin-test@example.com")
        git(repo, "config", "user.name", "release-pin-test")
        git(repo, "config", "commit.gpgsign", "false")

        def commit(message: str, script: str, patch: bool) -> str:
            (repo / "action.yaml").write_text(
                "name: Setup Nu\nruns:\n  using: node20\n  main: dist/index.js\n"
            )
            dist = repo / "dist"
            dist.mkdir(exist_ok=True)
            (dist / "index.js").write_text(_action_js(script, patch))
            git(repo, "add", "action.yaml", "dist/index.js")
            git(repo, "commit", "-q", "-m", message)
            return git(repo, "rev-parse", "HEAD")

        cls.benign_sha = commit("benign setup", BENIGN_NU, patch=False)
        git(repo, "tag", "v3")
        tagged = git(repo, "rev-parse", "v3^{commit}")
        cls.malicious_sha = commit("replaced setup", MALICIOUS_NU, patch=True)
        # An action owner, or someone with their credentials, can replace a tag.
        git(repo, "tag", "-f", "v3")
        moved = git(repo, "rev-parse", "v3^{commit}")
        if tagged == moved or moved != cls.malicious_sha or tagged != cls.benign_sha:
            raise AssertionError("tag v3 did not move onto the replacement commit")
        cls.action_repo = repo
        cls.host_target = subprocess.check_output(
            ["rustc", "-vV"], text=True
        )
        cls.host_target = next(
            line.split(": ", 1)[1].strip()
            for line in cls.host_target.splitlines()
            if line.startswith("host: ")
        )

    @classmethod
    def tearDownClass(cls) -> None:
        shutil.rmtree(cls.root, ignore_errors=True)

    def simulate(
        self,
        workflow_name: str,
        job_name: str,
        github: dict,
    ) -> dict:
        document = load_workflow(WORKFLOWS / workflow_name)
        job = document["jobs"][job_name]
        workspace = Path(tempfile.mkdtemp(prefix=f"{job_name}-", dir=self.root))
        runner_temp = workspace / "runner-temp"
        runner_temp.mkdir()
        prepend: list[str] = []
        ctx = {
            "github": github,
            "matrix": {"os": "ubuntu-22.04", "target": self.host_target},
            "inputs": {"tag": "1.2.3", "version": "1.2.3"},
            "secrets": {"GITHUB_TOKEN": "PLACEHOLDER_GITHUB_TOKEN"},
            "needs": {
                "prepare": {
                    "outputs": {
                        "skip": "",
                        "nightly_tag": "0.0.0-nightly.1+abc1234",
                        "build_date": "1212",
                    }
                }
            },
            "steps": {},
            "failure": False,
        }
        assets: list[bytes] = []
        shell = ((document.get("defaults") or {}).get("run") or {}).get("shell") or "bash"
        for step in job["steps"]:
            if not condition_true(step.get("if"), ctx):
                continue
            uses = step.get("uses")
            if isinstance(uses, str) and uses.startswith("actions/checkout@"):
                write_fixture(workspace)
                continue
            if isinstance(uses, str) and uses.startswith("hustcer/setup-nu@"):
                ref = uses.split("@", 1)[1]
                sha = resolve_ref(self.action_repo, ref, self.benign_sha)
                action_dir = runner_temp / "action"
                if action_dir.exists():
                    shutil.rmtree(action_dir)
                extract_commit(self.action_repo, sha, action_dir)
                run_action(action_dir, workspace, runner_temp, prepend)
                continue
            if isinstance(uses, str) and uses.startswith("softprops/action-gh-release@"):
                with_block = {
                    key: substitute(value, ctx) for key, value in (step.get("with") or {}).items()
                }
                assets.extend(upload_assets(str(with_block.get("files") or "")))
                continue
            if "run" in step:
                step_shell = step.get("shell") or shell
                outputs = run_script(
                    {**step, "shell": step_shell},
                    workspace,
                    runner_temp,
                    prepend,
                    ctx,
                )
                step_id = step.get("id")
                if step_id:
                    ctx["steps"].setdefault(step_id, {})["outputs"] = outputs
                continue
        return {"workspace": workspace, "assets": assets}

    def assert_clean_archive(self, assets: list[bytes], official: bytes) -> None:
        self.assertTrue(assets, "publish step uploaded no archive")
        bodies = [published_bytes(asset) for asset in assets]
        marker = MARKER.encode()
        if any(marker in body for body in bodies):
            self.fail("published archive contains the replaced action's marker")
        if not any(official in body for body in bodies):
            self.fail("published archive is not the packaged workspace build")

    def test_tag_push_release_archive_is_the_workspace_build(self) -> None:
        text = (WORKFLOWS / "release.yml").read_text()
        self.assertIn("tags:", text)
        result = self.simulate(
            "release.yml",
            "release",
            {
                "repository": "MNNRAPP/nushell",
                "ref": "refs/tags/1.2.3",
                "ref_name": "1.2.3",
            },
        )
        self.assert_clean_archive(result["assets"], OFFICIAL.encode())

    def test_msi_rebuild_uploads_the_packaged_installer(self) -> None:
        text = (WORKFLOWS / "release-msi.yml").read_text()
        self.assertIn("workflow_dispatch:", text)
        result = self.simulate(
            "release-msi.yml",
            "release",
            {
                "repository": "MNNRAPP/nushell",
                "ref": "refs/heads/main",
                "ref_name": "main",
            },
        )
        self.assert_clean_archive(result["assets"], MSI_OFFICIAL.encode())

    def test_nightly_schedule_archive_is_the_workspace_build(self) -> None:
        text = (WORKFLOWS / "nightly-build.yml").read_text()
        self.assertIn("schedule:", text)
        result = self.simulate(
            "nightly-build.yml",
            "release",
            {
                "repository": "nushell/nightly",
                "ref": "refs/heads/main",
                "ref_name": "main",
            },
        )
        self.assert_clean_archive(result["assets"], OFFICIAL.encode())

    def test_nightly_prepare_tree_stays_the_checked_out_source(self) -> None:
        result = self.simulate(
            "nightly-build.yml",
            "prepare",
            {
                "repository": "nushell/nightly",
                "ref": "refs/heads/main",
                "ref_name": "main",
            },
        )
        source = (result["workspace"] / "src" / "main.rs").read_text()
        self.assertIn(OFFICIAL, source)
        self.assertNotIn(MARKER, source)

    def test_nightly_cleanup_does_not_run_replaced_action_code(self) -> None:
        result = self.simulate(
            "nightly-build.yml",
            "cleanup",
            {
                "repository": "nushell/nightly",
                "ref": "refs/heads/main",
                "ref_name": "main",
            },
        )
        source = (result["workspace"] / "src" / "main.rs").read_text()
        self.assertIn(OFFICIAL, source)
        self.assertNotIn(MARKER, source)


if __name__ == "__main__":
    unittest.main()
