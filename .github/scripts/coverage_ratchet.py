#!/usr/bin/env python3
"""Catraca de cobertura de linhas por crate e no workspace."""
from __future__ import annotations

import argparse
import json
import math
import os
import posixpath
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_REPORT = ROOT / "coverage-report.json"
BASELINE = ROOT / "coverage" / "baseline.json"
TOLERANCE_PP = 0.10


class GateError(Exception):
    """Erro de entrada ou de baseline."""


def _reject_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise GateError(f"chave JSON duplicada: {key!r}")
        result[key] = value
    return result


def load_json(path: Path) -> Any:
    try:
        with path.open("r", encoding="utf-8") as stream:
            return json.load(stream, object_pairs_hook=_reject_duplicate_keys)
    except OSError as exc:
        raise GateError(f"não foi possível ler {path}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise GateError(f"JSON inválido em {path}: {exc}") from exc


def percentage(value: Any, context: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise GateError(f"{context}: percentual ausente ou inválido")
    result = float(value)
    if not math.isfinite(result) or not 0.0 <= result <= 100.0:
        raise GateError(f"{context}: percentual fora do intervalo 0..100")
    return result


def report_coverage(path: Path) -> dict[str, float]:
    document = load_json(path)
    data = document.get("data") if isinstance(document, dict) else document
    if not isinstance(data, list) or not data or not isinstance(data[0], dict):
        raise GateError("formato inesperado: esperado data[0] do JSON do cargo-llvm-cov")
    root = data[0]
    try:
        totals = root["totals"]["lines"]
        files = root["files"]
    except (KeyError, TypeError) as exc:
        raise GateError("JSON sem data[0].totals.lines ou data[0].files") from exc
    if not isinstance(totals, dict):
        raise GateError("data[0].totals.lines deve ser um objeto")
    if not isinstance(files, list):
        raise GateError("data[0].files deve ser uma lista")

    counts: dict[str, list[int]] = {}
    seen_filenames: set[str] = set()
    files_covered = 0
    files_count = 0
    for entry in files:
        if not isinstance(entry, dict):
            raise GateError("entrada inválida em data[0].files")
        filename = entry.get("filename")
        summary = entry.get("summary")
        lines = summary.get("lines") if isinstance(summary, dict) else None
        if not isinstance(filename, str) or not isinstance(lines, dict):
            raise GateError("arquivo sem filename/summary.lines no relatório")
        normalized = posixpath.normpath(filename.replace("\\", "/"))
        if normalized in seen_filenames:
            raise GateError(f"filename duplicado no relatório: {filename}")
        seen_filenames.add(normalized)
        covered, count = lines.get("covered"), lines.get("count")
        if (isinstance(covered, bool) or not isinstance(covered, int)
                or isinstance(count, bool) or not isinstance(count, int)
                or covered < 0 or count < 0 or covered > count):
            raise GateError(f"contagem de linhas inválida para {filename}")
        files_covered += covered
        files_count += count
        parts = [part for part in filename.replace("\\", "/").split("/") if part]
        # Última ocorrência de "crates": o checkout pode estar sob um
        # diretório pai com esse nome. Só código de produção conta:
        # crates/<nome>/src/** (tests/, benches/, examples/ ficam fora).
        crate = None
        for index in range(len(parts) - 3, -1, -1):
            if parts[index] == "crates" and parts[index + 2] == "src":
                crate = parts[index + 1]
                break
        if crate is None or count == 0:
            continue
        aggregate = counts.setdefault(crate, [0, 0])
        aggregate[0] += covered
        aggregate[1] += count

    total_covered, total_count = totals.get("covered"), totals.get("count")
    if (isinstance(total_covered, bool) or not isinstance(total_covered, int)
            or isinstance(total_count, bool) or not isinstance(total_count, int)
            or total_count <= 0 or not 0 <= total_covered <= total_count):
        raise GateError("data[0].totals.lines sem covered/count válidos")
    if (total_covered, total_count) != (files_covered, files_count):
        raise GateError(
            "totals.lines inconsistente com a soma de data[0].files: "
            f"totals={total_covered}/{total_count} arquivos={files_covered}/{files_count}")
    total = 100.0 * total_covered / total_count
    declared = percentage(totals.get("percent"), "total")
    if abs(declared - total) > 0.01:
        raise GateError(
            f"totals.lines.percent ({declared:.2f}) diverge do recalculado ({total:.2f})")

    result = {"total": total}
    for crate, (covered, count) in sorted(counts.items()):
        result[crate] = 100.0 * covered / count
    return result


def load_baseline(path: Path) -> dict[str, float]:
    raw = load_json(path)
    if not isinstance(raw, dict) or not isinstance(raw.get("crates"), dict):
        raise GateError("baseline deve conter 'total' e objeto 'crates'")
    values = {"total": percentage(raw.get("total"), "baseline total")}
    for crate, value in raw["crates"].items():
        if not isinstance(crate, str) or not crate:
            raise GateError("nome de crate inválido no baseline")
        values[crate] = percentage(value, f"baseline {crate}")
    return values


def floor2(value: float) -> float:
    """Trunca para 2 casas: o piso gravado nunca fica acima do medido."""
    return math.floor(value * 100.0) / 100.0


def write_baseline(path: Path, values: dict[str, float]) -> None:
    payload = {
        "total": floor2(values["total"]),
        "crates": {name: floor2(value) for name, value in sorted(values.items()) if name != "total"},
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def render_table(current: dict[str, float], baseline: dict[str, float]) -> str:
    names = ["total"] + sorted((set(current) | set(baseline)) - {"total"})
    rows = ["| crate | atual | baseline | delta |", "|---|---:|---:|---:|"]
    for name in names:
        now, before = current.get(name), baseline.get(name)
        if now is None:
            rows.append(f"| {name} | ausente | {before:.2f}% | — |")
        elif before is None:
            rows.append(f"| {name} | {now:.2f}% | ausente | — |")
        else:
            delta = now - before
            rows.append(f"| {name} | {now:.2f}% | {before:.2f}% | {delta:+.2f} pp |")
    return "\n".join(rows)


def main() -> int:
    parser = argparse.ArgumentParser(description="Verifica a catraca de cobertura de linhas.")
    parser.add_argument("--report", type=Path, default=DEFAULT_REPORT,
                        help="JSON produzido por cargo llvm-cov (padrão: coverage-report.json)")
    parser.add_argument("--baseline", type=Path, default=BASELINE,
                        help="arquivo de baseline (padrão: coverage/baseline.json)")
    parser.add_argument("--update", action="store_true",
                        help="atualiza o baseline, somente se todos os pisos forem mantidos")
    args = parser.parse_args()

    try:
        current = report_coverage(args.report)
        baseline = load_baseline(args.baseline)
        if args.update:
            if os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS"):
                raise GateError("--update é proibido em CI; atualize o baseline em ambiente local")
            missing = sorted(set(baseline) - set(current))
            if missing:
                raise GateError("não é permitido remover do baseline crates sem linhas no relatório: "
                                + ", ".join(missing))
            # Compara o valor que seria gravado (truncado), não o bruto:
            # arredondar nunca pode baixar o piso em silêncio.
            lowered = [(name, floor2(current[name]), value) for name, value in baseline.items()
                       if name in current and floor2(current[name]) + 1e-9 < value]
            if lowered:
                details = ", ".join(f"{name}: {now:.2f}% < {old:.2f}%"
                                    for name, now, old in lowered)
                raise GateError("--update recusado: o baseline não pode diminuir (" + details + ")")
            write_baseline(args.baseline, current)
            print(f"Baseline atualizado em {args.baseline}.")
            print(render_table(current, current))
            return 0

        errors: list[str] = []
        for name in sorted(set(current) - set(baseline)):
            if name != "total":
                errors.append(f"crate '{name}' tem linhas, mas não existe no baseline; "
                              "revise e execute --update intencionalmente")
        for name in sorted(set(baseline) - set(current)):
            errors.append(f"crate '{name}' do baseline está ausente do relatório")
        for name in sorted(set(current) & set(baseline)):
            if current[name] < baseline[name] - TOLERANCE_PP - 1e-9:
                errors.append(f"{name}: cobertura abaixo do piso "
                              f"({current[name]:.2f}% < {baseline[name] - TOLERANCE_PP:.2f}%)")

        print("Catraca de cobertura de linhas")
        print(render_table(current, baseline))
        if errors:
            print("\nFALHA:")
            for error in errors:
                print(f"- {error}")
            return 1
        print(f"\nOK: nenhuma cobertura caiu mais de {TOLERANCE_PP:.2f} pp.")
        return 0
    except GateError as exc:
        print(f"ERRO: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
