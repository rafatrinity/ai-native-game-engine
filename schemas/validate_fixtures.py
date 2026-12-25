#!/usr/bin/env python3
"""Valida fixtures contra os JSON Schemas versionados (ir/v1, mcp/v1).

Convencao:
- fixtures/valid/<schema>.<ext>          -> deve validar
- fixtures/invalid/<schema>--<caso>.<ext> -> deve falhar
<schema> e o nome do arquivo sem ".schema.json" (ex.: scene, test-camera).
Fixtures .toml sao parseadas e validadas como a representacao JSON do TOML.
"""
from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource


def load_fixture(path: Path):
    if path.suffix == ".toml":
        return tomllib.loads(path.read_text(encoding="utf-8"))
    return json.loads(path.read_text(encoding="utf-8"))


def load_schemas(schema_dir: Path) -> dict[str, dict]:
    schemas: dict[str, dict] = {}
    for path in sorted(schema_dir.glob("*.schema.json")):
        schema = json.loads(path.read_text(encoding="utf-8"))
        Draft202012Validator.check_schema(schema)
        schemas[path.name.removesuffix(".schema.json")] = schema
    return schemas


def check_dir(schema_dir: Path, registry: Registry) -> list[str]:
    failures: list[str] = []
    schemas = load_schemas(schema_dir)
    if not schemas:
        return [f"{schema_dir}: nenhum schema encontrado"]

    def validator_for(fixture: Path) -> Draft202012Validator | None:
        name = fixture.name.rsplit(".", 1)[0].split("--")[0]
        schema = schemas.get(name)
        if schema is None:
            failures.append(f"{fixture}: schema '{name}' nao encontrado em {schema_dir}")
            return None
        return Draft202012Validator(schema, registry=registry)

    valid_dir = schema_dir / "fixtures" / "valid"
    invalid_dir = schema_dir / "fixtures" / "invalid"
    for fixture in sorted(valid_dir.glob("*")) if valid_dir.exists() else []:
        v = validator_for(fixture)
        if v is None:
            continue
        errors = sorted(v.iter_errors(load_fixture(fixture)), key=lambda e: list(e.path))
        for e in errors:
            failures.append(f"{fixture}: fixture valida rejeitada: {e.message} em /{'/'.join(map(str, e.path))}")
    for fixture in sorted(invalid_dir.glob("*")) if invalid_dir.exists() else []:
        v = validator_for(fixture)
        if v is None:
            continue
        if v.is_valid(load_fixture(fixture)):
            failures.append(f"{fixture}: fixture invalida foi aceita")
    return failures


def main() -> int:
    root = Path(__file__).resolve().parent
    dirs = [Path(a) for a in sys.argv[1:]] or sorted(root.glob("*/v1"))
    # Registry compartilhado: mcp/v1 referencia definicoes de ir/v1 pelo $id.
    resources = []
    for d in dirs:
        for s in load_schemas(d).values():
            if "$id" in s:
                resources.append((s["$id"], Resource.from_contents(s)))
    registry = Registry().with_resources(resources)
    failures: list[str] = []
    for d in dirs:
        failures += check_dir(d, registry)
    if failures:
        print("FALHAS de schema/fixtures:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print(f"OK: schemas e fixtures validos em {', '.join(str(d) for d in dirs)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
