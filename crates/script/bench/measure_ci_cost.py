#!/usr/bin/env python3
"""Mede o custo de CI da dependência wasmtime/cranelift (issue #8).

Três medições independentes, todas com números reais e fonte declarada:

- padrão: superfície de dependências do `Cargo.lock` (total de pacotes e
  os pacotes `wasmtime`/`cranelift*` com versões);
- `--actions`: durações de jobs/steps dos runs recentes bem-sucedidos do
  GitHub Actions (API pública; `GITHUB_TOKEN` opcional só eleva o limite
  de taxa), mediana/mínimo/máximo por job;
- `--build`: build limpo cronometrado de `engine-script` num
  `CARGO_TARGET_DIR` temporário, com o tamanho dos artefatos gerados.

Nada aqui vira gate: duração de parede em runner compartilhado varia
entre runs, e essa variância é parte do resultado registrado no README
da crate. Re-meça com este script quando a versão pinada, o hardware
ou os workflows mudarem.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
REPO = "rafatrinity/ai-native-game-engine"
# Jobs que carregam o custo de compilar wasmtime/cranelift no CI:
# rust-checks (clippy+test do workspace), cargo-deny (licenças/advisories
# sobre o lock inteiro) e coverage (llvm-cov do workspace).
JOBS_OF_INTEREST = ("rust-checks", "cargo-deny", "coverage")


def cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "desconhecido"


def lockfile_surface() -> dict:
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    packages = lock.get("package", [])
    heavy = sorted(
        (p["name"], p["version"])
        for p in packages
        if p["name"] == "wasmtime" or p["name"].startswith("cranelift")
    )
    return {
        "total_packages": len(packages),
        "wasmtime_cranelift_packages": [
            {"name": name, "version": version} for name, version in heavy
        ],
    }


def _api_get(path: str) -> dict:
    request = urllib.request.Request(
        f"https://api.github.com{path}",
        headers={"Accept": "application/vnd.github+json",
                 "User-Agent": "measure_ci_cost"},
    )
    token = os.environ.get("GITHUB_TOKEN")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def _seconds(start: str | None, end: str | None) -> float | None:
    if not start or not end:
        return None
    fmt = lambda value: datetime.fromisoformat(value.replace("Z", "+00:00"))
    return (fmt(end) - fmt(start)).total_seconds()


def actions_durations(runs_per_workflow: int) -> dict:
    """Mediana/mín/máx dos jobs de interesse nos runs recentes verdes."""
    runs = _api_get(
        f"/repos/{REPO}/actions/runs?per_page=100&status=success"
    )["workflow_runs"]
    picked: dict[str, list[dict]] = {}
    for run in runs:
        bucket = picked.setdefault(run["name"], [])
        if len(bucket) < runs_per_workflow and all(
            other["head_sha"] != run["head_sha"] for other in bucket
        ):
            bucket.append(run)

    jobs: dict[str, list[dict]] = {name: [] for name in JOBS_OF_INTEREST}
    for workflow_runs in picked.values():
        for run in workflow_runs:
            for job in _api_get(
                f"/repos/{REPO}/actions/runs/{run['id']}/jobs"
            )["jobs"]:
                if job["name"] not in jobs or job["conclusion"] != "success":
                    continue
                duration = _seconds(job["started_at"], job["completed_at"])
                if duration is None:
                    continue
                jobs[job["name"]].append({
                    "head": run["head_sha"][:7],
                    "run_id": run["id"],
                    "seconds": duration,
                    "steps": {
                        step["name"]: _seconds(
                            step["started_at"], step["completed_at"])
                        for step in job["steps"]
                        if step["conclusion"] == "success"
                    },
                })

    summary = {}
    for name, entries in jobs.items():
        if not entries:
            summary[name] = {"runs": 0}
            continue
        durations = [entry["seconds"] for entry in entries]
        summary[name] = {
            "runs": len(entries),
            "median_seconds": statistics.median(durations),
            "min_seconds": min(durations),
            "max_seconds": max(durations),
            "samples": entries,
        }
    return summary


def clean_build(profile: str, keep: bool) -> dict:
    """Compila só `engine-script` do zero e cronometra (deps inclusas)."""
    target_parent = ROOT / "target"
    target_parent.mkdir(exist_ok=True)
    target_dir = Path(tempfile.mkdtemp(prefix="ci-cost-", dir=target_parent))
    command = ["cargo", "build", "--locked", "-p", "engine-script"]
    if profile == "release":
        command.append("--release")
    env = {**os.environ, "CARGO_TARGET_DIR": str(target_dir)}
    started = time.perf_counter()
    try:
        subprocess.run(command, cwd=ROOT, env=env, check=True)
        wall = time.perf_counter() - started
        size = sum(
            path.stat().st_size
            for path in target_dir.rglob("*") if path.is_file()
        )
        return {
            "profile": profile,
            "wall_seconds": wall,
            "target_dir_bytes": size,
            "target_dir": str(target_dir) if keep else None,
            "cpu": cpu_model(),
            "cpus": os.cpu_count(),
            "platform": platform.platform(),
        }
    finally:
        if not keep:
            shutil.rmtree(target_dir, ignore_errors=True)


def print_human(report: dict) -> None:
    surface = report["lockfile"]
    heavy = surface["wasmtime_cranelift_packages"]
    print(f"Cargo.lock: {surface['total_packages']} pacotes; "
          f"{len(heavy)} wasmtime/cranelift:")
    for package in heavy:
        print(f"  {package['name']} {package['version']}")
    for name, data in report.get("actions", {}).items():
        if not data["runs"]:
            print(f"Actions {name}: nenhum run verde recente")
            continue
        print(f"Actions {name}: n={data['runs']} "
              f"mediana={data['median_seconds']:.0f}s "
              f"mín={data['min_seconds']:.0f}s máx={data['max_seconds']:.0f}s "
              f"(heads: {', '.join(s['head'] for s in data['samples'])})")
    build = report.get("build")
    if build:
        print(f"Build limpo engine-script ({build['profile']}): "
              f"{build['wall_seconds']:.1f}s, artefatos "
              f"{build['target_dir_bytes'] / 2**20:.0f} MiB "
              f"({build['cpu']}, {build['cpus']} CPUs, {build['platform']})")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--actions", action="store_true",
                        help="medir durações dos runs recentes do Actions")
    parser.add_argument("--runs", type=int, default=5,
                        help="runs verdes por workflow (padrão: 5)")
    parser.add_argument("--build", action="store_true",
                        help="build limpo cronometrado de engine-script")
    parser.add_argument("--profile", choices=("dev", "release"),
                        default="dev", help="perfil do build (padrão: dev)")
    parser.add_argument("--keep", action="store_true",
                        help="não apagar o diretório temporário do build")
    parser.add_argument("--json", action="store_true",
                        help="emitir JSON em vez de texto")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs precisa ser >= 1")

    report: dict = {"lockfile": lockfile_surface()}
    if args.actions:
        report["actions"] = actions_durations(args.runs)
    if args.build:
        report["build"] = clean_build(args.profile, args.keep)

    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        print_human(report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
