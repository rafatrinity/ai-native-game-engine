#!/usr/bin/env python3
"""Verifica os hashes congelados dos schemas IR v1 e MCP v1."""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASELINE = ROOT / "golden" / "ir-mcp-schemas.sha256"
SCHEMA_ROOTS = ("schemas/ir/v1", "schemas/mcp/v1")
ENTRY_RE = re.compile(r"^([0-9a-f]{64})  (.+)$")


def schema_files() -> dict[str, str]:
    files: list[Path] = []
    for relative_root in SCHEMA_ROOTS:
        directory = ROOT / relative_root
        if not directory.is_dir():
            raise FileNotFoundError(f"Diretório obrigatório ausente: {relative_root}")
        for path in directory.rglob("*"):
            # Symlink (inclusive quebrado) nao e schema congelado: rejeitar
            # explicitamente em vez de seguir o alvo ou ignorar em silencio.
            if path.is_symlink():
                raise RuntimeError(
                    f"Symlink nao permitido nos schemas congelados: "
                    f"{path.relative_to(ROOT).as_posix()}"
                )
            if path.is_file():
                files.append(path)

    result: dict[str, str] = {}
    for path in sorted(files, key=lambda item: item.relative_to(ROOT).as_posix().encode("utf-8")):
        relative_path = path.relative_to(ROOT).as_posix()
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        result[relative_path] = digest
    if not result:
        raise RuntimeError("Nenhum schema ou fixture foi encontrado nos diretórios IR/MCP v1.")
    return result


def render_baseline(files: dict[str, str]) -> bytes:
    lines = [f"{digest}  {path}" for path, digest in files.items()]
    return ("\n".join(lines) + "\n").encode("utf-8")


def read_baseline() -> dict[str, str]:
    if not BASELINE.is_file():
        raise FileNotFoundError(f"Baseline ausente: {BASELINE.relative_to(ROOT).as_posix()}")

    expected: dict[str, str] = {}
    for number, line in enumerate(BASELINE.read_text(encoding="utf-8").splitlines(), start=1):
        match = ENTRY_RE.fullmatch(line)
        if not match:
            raise ValueError(f"Formato inválido no baseline, linha {number}: {line!r}")
        digest, path = match.groups()
        if path in expected:
            raise ValueError(f"Caminho duplicado no baseline, linha {number}: {path}")
        expected[path] = digest
    return expected


def verify() -> int:
    try:
        actual = schema_files()
        expected = read_baseline()
    except (OSError, RuntimeError, ValueError) as error:
        print(f"ERRO: {error}", file=sys.stderr)
        return 2

    changed = sorted(path for path in actual.keys() & expected.keys() if actual[path] != expected[path])
    new = sorted(actual.keys() - expected.keys())
    missing = sorted(expected.keys() - actual.keys())

    if not (changed or new or missing):
        print(f"Golden hashes OK: {len(actual)} arquivos verificados.")
        return 0

    print("Divergência nos golden hashes:", file=sys.stderr)
    for path in changed:
        print(f"  ALTERADO: {path}", file=sys.stderr)
    for path in new:
        print(f"  NOVO (sem baseline): {path}", file=sys.stderr)
    for path in missing:
        print(f"  AUSENTE (consta no baseline): {path}", file=sys.stderr)
    return 1


def update() -> int:
    # Regeneracao e ato humano intencional; nunca dentro de CI.
    if os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS"):
        print(
            "ERRO: --update recusado em ambiente de CI; "
            "regenere o baseline localmente e revise o diff.",
            file=sys.stderr,
        )
        return 2
    try:
        files = schema_files()
        BASELINE.parent.mkdir(parents=True, exist_ok=True)
        BASELINE.write_bytes(render_baseline(files))
    except (OSError, RuntimeError) as error:
        print(f"ERRO ao atualizar baseline: {error}", file=sys.stderr)
        return 2
    print(f"Baseline atualizado: {len(files)} arquivos em {BASELINE.relative_to(ROOT).as_posix()}.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--update",
        action="store_true",
        help="regenera o baseline; uso humano intencional, nunca usado pelo CI",
    )
    args = parser.parse_args()
    return update() if args.update else verify()


if __name__ == "__main__":
    raise SystemExit(main())
