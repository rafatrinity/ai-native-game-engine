#!/usr/bin/env python3
"""Gate anti-regressão para Pull Requests."""
from __future__ import annotations
import os, re, subprocess, sys

PROTECTED = ("AGENTS.md", "CLAUDE.md", "GEMINI.md", ".github/", "docs/adr/", "tests/golden/")
EXEMPT_PFX = (".github/", "docs/")
EXEMPT_SFX = (".md", ".mdx", ".txt")
BYPASS = [
    ("@ts-ignore/nocheck", re.compile(r"@ts-(?:ignore|nocheck)\b")),
    ("eslint-disable", re.compile(r"eslint-disable\b")),
    ("pytest skip/xfail", re.compile(r"pytest\.mark\.(?:skip|xfail)\b")),
    ("unittest.skip", re.compile(r"unittest\.skip\b")),
    ("JS/TS skip/only", re.compile(r"\b(?:it|test|describe)\.(?:skip|only)\s*\(")),
    ("Rust #[ignore]", re.compile(r"#\[ignore\b")),
    ("#pragma warning disable", re.compile(r"#pragma\s+warning\s+disable\b")),
    ("// nolint", re.compile(r"//\s*nolint\b")),
    ("# noqa", re.compile(r"#\s*noqa\b")),
    ("# type: ignore", re.compile(r"#\s*type:\s*ignore\b")),
]
TEST_RE = re.compile(r"(^|/)(?:tests?|__tests__)/|(^|/)test_[^/]+\.py$|_test\.|\.test\.|\.spec\.")
GOLDEN_RE = re.compile(r"(^|/)golden/")
RM_ASSERT_RE = re.compile(
    r"\b(?:assert|assertEqual|assertTrue|assertFalse|assertRaises|assert_eq!|assert_ne!|"
    r"expect\s*\(|EXPECT_|ASSERT_|pytest\.raises|t\.Error|t\.Fatal)\b|"
    r"^\s*(?:async\s+)?def\s+test_|^\s*fn\s+test_|^\s*func\s+Test|^\s*(?:it|test)\s*\("
)
ISSUE_RE = re.compile(r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|refs?)\s+#\d+")
# Tracking sem duplicacao (issue #129): camada = campo Layer do Project 11,
# declarada no bloco yaml do corpo do PR (valor puro); sem label de camada.
KNOWN_LAYERS = {"ai-mcp", "architecture", "assets", "audio", "ci", "cli", "cloud", "core", "export", "ir", "physics", "render", "runtime", "scene", "script", "shaders", "stream"}

def parse_declared_layers(body: str) -> list[str]:
    m = re.search(r"```yaml\s*(.*?)```", body, re.S | re.I)
    if not m:
        return []
    lm = re.search(r"^layer:\s*(.+?)\s*$", m.group(1), re.M)
    if not lm:
        return []
    raw = lm.group(1).strip().strip("[]")
    return [x.strip().strip('"').strip("'").removeprefix("layer:") for x in raw.split(",") if x.strip()]

def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], text=True)

def is_doc(p: str) -> bool:
    return p in {"AGENTS.md", "CLAUDE.md", "GEMINI.md", "README.md", "CONTRIBUTING.md"} or p.startswith(EXEMPT_PFX) or p.endswith(".md")

def parse_hunks(diff: str) -> tuple[dict[str, list[str]], dict[str, list[str]]]:
    add, rem, cur = {}, {}, None
    for ln in diff.splitlines():
        if ln.startswith("diff --git "):
            cur = None
        elif ln.startswith("+++ "):
            t = ln[4:].strip()
            cur = None if t == "/dev/null" else (t[2:] if t.startswith("b/") else t)
            if cur:
                add.setdefault(cur, []); rem.setdefault(cur, [])
        elif cur and not ln.startswith(("--- ", "@@ ")):
            if ln.startswith("+"): add[cur].append(ln[1:])
            elif ln.startswith("-"): rem[cur].append(ln[1:])
    return add, rem

