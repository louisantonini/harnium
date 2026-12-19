"""Enumerate the CLI syntax advertised by the installed Claude Code build."""
import json
import os
import re
import subprocess
import tempfile


def discover():
    # These entry points have their own help parser and do not appear in root help.
    pending = [(), ("daemon",), ("remote-control",)]
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home,
                   CLAUDE_CONFIG_DIR=os.path.join(home, ".claude"),
                   ANTHROPIC_BASE_URL="http://127.0.0.1:1", DISABLE_AUTOUPDATER="1",
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")

        def query(*args):
            return subprocess.run(["claude", *args], env=env, cwd=home, check=True,
                                  stdin=subprocess.DEVNULL, capture_output=True,
                                  text=True, timeout=10).stdout

        version = query("--version").strip()
        for path in pending:
            text = query(*path, "--help")
            children = []
            if "Commands:" in text:
                children = re.findall(r"^  ([a-z][a-z0-9|-]*)\s", text.split("Commands:")[1], re.M)
                pending.extend((*path, label.split("|")[0]) for label in children if label != "help")
            elif path == ("daemon",):
                children = re.findall(r"^  (\w+) (?:\[json-path\] )? +[A-Z]", text, re.M)
            options = []
            for line in text.splitlines():
                line = line.removeprefix(" " * 20) if path == ("daemon",) else line
                if line.startswith("Usage: claude respawn") and "--all" in line:
                    options.append("--all")
                match = re.match(r"^  (-[a-zA-Z], )?(--(?:\[no-\])?[a-zA-Z][\w-]*)(?:, (--?[\w-]+))?", line)
                if match:
                    options.append(match.group().strip())
            yield dict(version=version, command=" ".join(("claude", *path)), children=children,
                       options=options)


if __name__ == "__main__":
    for entry in discover():
        print(json.dumps(entry))
