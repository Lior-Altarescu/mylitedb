"""Check the npm landing page and the exact guide routes produced by Jekyll."""
from html.parser import HTMLParser
import json
from pathlib import Path
import re
import sys

BASE = "https://lior-altarescu.github.io/mylitedb/"


class Anchors(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()

    def handle_starttag(self, tag, attrs):
        self.ids.add(dict(attrs).get("id"))


def check(site):
    if json.loads(Path("package.json").read_text())["homepage"] != BASE:
        raise SystemExit("npm homepage must point to GitHub Pages")
    links = set(re.findall(r"\]\(([^)]+)\)", Path("README.md").read_text()))
    if BASE not in links:
        raise SystemExit("Missing documentation homepage in README")
    for url in sorted(links):
        path, _, anchor = url.partition("#")
        if path.endswith(".md"):
            raise SystemExit(f"Link to the published guide instead of {url}")
        if not path.startswith(BASE):
            continue
        target = site / (path[len(BASE):] or "index.html")
        if target.is_dir():
            target = target / "index.html"
        page = Anchors()
        page.feed(target.read_text())
        if not target.stat().st_size or (anchor and anchor not in page.ids):
            raise SystemExit(f"Missing documentation target {url}")
        print(f"Verified {url}")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
