import json
import os
import re
import subprocess
import sys

START = r"(?:^|&&|\|\||;|\n|\(|\bthen|\bdo)\s*"
QUOTED = r"""(?:"((?:[^"\\]|\\.)*)"|'([^']*)'|([^\s"']+))"""


def quoted(match):
    return next(g for g in match.groups() if g is not None)


def subject(message):
    heredoc = re.match(r"\$\(cat <<-?'?(\w+)'?\n(.*)", message, re.S)
    if heredoc:
        message = heredoc.group(2)
    return message.strip().splitlines()[0] if message.strip() else ""


def titles(command):
    found = []
    for pr in re.finditer(START + r"gh\s+pr\s+(create|edit)\b(.*)", command, re.S):
        title = re.search(r"(?:^|\s)(?:--title|-t)(?:\s+|=)" + QUOTED, pr.group(2))
        if title:
            found.append(("PR title", quoted(title)))
        elif pr.group(1) == "create":
            found.append(("PR title", None))
    for commit in re.finditer(START + r"git\s+commit\b(.*)", command, re.S):
        message = re.search(r"(?:^|\s)(?:-[a-zA-Z]*m|--message)(?:\s+|=)?" + QUOTED, commit.group(1))
        if message:
            found.append(("commit message", subject(quoted(message))))
    return found


def main():
    command = json.load(sys.stdin).get("tool_input", {}).get("command", "")
    check = os.path.join(os.environ.get("CLAUDE_PROJECT_DIR", "."), "scripts", "commit-title")
    for kind, title in titles(command):
        if title is None:
            print("gh pr create needs an explicit --title in Conventional Commit form", file=sys.stderr)
            sys.exit(2)
        result = subprocess.run([check, title], capture_output=True, text=True)
        if result.returncode != 0:
            print(f"{kind}: {result.stderr.strip()}", file=sys.stderr)
            sys.exit(2)


main()
