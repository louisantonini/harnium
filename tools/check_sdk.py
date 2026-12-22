"""Check Claude Code native catalog against a local @anthropic-ai/claude-agent-sdk .tgz."""
import hashlib
import json
import re
import sys
import tarfile

if __package__:
    from tools.catalog import load
else:
    from catalog import load


EXCLUDED_FUNCTIONS = {
    "createSdkMcpServer": "in-process SDK MCP server builder",
    "filterEscalatingDefaultMode": "pure in-memory ResolvedSettings trust-tier filter helper",
    "foldSessionSummary": "pure in-memory SessionStore summary reducer",
    "matchDeniedModels": "pure in-memory deniedModels matcher helper",
    "tool": "in-process SDK MCP tool definition builder",
}


def strip_comments(text):
    return re.sub(
        r"""('(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`)|/\*[\s\S]*?\*/|//[^\n]*""",
        lambda m: m.group(1) or "",
        text,
    )


def read_member(tar, name):
    try:
        member = tar.extractfile(name)
    except KeyError:
        member = None
    if member is None:
        raise SystemExit(f"error: missing archive member {name}")
    return member.read()


def parse_hook_events(dts):
    match = re.search(
        r"\b(?:export\s+)?(?:declare\s+)?const\s+HOOK_EVENTS\s*(?::\s*(?:readonly\s+)?|=\s*)\[([^\]]*)\]",
        dts,
        re.S,
    )
    if not match:
        raise SystemExit("error: exported HOOK_EVENTS not found in package/sdk.d.ts")
    return set(re.findall(r"""['"]([A-Za-z0-9_]+)['"]""", match.group(1)))


def parse_query_methods(dts):
    match = re.search(r"\b(?:export\s+)?(?:declare\s+)?interface\s+Query\b[^{]*\{", dts)
    if not match:
        raise SystemExit("error: Query interface not found in package/sdk.d.ts")

    # Flatten nested (), {}, [] inside the Query interface body to keep only top-level members.
    out = []
    brace, paren, bracket = 1, 0, 0
    quote = None
    i = match.end()
    n = len(dts)
    while i < n and brace > 0:
        ch = dts[i]
        if quote:
            if ch == "\\":
                i += 2
                continue
            if ch == quote:
                quote = None
            i += 1
            continue
        if ch in ("'", '"', "`"):
            quote = ch
        elif ch == "{":
            if brace == 1 and paren == 0 and bracket == 0:
                out.append("{")
            brace += 1
        elif ch == "}":
            brace -= 1
            if brace == 1 and paren == 0 and bracket == 0:
                out.append("}")
        elif ch == "(":
            if brace == 1 and paren == 0 and bracket == 0:
                out.append("(")
            paren += 1
        elif ch == ")":
            paren -= 1
            if brace == 1 and paren == 0 and bracket == 0:
                out.append(")")
        elif ch == "[":
            if brace == 1 and paren == 0 and bracket == 0:
                out.append("[")
            bracket += 1
        elif ch == "]":
            bracket -= 1
            if brace == 1 and paren == 0 and bracket == 0:
                out.append("]")
        elif brace == 1 and paren == 0 and bracket == 0:
            out.append(ch)
        i += 1

    if brace != 0:
        raise SystemExit("error: unterminated Query interface in package/sdk.d.ts")

    flat = "".join(out)
    methods = set()
    for chunk in flat.split(";"):
        for m in re.finditer(
            r"(?:^|\n)\s*([A-Za-z_$][\w$]*)\s*\??\s*(?:<[^();\n]*>)?\s*\(\)",
            chunk,
        ):
            methods.add(m.group(1))
    return methods


def parse_exported_functions(dts):
    funcs = set(re.findall(r"^export\s+(?:declare\s+)?function\s+([A-Za-z_$][\w$]*)\b", dts, re.M))
    if not funcs:
        raise SystemExit("error: no exported functions found in package/sdk.d.ts")
    return funcs


