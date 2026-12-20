#!/usr/bin/env python3
"""检查发布版本一致性：workspace 成员与路径依赖版本必须等于根版本。"""

import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def main() -> int:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "([^"]+)"', text, re.MULTILINE)
    if match is None:
        print('根 Cargo.toml 里找不到 version = "..."', file=sys.stderr)
        return 1
    version = match.group(1)

    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            cwd=ROOT,
            text=True,
        )
    )
    problems: list[str] = []
    for package in metadata["packages"]:
        if package["name"] == "dmcl-lwjgl2-ime-fix":
            continue
        if package["version"] != version:
            problems.append(
                f"{package['name']} 的 version 是 {package['version']}，应为 {version}"
            )
        for dependency in package["dependencies"]:
            if (
                dependency.get("path")
                and dependency["name"].startswith("dmcl-")
                and dependency["name"] != "dmcl-lwjgl2-ime-fix"
            ):
                expected = "^" + version
                if dependency["req"] != expected:
                    problems.append(
                        f"{package['name']} 依赖 {dependency['name']} 的版本要求是 "
                        f"{dependency['req']}，应为 {expected}"
                    )
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    print(version)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
