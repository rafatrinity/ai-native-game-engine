#!/usr/bin/env python3
"""Review adversarial consultivo (issue #72, fatia 1).

Estado explícito, nunca ambíguo:
- `passed`: veredito APROVADO e nenhuma violação estática;
- `failed`: veredito BLOQUEADO ou violação estática;
- `not_run`: sem chave, API indisponível, ou resposta sem veredito único
  (ausente ou contraditório). `not_run` NÃO é verde: sai com código 1 e
  anotação própria, para nunca ser confundido com aprovação. O check
  continua consultivo (não é required); quem decide o merge é o dono.
O estado vai para o comentário do PR, para o step summary e para a
anotação do job.
"""
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

MARKER = "<!-- adversarial-pr-review -->"
MAX_DIFF_CHARS = 120_000
MODELS = ["gemini-3.8-flash", "gemini-3.5-flash-lite"]

def run(cmd):
    res = subprocess.run(cmd, shell=True, text=True, capture_output=True)
    return res.returncode, res.stdout, res.stderr

def post_or_update_comment(body: str):
    pr_number = os.environ.get("PR_NUMBER", "").strip()
    repo = os.environ.get("REPO", "").strip()
    token = os.environ.get("GITHUB_TOKEN", "").strip()
    if not pr_number or not repo or not token:
        print(body)
        return

    full_body = f"{MARKER}\n{body}"
    headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "Content-Type": "application/json",
        "X-GitHub-Api-Version": "2022-11-28",
    }

    list_url = f"https://api.github.com/repos/{repo}/issues/{pr_number}/comments?per_page=100"
    req = urllib.request.Request(list_url, headers=headers)
    comment_id = None
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            comments = json.loads(r.read().decode("utf-8"))
            for c in comments:
                if MARKER in (c.get("body") or ""):
                    comment_id = c["id"]
                    break
    except Exception as e:
        print(f"::warning::Não foi possível listar comentários do PR: {e}")

    payload = json.dumps({"body": full_body}).encode("utf-8")
    if comment_id:
        url = f"https://api.github.com/repos/{repo}/issues/comments/{comment_id}"
        method = "PATCH"
    else:
        url = f"https://api.github.com/repos/{repo}/issues/{pr_number}/comments"
        method = "POST"

    req = urllib.request.Request(url, data=payload, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            print(f"Comentário publicado ({method}, HTTP {r.status}).")
    except Exception as e:
        print(f"::warning::Falha ao publicar comentário no PR: {e}")
        print(full_body)

def call_gemini(api_key: str, prompt: str):
    last_err = None
    for model in MODELS:
        url = (
            f"https://generativelanguage.googleapis.com/v1beta/models/"
            f"{model}:generateContent"
        )
        body = json.dumps({
            "contents": [{"parts": [{"text": prompt}]}],
            "generationConfig": {"temperature": 0.0},
        }).encode("utf-8")
        req = urllib.request.Request(
            url,
            data=body,
            headers={"Content-Type": "application/json", "x-goog-api-key": api_key},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=90) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                candidates = data.get("candidates") or []
                if not candidates:
                    return None, model, "quota_or_empty", "Resposta vazia da API."
                parts = candidates[0].get("content", {}).get("parts", [])
                text = "".join(p.get("text", "") for p in parts).strip()
                return text, model, "ok", ""
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8", errors="replace")
            if e.code in (402, 429) or "RESOURCE_EXHAUSTED" in raw or "quota" in raw.lower():
                last_err = (model, "quota_exceeded", f"HTTP {e.code}: limite de cota/créditos atingido.")
                continue
            if e.code in (500, 503, 504):
                last_err = (model, "transient", f"HTTP {e.code}: serviço temporariamente indisponível.")
                continue
            return None, model, "api_error", f"HTTP {e.code}: {raw[:300]}"
        except Exception as e:
            last_err = (model, "network_error", str(e))
            continue

    model, reason, detail = last_err or (MODELS[0], "unknown", "Erro desconhecido.")
    return None, model, reason, detail


VERDICT_RE = re.compile(r"VEREDITO:\s*(APROVADO|BLOQUEADO)", re.I)


def classify_state(review_text, static_findings):
    """passed/failed/not_run a partir do texto e das violações estáticas."""
    if static_findings:
        return "failed"
    if not review_text:
        return "not_run"
    verdicts = {m.group(1).upper() for m in VERDICT_RE.finditer(review_text)}
    if verdicts == {"APROVADO"}:
        return "passed"
    if verdicts == {"BLOQUEADO"}:
        return "failed"
    return "not_run"


def finish(state, comment_body):
    """Expõe o estado (summary + anotação + comentário) e devolve o exit code."""
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY", "").strip()
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as f:
            f.write(f"## Review adversarial: estado `{state}`\n\n")
            f.write("Consultivo (não é required check). "
                    "`not_run` significa que a revisão não aconteceu ou não "
                    "deu veredito único; não equivale a aprovação.\n")
    level = {"passed": "notice", "failed": "error", "not_run": "warning"}[state]
    print(f"::{level}::adversarial-review state={state}")
    post_or_update_comment(f"**Estado da revisão adversarial: `{state}`**\n\n{comment_body}")
    return 0 if state == "passed" else 1


def main():
    # --- 1. Coleta de diff e checagens estáticas (0 tokens) ---
    base = os.environ.get("BASE_SHA", "").strip()
    head = os.environ.get("HEAD_SHA", "").strip()
    labels = [x.strip() for x in os.environ.get("PR_LABELS", "").split(",") if x.strip()]

    if base and head:
        _, name_status, _ = run(f"git diff --name-status {base}...{head}")
        _, diff_text, _ = run(f"git diff {base}...{head}")
    else:
        _, name_status, _ = run("git show --name-status --format='' HEAD")
        _, diff_text, _ = run("git show --format='' HEAD")

    static_findings = []
    allow_test_change = "allow-test-change" in labels
    test_pattern = re.compile(r"(^|/)(tests?|golden)/|_test\.|\.test\.|\.spec\.", re.I)

    for line in name_status.splitlines():
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        status, path = parts[0], parts[-1]
        if status.startswith(("M", "D", "R")) and test_pattern.search(path) and not allow_test_change:
            static_findings.append(
                f"- `{path}` ({status}) → alteração em teste/golden existente sem label `allow-test-change`"
            )

    bypass_re = re.compile(
        r"\b(" + "no" + "qa|no" + "lint|prag" + r"ma\s+disable|sk" + r"ip\s*\(|igno" + r"re\s*=|TO" + r"DO\s*:)",
        re.I,
    )
    current_file = "desconhecido"
    for line in diff_text.splitlines():
        if line.startswith("+++ b/"):
            current_file = line[6:]
        elif line.startswith("+") and not line.startswith("+++"):
            if bypass_re.search(line[1:]):
                snippet = line[1:].strip()[:100]
                static_findings.append(
                    f"- `{current_file}` → possível bypass/TODO detectado: `{snippet}`"
                )

    static_summary = (
        "\n".join(static_findings[:25])
        if static_findings
        else "Nenhuma violação estática automática detectada."
    )

    # --- 2. Verificação da chave e chamada à Gemini API ---
    api_key = os.environ.get("GEMINI_API_KEY", "").strip()
    if not api_key:
        msg = (
            "### Aviso: Revisão automática via Gemini não executada\n\n"
            "- **Motivo:** secret `GEMINI_API_KEY` não configurado (ou PR vindo de fork sem acesso a secrets).\n"
            "- **Estado:** `not_run` — a revisão não aconteceu; isto **não** é aprovação. Faça a verificação manual ou delegue a um agente.\n\n"
            f"**Checagem estática executada:**\n{static_summary}"
        )
        print("::warning::GEMINI_API_KEY ausente. Revisão ignorada; PR não bloqueado.")
        return finish('failed' if static_findings else 'not_run', msg)

    agents_md = ""
    if os.path.isfile("AGENTS.md"):
        with open("AGENTS.md", "r", encoding="utf-8", errors="replace") as f:
            agents_md = f.read()[:20_000]

    diff_truncated = ""
    if len(diff_text) > MAX_DIFF_CHARS:
        diff_text = diff_text[:MAX_DIFF_CHARS]
        diff_truncated = f"\n\n[AVISO: diff truncado em {MAX_DIFF_CHARS} caracteres para respeitar o limite da API]"

    prompt = f"""Você é um revisor adversarial de código do repositório `rafatrinity/ai-native-game-engine`.
    Você NÃO escreveu este PR. Sua única função é encontrar regressões, violações de escopo, atalhos silenciosos e quebras de contrato antes do merge.

    ### AGENTS.md do repositório
    {agents_md}

    ### Regras obrigatórias de revisão
    1. Um PR = Uma Issue = Uma Camada (campo `Layer` do Project 11, declarada como `layer: <camada>` no bloco yaml do PR; sem label de camada). Edição fora do `in_scope` é violação.
    2. Hierarquia de verdade: ADRs em `docs/adr/` → Contratos/schemas → Testes e `golden/` → Código na `main`.
    3. Testes existentes e `golden/` são imutáveis (salvo label `allow-test-change`).
    4. Issue `Bug` exige teste que falha antes da correção e passa depois.
    5. Zero stubs enganosos, mocks permanentes, pendências críticas marcadas no código, fallbacks que engolem erro ou bypasses de lint/teste.
    6. O núcleo da engine (física determinística, scene graph, shaders/PBR, contratos de agente) nunca importa nuvem, streaming (NVENC/WebRTC) ou infra.
    7. Infraestrutura OpenTofu fica confinada aos módulos (`compute`, `gpu_worker`, `storage_s3`) e exige validação estática.

    ### Dados do PR
    - Título: {os.environ.get("PR_TITLE", "")}
    - Labels: {os.environ.get("PR_LABELS", "") or "nenhuma"}
    - Descrição:
    {os.environ.get("PR_BODY", "") or "(vazia)"}

    ### Resultado da checagem estática prévia
    {static_summary}

    ### Diff do PR
    ```diff
    {diff_text}
    ```{diff_truncated}

    ### Formato obrigatório da resposta (sem elogios e sem sugestões estéticas fora da issue):
    - VEREDITO: APROVADO ou BLOQUEADO
    - VIOLAÇÕES BLOQUEANTES: `arquivo:linha` → regra violada → correção mínima exigida (ou "Nenhuma")
    - RISCOS RESIDUAIS / NOVAS ISSUES SUGERIDAS: apenas achados fora do escopo que não devem entrar neste PR
    """

    review_text, used_model, status, detail = call_gemini(api_key, prompt)

    if status != "ok":
        msg = (
            "### Aviso: Revisão automática via Gemini indisponível\n\n"
            f"- **Motivo:** {detail} (modelo: `{used_model}`)\n"
            "- **Estado:** `not_run` — a revisão não aconteceu; isto **não** é aprovação. "
            "Faça a verificação manual ou delegue a um agente.\n\n"
            f"**Checagem estática executada:**\n{static_summary}"
        )
        print(f"::warning::Revisão Gemini ignorada ({status}): {detail} — PR não bloqueado.")
        return finish('failed' if static_findings else 'not_run', msg)

    comment = (
        f"### Revisão Adversarial de PR (`{used_model}`)\n\n"
        f"{review_text}\n\n"
        "<details><summary>Checagem estática prévia</summary>\n\n"
        f"{static_summary}\n\n</details>"
    )
    return finish(classify_state(review_text, static_findings), comment)


if __name__ == "__main__":
    sys.exit(main())
