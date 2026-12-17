import json
import os
import re
import sys


class Unclear(Exception):
    pass


RAW = re.compile(r"b?r(#*)\"")
DOC = re.compile(r"//(?:/(?!/)|!)")
CHAR = re.compile(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'\n])'")
HEREDOC = re.compile(r"<<(-?)[ \t]*(['\"]?)([A-Za-z_][A-Za-z0-9_]*)\2")
BLOCK = re.compile(r"^\s*(?:-\s+)?(?:([\w.-]+)\s*:\s*)?[|>][+-]?\d*\s*(?:#.*)?$")


def raw_string(text, i):
    if text[i] not in "br" or (i and (text[i - 1].isalnum() or text[i - 1] == "_")):
        return None
    return RAW.match(text, i)


def rust(text):
    spans, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
            if not DOC.match(text, i):
                spans.append((i, end))
            i = end
        elif text.startswith("/*", i):
            start, depth, i = i, 1, i + 2
            while depth:
                if i >= n:
                    raise Unclear
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
            spans.append((start, i))
        elif raw := raw_string(text, i):
            close = '"' + raw.group(1)
            end = text.find(close, raw.end())
            if end < 0:
                raise Unclear
            i = end + len(close)
        elif c == '"':
            i += 1
            while i < n and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
            if i >= n:
                raise Unclear
            i += 1
        elif c == "'":
            char = CHAR.match(text, i)
            i = char.end() if char else i + 1
        else:
            i += 1
    return spans


def quoted(text, i, quote, escapes):
    n = len(text)
    i += len(quote)
    while i < n and not text.startswith(quote, i):
        i += 2 if escapes and text[i] == "\\" else 1
    if i >= n:
        raise Unclear
    return i + len(quote)


def line_end(text, i):
    end = text.find("\n", i)
    return len(text) if end < 0 else end


def word_start(text, i):
    return i == 0 or text[i - 1] in " \t\n;|&()"


def shell(text):
    spans, i, n, heredocs = [], 0, len(text), []
    while i < n:
        c = text[i]
        if c == "\n" and heredocs:
            i += 1
            for word, strip in heredocs:
                while True:
                    if i >= n:
                        raise Unclear
                    end = line_end(text, i)
                    line = text[i:end]
                    i = end + 1
                    if (line.lstrip("\t") if strip else line) == word:
                        break
            heredocs = []
        elif c == "#" and word_start(text, i) and not (i == 0 and text.startswith("#!")):
            end = line_end(text, i)
            spans.append((i, end))
            i = end
        elif c == "\\":
            i += 2
        elif c == "'":
            i = quoted(text, i, "'", False)
        elif c == "$" and text.startswith("$'", i):
            i = quoted(text, i + 1, "'", True)
        elif c == '"':
            i = quoted(text, i, '"', True)
        elif not text.startswith("<<<", i) and (here := HEREDOC.match(text, i)):
            heredocs.append((here.group(3), bool(here.group(1))))
            i = here.end()
        else:
            i += 1
    return spans


def python(text):
    spans, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if c == "#" and not (i == 0 and text.startswith("#!")):
            end = line_end(text, i)
            spans.append((i, end))
            i = end
        elif c in "'\"":
            triple = c * 3
            i = quoted(text, i, triple if text.startswith(triple, i) else c, True)
        else:
            i += 1
    return spans


def toml(text):
    spans, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if c == "#":
            end = line_end(text, i)
            spans.append((i, end))
            i = end
        elif c in "'\"":
            triple = c * 3
            i = quoted(text, i, triple if text.startswith(triple, i) else c, c == '"')
        else:
            i += 1
    return spans


def nix(text):
    spans, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if c == "#":
            end = line_end(text, i)
            spans.append((i, end))
            i = end
        elif text.startswith("/*", i):
            end = text.find("*/", i + 2)
            if end < 0:
                raise Unclear
            spans.append((i, end + 2))
            i = end + 2
        elif c == '"':
            i = quoted(text, i, '"', True)
        elif text.startswith("''", i):
            i += 2
            while True:
                if i >= n:
                    raise Unclear
                if text.startswith("'''", i) or text.startswith("''$", i) or text.startswith("''\\", i):
                    i += 3
                elif text.startswith("''", i):
                    i += 2
                    break
                else:
                    i += 1
        else:
            i += 1
    return spans


def run_block(lines, offsets):
    indent = min(len(l) - len(l.lstrip()) for l in lines if l.strip())
    body = [l[indent:] for l in lines]
    starts, at = [], 0
    for l in body:
        starts.append(at)
        at += len(l) + 1
    spans = []
    for s, e in shell("\n".join(body)):
        row = max(r for r, st in enumerate(starts) if st <= s)
        spans.append((offsets[row] + indent + s - starts[row], offsets[row] + indent + e - starts[row]))
    return spans


def yaml(text):
    spans, offsets, lines = [], [], text.split("\n")
    at = 0
    for line in lines:
        offsets.append(at)
        at += len(line) + 1
    k = 0
    while k < len(lines):
        line, base = lines[k], offsets[k]
        block = BLOCK.match(line)
        i = 0
        while i < len(line):
            c = line[i]
            if c == "#" and (i == 0 or line[i - 1] in " \t"):
                spans.append((base + i, base + len(line)))
                break
            if c in "'\"" and (i == 0 or line[i - 1] in " \t:-[{,"):
                end = line.find(c, i + 1)
                while c == "'" and end >= 0 and line.startswith("''", end):
                    end = line.find(c, end + 2)
                if end < 0:
                    raise Unclear
                i = end + 1
                continue
            i += 1
        k += 1
        if block:
            indent = len(line) - len(line.lstrip())
            start = k
            while k < len(lines) and (not lines[k].strip() or len(lines[k]) - len(lines[k].lstrip()) > indent):
                k += 1
            if block.group(1) == "run" and start < k:
                spans += run_block(lines[start:k], offsets[start:k])
    return spans


LEXERS = {
    ".rs": rust,
    ".sh": shell,
    ".bash": shell,
    ".zsh": shell,
    ".envrc": shell,
    ".py": python,
    ".toml": toml,
    ".nix": nix,
    ".yml": yaml,
    ".yaml": yaml,
}


def lexer_for(path, text):
    name = os.path.basename(path)
    ext = os.path.splitext(name)[1] or (name if name.startswith(".") else "")
    if ext in LEXERS:
        return LEXERS[ext]
    first = text.split("\n", 1)[0]
    if first.startswith("#!"):
        if re.search(r"\b(ba|z)?sh\b", first):
            return shell
        if "python" in first:
            return python
    return None


def added_lines(event, text):
    patch = (event.get("tool_response") or {}).get("structuredPatch") or []
    if not patch:
        original = (event.get("tool_response") or {}).get("originalFile")
        return set(range(1, text.count("\n") + 2)) if not original else set()
    added = set()
    for hunk in patch:
        line = hunk["newStart"]
        for entry in hunk["lines"]:
            if entry.startswith("+"):
                added.add(line)
                line += 1
            elif entry.startswith(" "):
                line += 1
    return added


def main():
    event = json.load(sys.stdin)
    path = (event.get("tool_input") or {}).get("file_path", "")
    root = os.path.realpath(os.environ.get("CLAUDE_PROJECT_DIR", os.getcwd()))
    if not path or not os.path.realpath(path).startswith(root + os.sep) or not os.path.isfile(path):
        return
    with open(path, encoding="utf-8") as f:
        text = f.read()
    lex = lexer_for(path, text)
    added = added_lines(event, text)
    if not lex or not added:
        return
    try:
        spans = lex(text)
    except Unclear:
        return
    covered = bytearray(len(text))
    for s, e in spans:
        covered[s:e] = b"\x01" * (e - s)
    keep, removed, at = [], [], 0
    for number, line in enumerate(text.split("\n"), start=1):
        body = [at + j for j, ch in enumerate(line) if not ch.isspace()]
        if number in added and body and all(covered[j] for j in body):
            removed.append(number)
        else:
            keep.append(line)
        at += len(line) + 1
    if not removed:
        return
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(keep))
    rel = os.path.relpath(path, root)
    print(json.dumps({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": f"Quary keeps code comment-free: the strip_comments hook removed {len(removed)} comment line(s) you added to {rel} (lines {', '.join(map(str, removed))} before removal). Put the reason in a name, a test or docs/ instead.",
        }
    }))


main()
