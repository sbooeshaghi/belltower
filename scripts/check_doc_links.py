"""Check repository-relative Markdown links, including moved documents."""
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote


def main():
    files = subprocess.check_output(["git", "ls-files", "-z", "*.md"]).decode().split("\0")
    missing = []
    count = 0
    for file in filter(None, files):
        source = Path(file)
        for line, text in enumerate(source.read_text(encoding="utf-8").splitlines(), 1):
            for url in re.findall(r"\]\(([^ )]+)", text):
                if re.match(r"(?:[a-zA-Z][\w+.-]*:|#|\$)", url):
                    continue
                path = Path(unquote(url.partition("#")[0]))
                count += 1
                if path.is_absolute() or not (source.parent / path).exists():
                    missing.append(f"{file}:{line}: {url}")
    if missing:
        raise SystemExit("Missing or machine-specific documentation links\n" + "\n".join(missing))
    print(f"Checked {count} local links")


if __name__ == "__main__":
    main()