def task_events(dts, revision):
    union = re.search(r"\btype\s+SDKMessage\s*=\s*([^;]+);", dts)
    if not union:
        raise SystemExit("error: SDKMessage union missing from package/sdk.d.ts")
    messages = set(re.findall(r"\bSDK\w*Task\w*Message\b", union.group(1)))
    if not messages:
        raise SystemExit("error: no task messages in SDKMessage")
    for name in messages:
        match = re.search(
            rf"""\btype\s+{name}\s*=\s*\{{\s*type:\s*['"]system['"];\s*subtype:\s*['"](\w+)['"]""",
            dts,
        )
        if not match:
            raise SystemExit(f"error: missing system message subtype for {name}")
        yield f"event.{match.group(1)} @anthropic-ai/claude-agent-sdk@{revision}/sdk.d.ts#{name}"


def report_diff(label, expected, actual, note=None, stale_excluded=()):
    missing = sorted(expected - actual)
    extra = sorted(actual - expected)
    if not missing and not extra and not stale_excluded:
        suffix = f"; {note}" if note else ""
        print(f"ok: {label} ({len(expected)}{suffix})")
        return True
    print(f"mismatch: {label}")
    if missing:
        print(f"  missing ({len(missing)}): {', '.join(missing)}")
    if extra:
        print(f"  extra ({len(extra)}): {', '.join(extra)}")
    if stale_excluded:
        print(f"  stale excluded ({len(stale_excluded)}): {', '.join(stale_excluded)}")
    return False


def main():
    if len(sys.argv) != 2 or sys.argv[1] in ("-h", "--help"):
        raise SystemExit(f"usage: {sys.argv[0]} <sdk.tgz>")

    target, interfaces, _ = load("claude")
    with tarfile.open(sys.argv[1], "r:*") as tar:
        package = json.loads(read_member(tar, "package/package.json"))
        digest = hashlib.sha256(read_member(tar, "package/sdk.mjs")).hexdigest()
        if (package["name"] != "@anthropic-ai/claude-agent-sdk"
                or package["version"] != target["sdk"]["revision"] or digest != target["sdk"]["sha256"]):
            raise SystemExit("SDK package does not match the pinned version and digest")
        manifest = json.loads(read_member(tar, "package/manifest.json"))
        dts = strip_comments(read_member(tar, "package/sdk.d.ts").decode("utf-8"))

    ok = True
    cli_version = manifest.get("version")
    ref_version = target["revision"]
    if cli_version == ref_version:
        print(f"ok: Claude CLI {cli_version}, SDK {package['version']} and sdk.mjs digest")
    else:
        print(f"mismatch: version (manifest={cli_version!r}, reference_version={ref_version!r})")
        ok = False

    ref_hooks = {k.removeprefix("hook.") for k in interfaces["hooks"] if k.startswith("hook.")}
    ref_methods = {
        m
        for entry in interfaces["sdk"].values()
        for m in re.findall(r"sdk\.d\.ts#Query\.([A-Za-z_$][\w$]*)", entry.get("source", ""))
    }
    ref_functions = {
        f
        for key, entry in interfaces["sdk"].items()
        if not key.startswith("event.")
        for f in re.findall(r"sdk\.d\.ts#([A-Za-z_$][\w$]*)(?![\w$.])", entry.get("source", ""))
    }

    sdk_functions = parse_exported_functions(dts)
    excluded = set(EXCLUDED_FUNCTIONS)
    expected_functions = sdk_functions - excluded
    stale_excluded = sorted(excluded - sdk_functions)

    ok &= report_diff("HOOK_EVENTS", parse_hook_events(dts), ref_hooks)
    ref_task_events = {
        f"{key} {entry['source']}" for key, entry in interfaces["sdk"].items()
        if key.startswith(("event.task_", "event.background_tasks_"))
    }
    ok &= report_diff("SDK task events", set(task_events(dts, package["version"])), ref_task_events)
    ok &= report_diff("Query methods", parse_query_methods(dts), ref_methods)
    ok &= report_diff(
        "exported functions",
        expected_functions,
        ref_functions,
        note=f"{len(excluded)} excluded",
        stale_excluded=stale_excluded,
    )
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