def main() -> int:
    base, head = os.environ.get("BASE_SHA", "").strip(), os.environ.get("HEAD_SHA", "").strip()
    body, summary = os.environ.get("PR_BODY", ""), os.environ.get("GITHUB_STEP_SUMMARY", "").strip()
    labels = {x.strip() for x in os.environ.get("PR_LABELS", "").split(",") if x.strip()}
    allow_test, allow_cross = "allow-test-change" in labels, "allow-cross-layer" in labels
    layers = parse_declared_layers(body)
    if not base or not head:
        print("ERRO: BASE_SHA/HEAD_SHA ausentes.", file=sys.stderr); return 2

    rng = f"{base}...{head}"
    entries = [tuple(l.split("\t", 1)) for l in git("diff", "--name-status", "--no-renames", rng).splitlines() if "\t" in l]
    non_doc = any(not is_doc(p) for _, p in entries)
    add, rem = parse_hunks(git("diff", "-U0", "--no-renames", rng))
    errs, warns, prot = [], [], []

    for st, p in entries:
        if any(p == x or p.startswith(x) for x in PROTECTED) or GOLDEN_RE.search(p): prot.append(f"{st} `{p}`")
        if GOLDEN_RE.search(p) and st != "A" and not allow_test: errs.append(f"Golden alterado sem `allow-test-change`: `{p}` ({st}).")
        elif TEST_RE.search(p) and st == "D" and not allow_test: errs.append(f"Teste deletado sem `allow-test-change`: `{p}`.")

    has_ref = bool(ISSUE_RE.search(body))
    is_dependabot = os.environ.get("PR_AUTHOR", "") == "dependabot[bot]"
    if not has_ref and not is_dependabot: (errs if non_doc else warns).append("PR sem vínculo de issue (`Closes`/`Fixes`/`Refs #N`).")
    unknown = [x for x in layers if x not in KNOWN_LAYERS]
    if unknown: errs.append(f"Layer declarada desconhecida ({', '.join(unknown)}); válidas: {', '.join(sorted(KNOWN_LAYERS))}.")
    if len(layers) > 1 and not allow_cross: errs.append(f"Múltiplas layers declaradas ({', '.join(layers)}) sem `allow-cross-layer`.")
    elif not layers and not is_dependabot: (errs if non_doc else warns).append("PR sem `layer:` declarado no bloco yaml do corpo (ex. `layer: ci`).")

    for p, lines in rem.items():
        if TEST_RE.search(p) and not allow_test:
            hit = [s.strip() for s in lines if RM_ASSERT_RE.search(s)]
            if hit: errs.append(f"Asserção/teste removido em `{p}`: `{hit[0][:100]}`")
    for p, lines in add.items():
        if p.startswith(EXEMPT_PFX) or p.endswith(EXEMPT_SFX): continue
        for s in lines:
            for name, pat in BYPASS:
                if pat.search(s): errs.append(f"Bypass em `{p}` ({name}): `{s.strip()[:100]}`")

    out = ["## Anti-Regression Gate", "", f"- Arquivos: {len(entries)} | layer declarada: {', '.join(layers) or 'nenhuma'} | Issue: {'sim' if has_ref else 'não'}", ""]
    if prot: out += ["### Arquivos protegidos (CODEOWNERS)"] + [f"- {x}" for x in prot] + [""]
    if warns: out += ["### Avisos"] + [f"- {x}" for x in warns] + [""]
    out += (["### Falhas bloqueantes"] + [f"- {x}" for x in errs]) if errs else ["Nenhuma violação anti-regressão detectada."]
    report = "\n".join(out) + "\n"
    print(report)
    if summary:
        with open(summary, "a", encoding="utf-8") as fh: fh.write(report + "\n")
    return 1 if errs else 0

if __name__ == "__main__":
    raise SystemExit(main())
