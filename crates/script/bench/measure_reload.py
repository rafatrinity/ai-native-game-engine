#!/usr/bin/env python3
"""Mede o hot-reload cronometrando as linhas do exemplo `reload_bench`."""

import argparse
import math
import os
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def build() -> Path:
    subprocess.run(
        ["cargo", "build", "--release", "--locked",
         "-p", "engine-script", "--example", "reload_bench"],
        cwd=ROOT, check=True,
    )
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    suffix = ".exe" if os.name == "nt" else ""
    return ROOT / target / "release" / "examples" / f"reload_bench{suffix}"


def cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "desconhecido"


def measure(binary: Path, iterations: int) -> list[float]:
    """Intervalos em ms entre linhas consecutivas."""
    command = [str(binary), str(iterations)]
    with subprocess.Popen(command, stdout=subprocess.PIPE, text=True) as process:
        if not process.stdout.readline().startswith("ready"):
            sys.exit("o exemplo não sinalizou 'ready'")
        samples = []
        previous = time.perf_counter()
        for _ in process.stdout:
            now = time.perf_counter()
            samples.append((now - previous) * 1000)
            previous = now
    if process.returncode != 0 or len(samples) != iterations:
        sys.exit(f"medição incompleta: {len(samples)}/{iterations}")
    return samples


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=100)
    parser.add_argument("--bin", type=Path, help="binário já compilado")
    args = parser.parse_args()
    if args.iterations < 1:
        parser.error("--iterations deve ser positivo")

    samples = sorted(measure(args.bin or build(), args.iterations))
    p95 = samples[math.ceil(len(samples) * 0.95) - 1]
    print(f"Hardware: {cpu_model()}, {os.cpu_count()} CPUs, {platform.platform()}")
    print(f"Mediana / p95 / máximo: {statistics.median(samples):.2f} / "
          f"{p95:.2f} / {samples[-1]:.2f} ms ({len(samples)} reloads)")
    print(f"Threshold: {math.ceil(3 * p95)} ms")


if __name__ == "__main__":
    main()
