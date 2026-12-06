#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Noyalib
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Serve the manual's raw evidence archives from GitHub, not the docs host.

mdBook copies docs/evidence/*.tar.gz into the rendered manual. They are
raw campaign archives (one is about 30 MB), not documentation, and
Workers static assets refuse any file over 25 MiB. This removes them
from the built site and points every link to one at the same file in
the repository on GitHub.

Usage: docs-externalize-evidence.py <manual dir>
"""

import posixpath
import re
import sys
from pathlib import Path

REPO_RAW = "https://github.com/sebastienrousseau/noyalib/raw/main/docs/evidence/"
HREF = re.compile(r'href="([^"#?]+\.tar\.gz)"')


def rewrite(text: str, rel_dir: str, archives: set[str]) -> tuple[str, int]:
    """Point links that resolve to manual/evidence/<archive> at GitHub."""
    count = 0

    def swap(match: re.Match) -> str:
        nonlocal count
        target = posixpath.normpath(posixpath.join(rel_dir, match.group(1)))
        head, name = posixpath.split(target)
        if head != "evidence" or name not in archives:
            return match.group(0)
        count += 1
        return f'href="{REPO_RAW}{name}"'

    return HREF.sub(swap, text), count


def externalize(manual: Path) -> int:
    evidence = manual / "evidence"
    archives = (
        {p.name for p in evidence.glob("*.tar.gz")} if evidence.is_dir() else set()
    )
    rewritten = 0
    for page in manual.rglob("*.html"):
        rel_dir = posixpath.dirname(page.relative_to(manual).as_posix())
        text = page.read_text(encoding="utf-8")
        new, count = rewrite(text, rel_dir, archives)
        if count:
            page.write_text(new, encoding="utf-8")
            rewritten += count
    for name in archives:
        (evidence / name).unlink()
    print(
        f"evidence: {len(archives)} archives moved to GitHub, {rewritten} links rewritten"
    )
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_dir():
        sys.exit("usage: docs-externalize-evidence.py <manual dir>")
    sys.exit(externalize(Path(sys.argv[1])))
