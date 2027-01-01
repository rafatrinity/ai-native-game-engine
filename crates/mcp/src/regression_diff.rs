//! `regression_diff` (Fase 1, fatia 3 da #91): compara PNGs baseline
//! (golden) × candidato pelo gate visual CPU de `engine-render`, sem
//! GPU e sem ampliar o schema v1 congelado.
//!
//! Convenções documentadas (o schema não as expressa; contrato completo
//! em `docs/architecture/03-mcp-contract.md`): `baseline_ref` e
//! `candidate_ref` são **diretórios relativos dentro do projeto**
//! (não ref Git nem `ir_hash` nesta fatia), sem `..`, sem symlink em
//! nenhum componente e com o charset de `relativePath` do IR v1;
//! `candidate_ref` ausente é `artifacts/render` (saída do
//! `render_capture`) e esse diretório ainda não existir não é erro de
//! ferramenta — é o lado candidato vazio. Ref explícita inexistente ou
//! que não é diretório é erro de ferramenta estável. Cada teste é o
//! arquivo `<test_id>.png` nos dois diretórios (sem recursão; outros
//! arquivos são ignorados); `tests` ausente/vazio é a união ordenada
//! dos stems `.png` dos dois lados. Pareamento por cena (#97): stem
//! `<scene>-<pass>-<hash16>` (artefato endereçado por conteúdo do
//! `render_capture`, pass em `color`/`albedo`/`normal`/`depth`)
//! canonicaliza para o teste `<scene>-<pass>` quando o alias estável
//! `<scene>-<pass>.png` existe num dos lados — o
//! candidato comparado é sempre o alias (captura mais recente da
//! cena) — sem alias no candidato, `REGRESSION_CANDIDATE_MISSING`,
//! nunca fallback para o artefato por conteúdo — e o baseline é o
//! alias ou, sem ele, o arquivo por conteúdo nomeado. Assim artefato antigo nunca aprova cena mudada: a
//! mudança reprova por SSIM, no explícito e no automático. Sem alias
//! em nenhum lado, o pareamento é o `<test_id>.png` literal. PNG cujo stem não é `stableId`
//! não pode virar resultado: vira diagnóstico de erro agregado e
//! reprova a chamada (fail-closed, nunca descarte silencioso).
//!
//! Gate: limiares fixos do baseline v2 do C1
//! (`min_mean_luma=0,01`, `min_ssim=0,98`,
//! `min_worst_block_ssim=0,98`), via `evaluate_windowed` de
//! `engine-render` sobre candidato × baseline — nunca rebaixados por
//! request. O `ssim` da resposta é o `mean_ssim` janela/canal
//! grampeado em `[0, 1]`; pior bloco, canal e métrica reprovada vão
//! em `details` do diagnóstico do resultado. `lpips` e
//! `state_hash_match` são omitidos: não são medidos nesta fatia e
//! nunca são inventados. Só o subconjunto PNG do encoder da engine
//! (RGBA 8-bit, filtro 0, zlib stored — o que `render_capture` e o
//! golden produzem) é decodificável; PNG fora dele é `error` do
//! teste, não sucesso fingido. `budget` é trivialmente atendido:
//! custo e minutos de GPU do caminho CPU são zero (como no
//! `render_capture`).
//!
//! Status: `passed`/`failed` pelo gate; `error` para arquivo ausente
//! num lado, PNG inválido, dimensões divergentes, symlink/não-regular
//! e limites excedidos, sempre com diagnóstico estável. `passed`
//! geral exige ao menos um teste e todos `passed` (zero testes é
//! `passed: false` + `REGRESSION_NO_TESTS`, fail-closed).
//!
//! Limites e deadline: até [`MAX_TESTS`] testes (excesso é erro
//! estável, sem truncar em silêncio), arquivo PNG de até
//! [`MAX_PNG_BYTES`] bytes, dimensões de até [`MAX_AXIS_PIXELS`] por
//! eixo e [`MAX_PIXELS`] pixels (conferidos no IHDR antes do decode
//! e de novo no frame decodificado), trabalho total limitado antes
//! de decodificar ([`MAX_TOTAL_PIXELS`] pixels somados dos dois
//! lados e [`MAX_TOTAL_BYTES`] bytes de arquivo, por sondagem de
//! cabeçalho/tamanho). O deadline efetivo é
//! `min(timeout_ms, 30 s, restante da chamada)`, checado
//! cooperativamente na carga, na listagem, entre testes, na leitura
//! em blocos e **dentro** do decode e do SSIM via checkpoints de
//! `engine-render` (`decode_png_cancellable`/
//! `evaluate_windowed_cancellable`; o núcleo não lê relógio).
//! Deadline vencido é `INTERNAL_TIMEOUT` sem resultado parcial
//! fingido. Só a luminância média de um frame (limitado pelos tetos
//! de pixels) é unidade não-interrompível, com checkpoint antes.
//!
//! Modelo de ameaça: servidor local single-writer, sem lock entre
//! processos; mutação concorrente do workspace durante a chamada
//! (trocar diretório/arquivo por symlink entre validação e leitura —
//! janela TOCTOU) está fora do modelo, como no `shader_check` e no
//! `render_capture` (contrato em
//! `docs/architecture/03-mcp-contract.md`).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use engine_render::{
    decode_png_cancellable, evaluate_windowed_cancellable, ssim_windowed_cancellable,
    GateThresholds, PngError, Rgba8Frame,
};
use serde_json::{json, Value};

use super::{load_project, Deadline, ToolError, DEFAULT_TIMEOUT};

/// Teto de testes por chamada (união ou lista explícita).
const MAX_TESTS: usize = 256;
/// Teto de entradas listadas em cada diretório ref (união).
const MAX_REF_ENTRIES: usize = 10_000;
/// Teto de bytes de cada arquivo PNG (como o artefato do
/// `render_capture`).
const MAX_PNG_BYTES: u64 = 36 * 1024 * 1024;
/// Teto de pixels por eixo de cada frame.
const MAX_AXIS_PIXELS: u32 = 4_096;
/// Teto de pixels totais de cada frame (4096×2048).
const MAX_PIXELS: u64 = 8_388_608;
/// Teto de trabalho: pixels somados (baseline + candidato) de todos
/// os testes, sondados pelo IHDR antes de qualquer decode.
const MAX_TOTAL_PIXELS: u64 = 268_435_456;
/// Teto de trabalho: bytes de arquivo somados dos dois lados de
/// todos os testes, sondados por metadata antes de qualquer leitura.
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// `candidate_ref` default: saída do `render_capture`.
const DEFAULT_CANDIDATE_REF: &str = "artifacts/render";
/// Limiares fixos do gate C1 (baseline v2); request não os altera.
const THRESHOLDS: GateThresholds = GateThresholds {
    min_mean_luma: 0.01,
    min_ssim: 0.98,
    min_worst_block_ssim: 0.98,
};

/// Diagnóstico no formato de `error.schema.json`, para as listas
/// `diagnostics` da resposta e de cada resultado. `retryable` nasce
/// `false`; quem pode ser repetido passa por [`retryable`].
fn diagnostic(
    code: &str,
    severity: &str,
    file: Option<&str>,
    json_pointer: Option<&str>,
    message: String,
    suggestion: &str,
    details: Option<Value>,
) -> Value {
    let mut value = json!({
        "code": code,
        "severity": severity,
        "file": file,
        "line": Value::Null,
        "json_pointer": json_pointer,
        "message": message,
        "suggestion": suggestion,
        "retryable": false,
    });
    if let Some(details) = details {
        value["details"] = details;
    }
    value
}

/// Marca um diagnóstico como repetível (falha transitória de IO).
fn retryable(mut value: Value) -> Value {
    value["retryable"] = json!(true);
    value
}

/// `stableId` do IR v1: `^[a-z][a-z0-9_-]{0,63}$`.
fn valid_stable_id(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_lowercase())
        && value.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Valor utilizável no campo `file` do erro (`relativePath` do IR v1:
/// sem barra inicial, sem segmento `..`, charset fechado). Fora disso
/// o campo vai `null` em vez de invalidar o erro inteiro.
fn valid_file_field(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('/')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && !value.split('/').any(|segment| segment == "..")
}

fn path_unsafe(field: &str, value: &str, detail: &str) -> ToolError {
    let mut error = ToolError::new(
        "REGRESSION_PATH_UNSAFE",
        format!("{field} inseguro ({detail}): {value}"),
        Some("Use um diretório relativo dentro do projeto, sem '..', sem symlink e com o charset de relativePath."),
    )
    .pointer(format!("/{field}"));
    if valid_file_field(value) {
        error = error.file(value.to_owned());
    }
    error
}

/// Um lado da comparação (baseline ou candidato) já resolvido.
struct Side {
    /// Nome do lado nos diagnósticos: `baseline` ou `candidate`.
    name: &'static str,
    /// Prefixo de exibição normalizado (`""` = raiz do projeto).
    display_prefix: String,
    /// Diretório canonicalizado contido na raiz; `None` só para o
    /// candidato default ainda inexistente (lado vazio).
    dir: Option<PathBuf>,
    /// JSON Pointer do campo da request que nomeou o lado.
    pointer: &'static str,
}

impl Side {
    fn file_display(&self, test_id: &str) -> String {
        if self.display_prefix.is_empty() {
            format!("{test_id}.png")
        } else {
            format!("{}/{test_id}.png", self.display_prefix)
        }
    }
}

/// Plano de um teste já pareado: id reportado e arquivo de cada lado
/// (podem diferir no pareamento por cena, #97).
struct TestPlan {
    id: String,
    baseline_id: String,
    candidate_id: String,
}

/// Alias estável de cena/pass de um stem endereçado por conteúdo
/// (`<scene>-<pass>-<hash16>` → `<scene>-<pass>`, pass produzido pelo
/// `render_capture`); `None` fora do padrão.
fn scene_alias(stem: &str) -> Option<String> {
    let (head, hash) = stem.rsplit_once('-')?;
    let pass = ["color", "albedo", "normal", "depth"]
        .into_iter()
        .find(|pass| head.ends_with(&format!("-{pass}")) && head.len() > pass.len() + 1);
    if hash.len() == 16
        && hash
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        && pass.is_some()
    {
        Some(head.to_owned())
    } else {
        None
    }
}

fn side_has_png(side: &Side, stem: &str) -> bool {
    side.dir
        .as_ref()
        .is_some_and(|dir| fs::symlink_metadata(dir.join(format!("{stem}.png"))).is_ok())
}

/// Pareia um id pedido/descoberto com os arquivos dos dois lados.
/// Com alias presente num dos lados, o candidato é sempre o alias
/// (captura mais recente) — sem alias no candidato, o resultado é
/// `REGRESSION_CANDIDATE_MISSING`, nunca fallback para o artefato
/// antigo por conteúdo (falso verde, #97).
fn plan_test(baseline: &Side, candidate: &Side, test_id: &str) -> TestPlan {
    if let Some(alias) = scene_alias(test_id) {
        let baseline_alias = side_has_png(baseline, &alias);
        let candidate_alias = side_has_png(candidate, &alias);
        if baseline_alias || candidate_alias {
            return TestPlan {
                baseline_id: if baseline_alias {
                    alias.clone()
                } else {
                    test_id.to_owned()
                },
                candidate_id: alias.clone(),
                id: alias,
            };
        }
    }
    TestPlan {
        id: test_id.to_owned(),
        baseline_id: test_id.to_owned(),
        candidate_id: test_id.to_owned(),
    }
}

/// Deduplica planos pelo id reportado (alias + artefatos por conteúdo
/// da mesma cena viram um teste), preferindo o plano cujo candidato é
/// o alias estável.
fn dedupe_plans(plans: Vec<TestPlan>) -> Vec<TestPlan> {
    let mut out: Vec<TestPlan> = Vec::new();
    for plan in plans {
        match out.iter_mut().find(|existing| existing.id == plan.id) {
            Some(existing) => {
                // Funde os lados: alias no candidato, arquivo por
                // conteúdo no baseline (e vice-versa).
                if existing.candidate_id != existing.id && plan.candidate_id == plan.id {
                    existing.candidate_id = plan.candidate_id;
                }
                if existing.baseline_id == existing.id && plan.baseline_id != plan.id {
                    existing.baseline_id = plan.baseline_id;
                }
            }
            None => out.push(plan),
        }
    }
    out
}

/// Resolve um ref (diretório relativo) dentro da raiz do projeto
/// recusando traversal e symlink em qualquer componente (mesma
/// postura do `shader_check`). Ref explícita (`required`) inexistente
/// é erro de ferramenta; o candidato default ausente é lado vazio.
fn resolve_side(
    root: &Path,
    name: &'static str,
    field: &'static str,
    value: &str,
    required: bool,
) -> Result<Side, ToolError> {
    let relative = Path::new(value);
    if value.is_empty()
        || value.contains('\\')
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        || relative.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(path_unsafe(field, value, "relativo sem '..'"));
    }
    let mut current = root.to_path_buf();
    // Prefixo de exibição de todos os componentes, mesmo se um
    // intermediário ainda não existe (candidato default): o caminho
    // nomeado nos diagnósticos é o ref inteiro, não o trecho andado.
    let display_prefix = relative
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    for component in relative.components() {
        let Component::Normal(part) = component else {
            continue; // CurDir não muda o caminho.
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(path_unsafe(field, value, "componente symlink"));
            }
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(path_unsafe(field, value, "componente não é diretório")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if required {
                    let mut error = ToolError::new(
                        "REGRESSION_REF_NOT_FOUND",
                        format!("{field} não existe no projeto: {value}"),
                        Some("Verifique o diretório em relação à raiz do projeto."),
                    )
                    .pointer(format!("/{field}"));
                    if valid_file_field(value) {
                        error = error.file(value.to_owned());
                    }
                    return Err(error);
                }
                return Ok(Side {
                    name,
                    display_prefix: display_prefix.clone(),
                    dir: None,
                    pointer: "/candidate_ref",
                });
            }
            Err(e) => return Err(super::io_error(e)),
        }
    }
    let canonical = current.canonicalize().map_err(super::io_error)?;
    if !canonical.starts_with(root) {
        return Err(path_unsafe(field, value, "resolve para fora do projeto"));
    }
    Ok(Side {
        name,
        display_prefix: display_prefix.clone(),
        dir: Some(canonical),
        pointer: if field == "baseline_ref" {
            "/baseline_ref"
        } else {
            "/candidate_ref"
        },
    })
}

/// Stems `.png` válidos de um lado e nomes `.png` com stem inválido
/// (para diagnóstico agregado). Sem recursão; qualquer entrada
/// `*.png` conta, inclusive symlink/diretório — o erro dela aparece
/// no resultado do teste, nunca some na listagem.
fn list_png_stems(
    side: &Side,
    deadline: &Deadline,
) -> Result<(BTreeSet<String>, Vec<String>), ToolError> {
    let mut stems = BTreeSet::new();
    let mut invalid = Vec::new();
    let Some(dir) = &side.dir else {
        return Ok((stems, invalid));
    };
    let mut entries = 0usize;
    for entry in fs::read_dir(dir).map_err(super::io_error)? {
        deadline.check()?;
        entries += 1;
        if entries > MAX_REF_ENTRIES {
            return Err(ToolError::new(
                "REGRESSION_REF_TOO_LARGE",
                format!(
                    "Diretório {} excede o teto de {MAX_REF_ENTRIES} entradas da listagem.",
                    side.display_prefix
                ),
                Some("Aponte o ref para um diretório só com os PNGs dos testes."),
            )
            .pointer(side.pointer));
        }
        let entry = entry.map_err(super::io_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".png") else {
            continue;
        };
        if valid_stable_id(stem) {
            stems.insert(stem.to_owned());
        } else {
            invalid.push(name);
        }
    }
    invalid.sort();
    Ok((stems, invalid))
}

/// Dimensões do IHDR se o arquivo começa com assinatura + chunk IHDR;
/// `None` deixa o decode nomear o erro. É a sondagem que limita
/// dimensões/trabalho antes de decodificar.
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 33
        || bytes[..8] != SIGNATURE
        || bytes[8..12] != 13u32.to_be_bytes()
        || &bytes[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn dimensions_too_large(width: u32, height: u32) -> bool {
    width > MAX_AXIS_PIXELS
        || height > MAX_AXIS_PIXELS
        || u64::from(width) * u64::from(height) > MAX_PIXELS
}

/// Sondagem de trabalho de um lado de um teste: bytes do arquivo
/// (metadata) e pixels do IHDR dentro dos tetos. Arquivo
/// ausente/inseguro/inválido sonda zero — o erro dele é diagnosticado
/// na fase de leitura, sem gastar decode.
fn probe_side(side: &Side, test_id: &str) -> (u64, u64) {
    let Some(dir) = &side.dir else {
        return (0, 0);
    };
    let path = dir.join(format!("{test_id}.png"));
    let Ok(metadata) = fs::symlink_metadata(&path) else {
        return (0, 0);
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return (0, 0);
    }
    let bytes = metadata.len();
    let mut header = [0u8; 33];
    let pixels = File::open(&path)
        .and_then(|mut file| file.read_exact(&mut header))
        .ok()
        .and_then(|()| png_dimensions(&header))
        .filter(|(width, height)| !dimensions_too_large(*width, *height))
        .map_or(0, |(width, height)| u64::from(width) * u64::from(height));
    (bytes, pixels)
}

/// Teto de trabalho total, conferido antes de qualquer decode.
fn check_work_totals(total_pixels: u64, total_bytes: u64) -> Result<(), ToolError> {
    if total_pixels > MAX_TOTAL_PIXELS || total_bytes > MAX_TOTAL_BYTES {
        return Err(ToolError::new(
            "REGRESSION_WORK_TOO_LARGE",
            format!(
                "Trabalho de {total_pixels} pixels e {total_bytes} bytes excede os tetos de {MAX_TOTAL_PIXELS} pixels e {MAX_TOTAL_BYTES} bytes por chamada."
            ),
            Some("Divida os testes em chamadas menores (campo tests)."),
        )
        .pointer("/tests"));
    }
    Ok(())
}

/// Resultado da carga de um lado de um teste.
enum SideLoad {
    Frame(Rgba8Frame),
    Missing,
    /// Diagnóstico pronto para o resultado `error` do teste.
    Failed(Value),
}

fn too_large_diagnostic(side: &Side, test_id: &str, message: String, details: Value) -> Value {
    diagnostic(
        "REGRESSION_IMAGE_TOO_LARGE",
        "error",
        Some(&side.file_display(test_id)),
        None,
        message,
        "Recapture em até 4096 por eixo e 8388608 pixels, com PNG de até 36 MiB.",
        Some(details),
    )
}

/// Erro de timeout da chamada para cancelamento por checkpoint: reusa
/// o `check` do deadline (que já venceu); se ele ainda não venceu por
/// corrida de relógio, o timeout é reportado do mesmo jeito.
fn deadline_error(deadline: &Deadline) -> ToolError {
    match deadline.check() {
        Err(error) => error,
        Ok(()) => ToolError::new(
            "INTERNAL_TIMEOUT",
            "A chamada excedeu o deadline e foi cancelada durante a comparação.",
            Some("Reduza os testes ou aumente timeout_ms."),
        ),
    }
}

/// Carrega e decodifica um lado de um teste com todos os tetos.
/// Só deadline vencido aborta a chamada (`Err`); o resto é
/// diagnóstico do teste.
fn load_side(side: &Side, test_id: &str, deadline: &Deadline) -> Result<SideLoad, ToolError> {
    let display = side.file_display(test_id);
    let Some(dir) = &side.dir else {
        return Ok(SideLoad::Missing);
    };
    let path = dir.join(format!("{test_id}.png"));
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SideLoad::Missing),
        Err(e) => {
            return Ok(SideLoad::Failed(retryable(diagnostic(
                "INTERNAL_IO_ERROR",
                "error",
                Some(&display),
                None,
                format!("Falha ao acessar o PNG {} de '{test_id}': {e}", side.name),
                "Verifique permissões de leitura do projeto.",
                Some(json!({ "side": side.name })),
            ))));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Ok(SideLoad::Failed(diagnostic(
            "REGRESSION_PATH_UNSAFE",
            "error",
            Some(&display),
            None,
            format!(
                "PNG {} de '{test_id}' é symlink ou não é arquivo regular; recusado sem seguir o link.",
                side.name
            ),
            "Substitua por arquivo regular dentro do projeto.",
            Some(json!({ "side": side.name })),
        )));
    }
    if metadata.len() > MAX_PNG_BYTES {
        return Ok(SideLoad::Failed(too_large_diagnostic(
            side,
            test_id,
            format!(
                "PNG {} de '{test_id}' tem {} bytes, acima do teto de {MAX_PNG_BYTES}.",
                side.name,
                metadata.len()
            ),
            json!({ "side": side.name, "bytes": metadata.len(), "max_bytes": MAX_PNG_BYTES }),
        )));
    }
    // Leitura em blocos com checkpoint entre eles e teto revalidado:
    // arquivo que cresceu após o metadata também é recusado sem
    // leitura integral além do teto.
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(e) => {
            return Ok(SideLoad::Failed(retryable(diagnostic(
                "INTERNAL_IO_ERROR",
                "error",
                Some(&display),
                None,
                format!("Falha ao abrir o PNG {} de '{test_id}': {e}", side.name),
                "Verifique permissões de leitura do projeto.",
                Some(json!({ "side": side.name })),
            ))));
        }
    };
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        deadline.check()?;
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) => {
                return Ok(SideLoad::Failed(retryable(diagnostic(
                    "INTERNAL_IO_ERROR",
                    "error",
                    Some(&display),
                    None,
                    format!("Falha ao ler o PNG {} de '{test_id}': {e}", side.name),
                    "Verifique permissões de leitura do projeto.",
                    Some(json!({ "side": side.name })),
                ))));
            }
        };
        if (bytes.len() + read) as u64 > MAX_PNG_BYTES {
            return Ok(SideLoad::Failed(too_large_diagnostic(
                side,
                test_id,
                format!(
                    "PNG {} de '{test_id}' excede o teto de {MAX_PNG_BYTES} bytes durante a leitura.",
                    side.name
                ),
                json!({ "side": side.name, "max_bytes": MAX_PNG_BYTES }),
            )));
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    // Dimensões do IHDR antes do decode: frame gigante é recusado
    // sem alocar nem decodificar.
    if let Some((width, height)) = png_dimensions(&bytes) {
        if dimensions_too_large(width, height) {
            return Ok(SideLoad::Failed(too_large_diagnostic(
                side,
                test_id,
                format!(
                    "PNG {} de '{test_id}' tem {width}x{height}, acima do teto de {MAX_AXIS_PIXELS} por eixo e {MAX_PIXELS} pixels.",
                    side.name
                ),
                json!({ "side": side.name, "width": width, "height": height }),
            )));
        }
    }
    deadline.check()?;
    let frame = match decode_png_cancellable(&bytes, &mut || deadline.check().is_ok()) {
        Ok(frame) => frame,
        Err(PngError::Cancelled) => return Err(deadline_error(deadline)),
        Err(error) => {
            return Ok(SideLoad::Failed(diagnostic(
                "REGRESSION_INVALID_PNG",
                "error",
                Some(&display),
                None,
                format!(
                    "PNG {} de '{test_id}' inválido ou fora do subconjunto RGBA 8-bit stored do encoder da engine: {error}.",
                    side.name
                ),
                "Gere o PNG com render_capture (ou o encoder da engine) e tente de novo.",
                Some(json!({ "side": side.name, "png_error": error.to_string() })),
            )));
        }
    };
    // Revalida os tetos no frame decodificado: IHDR fora do primeiro
    // chunk escaparia da sondagem, mas não desta conferência (o
    // decode em si já é limitado pelos tetos de bytes do arquivo).
    if dimensions_too_large(frame.width, frame.height) {
        return Ok(SideLoad::Failed(too_large_diagnostic(
            side,
            test_id,
            format!(
                "PNG {} de '{test_id}' decodifica para {}x{}, acima do teto de {MAX_AXIS_PIXELS} por eixo e {MAX_PIXELS} pixels.",
                side.name, frame.width, frame.height
            ),
            json!({ "side": side.name, "width": frame.width, "height": frame.height }),
        )));
    }
    Ok(SideLoad::Frame(frame))
}

fn result(test_id: &str, status: &str, ssim: Option<f64>, diagnostics: Vec<Value>) -> Value {
    let mut value = json!({
        "test_id": test_id,
        "status": status,
        "diagnostics": diagnostics,
    });
    if let Some(ssim) = ssim {
        // Schema exige [0, 1]; mean_ssim pode ser negativo em troca
        // extrema — grampeia sem esconder o valor bruto, que vai em
        // details do diagnóstico.
        value["ssim"] = json!(ssim.clamp(0.0, 1.0));
    }
    value
}

fn thresholds_details() -> Value {
    json!({
        "min_mean_luma": THRESHOLDS.min_mean_luma,
        "min_ssim": THRESHOLDS.min_ssim,
        "min_worst_block_ssim": THRESHOLDS.min_worst_block_ssim,
    })
}

/// Compara um teste: carrega os dois lados e aplica o gate C1.
/// Só deadline vencido aborta a chamada (`Err`).
fn run_test(
    baseline: &Side,
    candidate: &Side,
    plan: &TestPlan,
    deadline: &Deadline,
) -> Result<Value, ToolError> {
    let test_id = plan.id.as_str();
    let baseline_load = load_side(baseline, &plan.baseline_id, deadline)?;
    deadline.check()?;
    let candidate_load = load_side(candidate, &plan.candidate_id, deadline)?;
    deadline.check()?;
    let (baseline_frame, candidate_frame) = match (baseline_load, candidate_load) {
        (SideLoad::Frame(b), SideLoad::Frame(c)) => (b, c),
        (baseline_load, candidate_load) => {
            let mut diagnostics = Vec::new();
            for (side, load, code, side_id) in [
                (
                    baseline,
                    baseline_load,
                    "REGRESSION_BASELINE_MISSING",
                    plan.baseline_id.as_str(),
                ),
                (
                    candidate,
                    candidate_load,
                    "REGRESSION_CANDIDATE_MISSING",
                    plan.candidate_id.as_str(),
                ),
            ] {
                match load {
                    SideLoad::Frame(_) => {}
                    SideLoad::Missing => diagnostics.push(diagnostic(
                        code,
                        "error",
                        Some(&side.file_display(side_id)),
                        None,
                        format!("PNG {} de '{test_id}' ausente.", side.name),
                        "Gere o arquivo <test_id>.png nos dois diretórios ou ajuste tests/refs.",
                        Some(json!({ "side": side.name })),
                    )),
                    SideLoad::Failed(d) => diagnostics.push(d),
                }
            }
            return Ok(result(test_id, "error", None, diagnostics));
        }
    };
    if baseline_frame.width != candidate_frame.width
        || baseline_frame.height != candidate_frame.height
    {
        return Ok(result(
            test_id,
            "error",
            None,
            vec![diagnostic(
                "REGRESSION_DIMENSION_MISMATCH",
                "error",
                Some(&candidate.file_display(&plan.candidate_id)),
                None,
                format!(
                    "Dimensões divergentes em '{test_id}': baseline {}x{} × candidato {}x{}.",
                    baseline_frame.width,
                    baseline_frame.height,
                    candidate_frame.width,
                    candidate_frame.height
                ),
                "Recapture baseline e candidato na mesma resolução.",
                Some(json!({
                    "baseline": { "width": baseline_frame.width, "height": baseline_frame.height },
                    "candidate": { "width": candidate_frame.width, "height": candidate_frame.height },
                })),
            )],
        ));
    }
    deadline.check()?;
    match evaluate_windowed_cancellable(&candidate_frame, &baseline_frame, THRESHOLDS, &mut || {
        deadline.check().is_ok()
    }) {
        Ok(evidence) => Ok(result(
            test_id,
            "passed",
            Some(evidence.ssim),
            vec![diagnostic(
                "REGRESSION_GATE_PASSED",
                "info",
                Some(&candidate.file_display(&plan.candidate_id)),
                None,
                format!("Gate visual C1 aprovado para '{test_id}'."),
                "Nenhuma ação necessária.",
                Some(json!({
                    "mean_ssim": evidence.ssim,
                    "worst_block_ssim": evidence.worst_block_ssim,
                    "worst_block": [evidence.worst_block.0, evidence.worst_block.1],
                    "worst_channel": evidence.worst_channel,
                    "mean_luma": evidence.mean_luma,
                    "thresholds": thresholds_details(),
                })),
            )],
        )),
        Err(failure) if failure.metric == "cancelled" => Err(deadline_error(deadline)),
        Err(failure) => {
            // O gate nomeia a métrica reprovada mas não devolve o
            // relatório; o SSIM é medido de novo (cancelável) para a
            // resposta trazer mean/pior bloco reais, nunca inventados.
            deadline.check()?;
            let report = match ssim_windowed_cancellable(
                &candidate_frame,
                &baseline_frame,
                &mut || deadline.check().is_ok(),
            ) {
                Ok(report) => report,
                Err(f) if f.metric == "cancelled" => return Err(deadline_error(deadline)),
                Err(f) => {
                    return Ok(result(
                        test_id,
                        "error",
                        None,
                        vec![diagnostic(
                            "REGRESSION_DIMENSION_MISMATCH",
                            "error",
                            Some(&candidate.file_display(&plan.candidate_id)),
                            None,
                            format!(
                                "Gate recusou '{test_id}' por {} (valor {}, limiar {}).",
                                f.metric, f.value, f.threshold
                            ),
                            "Recapture baseline e candidato na mesma resolução.",
                            Some(
                                json!({ "metric": f.metric, "value": f.value, "threshold": f.threshold }),
                            ),
                        )],
                    ));
                }
            };
            let code = match failure.metric {
                "black_frame" => "REGRESSION_BLACK_FRAME",
                _ => "REGRESSION_SSIM_BELOW_THRESHOLD",
            };
            Ok(result(
                test_id,
                "failed",
                Some(report.mean_ssim),
                vec![diagnostic(
                    code,
                    "error",
                    Some(&candidate.file_display(&plan.candidate_id)),
                    None,
                    format!(
                        "Gate visual C1 reprovou '{test_id}': {} = {} abaixo do limiar {}.",
                        failure.metric, failure.value, failure.threshold
                    ),
                    "Inspecione o pior bloco/canal em details; corrija a cena ou atualize o golden com revisão explícita.",
                    Some(json!({
                        "metric": failure.metric,
                        "value": failure.value,
                        "threshold": failure.threshold,
                        "mean_ssim": report.mean_ssim,
                        "worst_block_ssim": report.worst_block_ssim,
                        "worst_block": [report.worst_block.0, report.worst_block.1],
                        "worst_channel": report.worst_channel,
                        "mean_luma": candidate_frame.mean_luma(),
                        "thresholds": thresholds_details(),
                    })),
                )],
            ))
        }
    }
}

/// Lista explícita de testes da request, validada; `None` quando
/// ausente/vazia (união dos diretórios).
fn explicit_tests(request: &Value) -> Result<Option<Vec<String>>, ToolError> {
    let Some(value) = request.get("tests") else {
        return Ok(None);
    };
    let invalid = || {
        ToolError::new(
            "REGRESSION_INVALID_TEST_ID",
            "tests deve ser uma lista de stableId únicos.",
            Some("Use IDs ^[a-z][a-z0-9_-]{0,63}$, sem duplicar."),
        )
        .pointer("/tests")
    };
    let items = value.as_array().ok_or_else(invalid)?;
    if items.len() > MAX_TESTS {
        return Err(ToolError::new(
            "REGRESSION_TOO_MANY_TESTS",
            format!(
                "{} testes excedem o teto de {MAX_TESTS} por chamada.",
                items.len()
            ),
            Some("Divida os testes em chamadas menores."),
        )
        .pointer("/tests"));
    }
    let mut seen = BTreeSet::new();
    let mut tests = Vec::new();
    for item in items {
        let Some(test_id) = item.as_str().filter(|id| valid_stable_id(id)) else {
            return Err(invalid());
        };
        if !seen.insert(test_id.to_owned()) {
            return Err(invalid());
        }
        tests.push(test_id.to_owned());
    }
    Ok(if tests.is_empty() { None } else { Some(tests) })
}

pub(super) fn regression_diff(request: &Value, deadline: &Deadline) -> Result<Value, ToolError> {
    // Deadline efetivo da comparação: min(timeout_ms, 30 s, restante).
    let capped = deadline.capped(DEFAULT_TIMEOUT);
    let deadline = &capped;
    deadline.check()?;
    let project_path = request
        .get("project_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("IR_INVALID_PROJECT_PATH", "project_path ausente.", None))?;
    let baseline_ref = request
        .get("baseline_ref")
        .and_then(Value::as_str)
        .ok_or_else(|| path_unsafe("baseline_ref", "", "ausente"))?;
    let candidate_ref = match request.get("candidate_ref") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| path_unsafe("candidate_ref", "", "não é string"))?,
        ),
    };
    let explicit = explicit_tests(request)?;

    // Projeto inválido é erro de ferramenta, pelo mesmo caminho das
    // outras leituras: carrega/valida e devolve o primeiro diagnóstico
    // de erro antes de qualquer comparação.
    let loaded = load_project(project_path, deadline)?;
    deadline.check()?;
    if let Some(d) = loaded
        .diagnostics
        .iter()
        .find(|d| d.severity == engine_ir::Severity::Error)
    {
        let mut error = ToolError::new(&d.code, &d.message, d.suggestion.as_deref());
        error.file = d.file.clone().map(String::into_boxed_str);
        error.line = d.line;
        error.json_pointer = d.json_pointer.clone().map(String::into_boxed_str);
        return Err(error);
    }
    let baseline = resolve_side(&loaded.root, "baseline", "baseline_ref", baseline_ref, true)?;
    let candidate = match candidate_ref {
        Some(value) => resolve_side(&loaded.root, "candidate", "candidate_ref", value, true)?,
        None => resolve_side(
            &loaded.root,
            "candidate",
            "candidate_ref",
            DEFAULT_CANDIDATE_REF,
            false,
        )?,
    };
    deadline.check()?;

    let mut diagnostics: Vec<Value> = Vec::new();
    let plans = match explicit {
        Some(tests) => dedupe_plans(
            tests
                .iter()
                .map(|id| plan_test(&baseline, &candidate, id))
                .collect(),
        ),
        None => {
            let (baseline_stems, baseline_invalid) = list_png_stems(&baseline, deadline)?;
            let (candidate_stems, candidate_invalid) = list_png_stems(&candidate, deadline)?;
            let mut invalid: Vec<String> = baseline_invalid
                .iter()
                .map(|name| {
                    if baseline.display_prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{}/{name}", baseline.display_prefix)
                    }
                })
                .chain(candidate_invalid.iter().map(|name| {
                    if candidate.display_prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{}/{name}", candidate.display_prefix)
                    }
                }))
                // `details` é objeto livre: o exemplo mostra o nome
                // real, mesmo fora do charset de `relativePath`.
                .collect();
            invalid.sort();
            invalid.dedup();
            let invalid_total = baseline_invalid.len() + candidate_invalid.len();
            if invalid_total > 0 {
                diagnostics.push(diagnostic(
                    "REGRESSION_TEST_ID_INVALID",
                    "error",
                    None,
                    Some("/tests"),
                    format!(
                        "{invalid_total} arquivo(s) .png com stem fora de stableId não viram teste e reprovam a chamada."
                    ),
                    "Renomeie para <stableId>.png (^[a-z][a-z0-9_-]{0,63}$) ou remova do diretório ref.",
                    Some(json!({
                        "count": invalid_total,
                        "examples": invalid.iter().take(8).collect::<Vec<_>>(),
                    })),
                ));
            }
            let union: Vec<String> = baseline_stems.union(&candidate_stems).cloned().collect();
            let plans = dedupe_plans(
                union
                    .iter()
                    .map(|id| plan_test(&baseline, &candidate, id))
                    .collect(),
            );
            if plans.len() > MAX_TESTS {
                return Err(ToolError::new(
                    "REGRESSION_TOO_MANY_TESTS",
                    format!(
                        "União de {} testes excede o teto de {MAX_TESTS} por chamada.",
                        plans.len()
                    ),
                    Some("Divida os testes em chamadas menores (campo tests)."),
                )
                .pointer("/tests"));
            }
            plans
        }
    };

    // Trabalho total limitado antes de decodificar qualquer PNG.
    let (mut total_pixels, mut total_bytes) = (0u64, 0u64);
    for plan in &plans {
        deadline.check()?;
        for (side, side_id) in [
            (&baseline, plan.baseline_id.as_str()),
            (&candidate, plan.candidate_id.as_str()),
        ] {
            let (bytes, pixels) = probe_side(side, side_id);
            total_bytes = total_bytes.saturating_add(bytes);
            total_pixels = total_pixels.saturating_add(pixels);
        }
    }
    check_work_totals(total_pixels, total_bytes)?;

    let mut results = Vec::new();
    for plan in &plans {
        deadline.check()?;
        results.push(run_test(&baseline, &candidate, plan, deadline)?);
    }
    if results.is_empty() {
        diagnostics.push(diagnostic(
            "REGRESSION_NO_TESTS",
            "error",
            None,
            Some("/tests"),
            "Nenhum teste para comparar: união dos diretórios vazia.".to_owned(),
            "Gere <test_id>.png no baseline/candidato ou informe tests explicitamente.",
            None,
        ));
    }
    let passed = !results.is_empty()
        && results.iter().all(|r| r["status"] == "passed")
        && !diagnostics.iter().any(|d| d["severity"] == "error");
    Ok(json!({
        "passed": passed,
        "results": results,
        "diagnostics": diagnostics,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NONCE: AtomicUsize = AtomicUsize::new(0);

    const MANIFEST: &str = "schema_version = 1\nentry_scene = \"main_hall\"\n[[scenes]]\nid = \"main_hall\"\npath = \"scenes/main.scene.json\"\n[project]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\n[determinism]\ntick_rate_hz = 60\n";
    const SCENE: &str = r#"{"schema_version":1,"scene":{"id":"main_hall","name":"Main Hall"},"entities":[{"id":"hero","transform":{"position":[0.0,1.0,0.0]},"components":[{"type":"rigid_body","body_type":"dynamic","mass_kg":1.0,"shape":{"kind":"sphere","radius":0.5}}]}]}"#;

    struct Fixture {
        dir: String,
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
            let dir = format!(".mcp-regression-test-{}-{nonce}", std::process::id());
            let root = PathBuf::from(&dir);
            assert!(fs::create_dir_all(root.join("scenes")).is_ok());
            assert!(fs::create_dir_all(root.join("golden")).is_ok());
            assert!(fs::create_dir_all(root.join("candidate")).is_ok());
            assert!(fs::write(root.join("project.toml"), MANIFEST).is_ok());
            assert!(fs::write(root.join("scenes/main.scene.json"), SCENE).is_ok());
            Self { dir, root }
        }

        fn write_png(&self, side_dir: &str, test_id: &str, frame: &Rgba8Frame) {
            let bytes = engine_render::encode_png(frame).unwrap_or_default();
            assert!(!bytes.is_empty());
            assert!(fs::create_dir_all(self.root.join(side_dir)).is_ok());
            assert!(fs::write(
                self.root.join(side_dir).join(format!("{test_id}.png")),
                bytes
            )
            .is_ok());
        }

        fn request(&self, extra: Value) -> Value {
            let mut request = json!({
                "contract_version": 1,
                "project_path": self.dir,
                "baseline_ref": "golden",
                "candidate_ref": "candidate",
            });
            if let (Some(base), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
            request
        }

        fn diff(&self, extra: Value) -> Result<Value, ToolError> {
            regression_diff(&self.request(extra), &Deadline::from_request(&json!({})))
        }
    }

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Rgba8Frame {
        Rgba8Frame {
            width,
            height,
            pixels: rgba.repeat((width * height) as usize),
        }
    }

    fn result_of<'a>(response: &'a Value, test_id: &str) -> &'a Value {
        response["results"]
            .as_array()
            .and_then(|items| items.iter().find(|r| r["test_id"] == test_id))
            .unwrap_or(&Value::Null)
    }

    fn codes(diagnostics: &Value) -> Vec<&str> {
        diagnostics
            .as_array()
            .map(|items| items.iter().filter_map(|d| d["code"].as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn identical_pngs_pass_with_measured_ssim_only() {
        let fixture = Fixture::new();
        let frame = solid(64, 64, [120, 130, 140, 255]);
        fixture.write_png("golden", "hero", &frame);
        fixture.write_png("candidate", "hero", &frame);
        // budget presente: custo/GPU zero no caminho CPU, atendido
        // trivialmente como no render_capture.
        let value = fixture
            .diff(json!({ "budget": { "max_cost_usd": 0.0, "max_gpu_minutes": 0.5 } }))
            .unwrap_or(Value::Null);
        assert_eq!(value["passed"], true, "{value}");
        assert_eq!(value["diagnostics"], json!([]));
        let result = result_of(&value, "hero");
        assert_eq!(result["status"], "passed");
        assert_eq!(result["ssim"], 1.0);
        // Não medidos: omitidos, nunca inventados.
        assert!(result.get("lpips").is_none());
        assert!(result.get("state_hash_match").is_none());
        assert_eq!(codes(&result["diagnostics"]), ["REGRESSION_GATE_PASSED"]);
        assert_eq!(result["diagnostics"][0]["severity"], "info");
        assert_eq!(result["diagnostics"][0]["details"]["worst_block_ssim"], 1.0);
        assert_eq!(
            result["diagnostics"][0]["details"]["thresholds"]["min_ssim"],
            0.98
        );
    }

    #[test]
    fn equiluminant_swap_fails_ssim_despite_equal_luma() {
        // Vermelho puro × verde de mesma luminância Rec. 709: luma
        // igual aprovaria um gate só de luminância; o SSIM por canal
        // reprova nomeando a métrica.
        let fixture = Fixture::new();
        fixture.write_png("golden", "swap", &solid(64, 64, [255, 0, 0, 255]));
        fixture.write_png("candidate", "swap", &solid(64, 64, [0, 76, 0, 255]));
        let value = fixture.diff(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["passed"], false, "{value}");
        let result = result_of(&value, "swap");
        assert_eq!(result["status"], "failed");
        assert!(
            result["ssim"].as_f64().is_some_and(|s| s < 0.98),
            "{result}"
        );
        assert_eq!(
            codes(&result["diagnostics"]),
            ["REGRESSION_SSIM_BELOW_THRESHOLD"]
        );
        let details = &result["diagnostics"][0]["details"];
        assert_eq!(details["metric"], "ssim");
        assert!(details["mean_luma"].as_f64().is_some_and(|l| l > 0.01));
        assert!(details["worst_block_ssim"]
            .as_f64()
            .is_some_and(|s| s < 0.98));
    }

    #[test]
    fn small_object_removed_fails_worst_block_while_mean_passes() {
        // Bloco branco 8x8 alinhado removido de fundo cinza 256x256:
        // média aprova, pior bloco reprova — e é ele que o diagnóstico
        // nomeia, com origem e canal.
        let fixture = Fixture::new();
        let mut baseline = solid(256, 256, [128, 128, 128, 255]);
        for row in 16..24usize {
            for col in 16..24usize {
                let i = (row * 256 + col) * 4;
                baseline.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        fixture.write_png("golden", "object", &baseline);
        fixture.write_png(
            "candidate",
            "object",
            &solid(256, 256, [128, 128, 128, 255]),
        );
        let value = fixture.diff(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["passed"], false, "{value}");
        let result = result_of(&value, "object");
        assert_eq!(result["status"], "failed");
        assert!(
            result["ssim"].as_f64().is_some_and(|s| s >= 0.98),
            "média deveria aprovar: {result}"
        );
        let details = &result["diagnostics"][0]["details"];
        assert_eq!(details["metric"], "ssim_worst_block");
        assert!(details["worst_block_ssim"]
            .as_f64()
            .is_some_and(|s| s < 0.98));
        assert_eq!(details["worst_block"], json!([16, 16]));
    }

    #[test]
    fn black_candidate_fails_black_frame_with_ssim_measured() {
        let fixture = Fixture::new();
        fixture.write_png("golden", "dark", &solid(64, 64, [128, 128, 128, 255]));
        fixture.write_png("candidate", "dark", &solid(64, 64, [0, 0, 0, 255]));
        let value = fixture.diff(json!({})).unwrap_or(Value::Null);
        let result = result_of(&value, "dark");
        assert_eq!(result["status"], "failed");
        assert!(result["ssim"].as_f64().is_some());
        assert_eq!(codes(&result["diagnostics"]), ["REGRESSION_BLACK_FRAME"]);
        assert_eq!(result["diagnostics"][0]["details"]["metric"], "black_frame");
    }

    #[test]
    fn missing_invalid_and_dimension_mismatch_are_error_status() {
        let fixture = Fixture::new();
        let frame = solid(32, 32, [100, 100, 100, 255]);
        fixture.write_png("golden", "only_baseline", &frame);
        fixture.write_png("candidate", "only_candidate", &frame);
        fixture.write_png("golden", "corrupt", &frame);
        assert!(fs::write(fixture.root.join("candidate/corrupt.png"), b"not a png").is_ok());
        fixture.write_png("golden", "resized", &frame);
        fixture.write_png("candidate", "resized", &solid(16, 32, [100, 100, 100, 255]));
        let value = fixture
            .diff(json!({ "tests": ["only_baseline", "only_candidate", "corrupt", "resized", "both_missing"] }))
            .unwrap_or(Value::Null);
        assert_eq!(value["passed"], false, "{value}");
        // Ordem explícita preservada.
        let ids: Vec<&str> = value["results"]
            .as_array()
            .map(|items| items.iter().filter_map(|r| r["test_id"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(
            ids,
            [
                "only_baseline",
                "only_candidate",
                "corrupt",
                "resized",
                "both_missing"
            ]
        );
        for (test_id, expected) in [
            ("only_baseline", vec!["REGRESSION_CANDIDATE_MISSING"]),
            ("only_candidate", vec!["REGRESSION_BASELINE_MISSING"]),
            ("corrupt", vec!["REGRESSION_INVALID_PNG"]),
            ("resized", vec!["REGRESSION_DIMENSION_MISMATCH"]),
            (
                "both_missing",
                vec![
                    "REGRESSION_BASELINE_MISSING",
                    "REGRESSION_CANDIDATE_MISSING",
                ],
            ),
        ] {
            let result = result_of(&value, test_id);
            assert_eq!(result["status"], "error", "{test_id}: {result}");
            assert_eq!(codes(&result["diagnostics"]), expected, "{test_id}");
            assert!(result.get("ssim").is_none(), "{test_id} sem ssim fingido");
        }
        let resized = result_of(&value, "resized");
        assert_eq!(
            resized["diagnostics"][0]["details"]["baseline"]["width"],
            32
        );
        assert_eq!(
            resized["diagnostics"][0]["details"]["candidate"]["width"],
            16
        );
    }

    #[test]
    fn traversal_symlink_and_missing_refs_are_refused() {
        let fixture = Fixture::new();
        let frame = solid(32, 32, [100, 100, 100, 255]);
        fixture.write_png("golden", "hero", &frame);
        fixture.write_png("candidate", "hero", &frame);
        for (extra, code) in [
            (
                json!({ "baseline_ref": "../outside" }),
                "REGRESSION_PATH_UNSAFE",
            ),
            (json!({ "baseline_ref": "/tmp" }), "REGRESSION_PATH_UNSAFE"),
            (json!({ "candidate_ref": "a\\b" }), "REGRESSION_PATH_UNSAFE"),
            (
                json!({ "baseline_ref": "golden/../golden" }),
                "REGRESSION_PATH_UNSAFE",
            ),
            (
                json!({ "baseline_ref": "nao_existe" }),
                "REGRESSION_REF_NOT_FOUND",
            ),
            (
                json!({ "candidate_ref": "nao_existe" }),
                "REGRESSION_REF_NOT_FOUND",
            ),
            (
                json!({ "baseline_ref": "project.toml" }),
                "REGRESSION_PATH_UNSAFE",
            ),
        ] {
            let error = fixture.diff(extra.clone()).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some(code),
                "{extra}"
            );
        }
        #[cfg(unix)]
        {
            // Diretório ref symlink para fora: recusado sem ler.
            let outside = std::env::temp_dir().join(format!(
                "engine-mcp-regression-outside-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&outside);
            assert!(fs::create_dir_all(&outside).is_ok());
            assert!(std::os::unix::fs::symlink(&outside, fixture.root.join("linkdir")).is_ok());
            let error = fixture.diff(json!({ "baseline_ref": "linkdir" })).err();
            assert_eq!(
                error.map(|e| e.code.to_string()),
                Some("REGRESSION_PATH_UNSAFE".to_owned())
            );
            // Arquivo PNG symlink: erro do teste, link nunca seguido.
            assert!(std::os::unix::fs::symlink(
                fixture.root.join("golden/hero.png"),
                fixture.root.join("candidate/linked.png")
            )
            .is_ok());
            fixture.write_png("golden", "linked", &frame);
            let value = fixture
                .diff(json!({ "tests": ["linked"] }))
                .unwrap_or(Value::Null);
            let result = result_of(&value, "linked");
            assert_eq!(result["status"], "error", "{value}");
            assert_eq!(codes(&result["diagnostics"]), ["REGRESSION_PATH_UNSAFE"]);
            let _ = fs::remove_dir_all(&outside);
        }
    }

    #[test]
    fn zero_tests_fail_closed_and_default_candidate_is_artifacts_render() {
        let fixture = Fixture::new();
        // Diretórios vazios: zero testes nunca aprova.
        let value = fixture.diff(json!({})).unwrap_or(Value::Null);
        assert_eq!(value["passed"], false, "{value}");
        assert_eq!(value["results"], json!([]));
        assert_eq!(codes(&value["diagnostics"]), ["REGRESSION_NO_TESTS"]);

        // candidate_ref ausente = artifacts/render; ainda inexistente
        // é lado vazio (teste da baseline vira error, não tool error).
        let frame = solid(32, 32, [100, 100, 100, 255]);
        fixture.write_png("golden", "hero", &frame);
        let mut request = fixture.request(json!({}));
        if let Some(object) = request.as_object_mut() {
            object.remove("candidate_ref");
        }
        let value =
            regression_diff(&request, &Deadline::from_request(&json!({}))).unwrap_or(Value::Null);
        assert_eq!(value["passed"], false, "{value}");
        let result = result_of(&value, "hero");
        assert_eq!(result["status"], "error");
        assert_eq!(
            codes(&result["diagnostics"]),
            ["REGRESSION_CANDIDATE_MISSING"]
        );
        assert_eq!(
            result["diagnostics"][0]["file"],
            "artifacts/render/hero.png"
        );

        // Com o artefato no lugar default, a mesma chamada aprova.
        fixture.write_png("artifacts/render", "hero", &frame);
        let value =
            regression_diff(&request, &Deadline::from_request(&json!({}))).unwrap_or(Value::Null);
        assert_eq!(value["passed"], true, "{value}");
    }

    #[test]
    fn union_is_sorted_and_invalid_stem_fails_closed() {
        let fixture = Fixture::new();
        let frame = solid(32, 32, [100, 100, 100, 255]);
        for test_id in ["beta", "alpha"] {
            fixture.write_png("golden", test_id, &frame);
            fixture.write_png("candidate", test_id, &frame);
        }
        assert!(fs::write(fixture.root.join("golden/Bad Name.png"), b"x").is_ok());
        assert!(fs::write(fixture.root.join("golden/notes.txt"), b"x").is_ok());
        let value = fixture.diff(json!({ "tests": [] })).unwrap_or(Value::Null);
        let ids: Vec<&str> = value["results"]
            .as_array()
            .map(|items| items.iter().filter_map(|r| r["test_id"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(ids, ["alpha", "beta"]);
        assert!(value["results"]
            .as_array()
            .is_some_and(|items| items.iter().all(|r| r["status"] == "passed")));
        // Stem inválido não some: diagnóstico de erro e passed false.
        assert_eq!(value["passed"], false, "{value}");
        assert_eq!(codes(&value["diagnostics"]), ["REGRESSION_TEST_ID_INVALID"]);
        assert_eq!(value["diagnostics"][0]["details"]["count"], 1);
        assert_eq!(
            value["diagnostics"][0]["details"]["examples"],
            json!(["golden/Bad Name.png"])
        );
    }

    #[test]
    fn test_count_and_work_caps_fail_without_truncating() {
        let fixture = Fixture::new();
        // Lista explícita acima do teto: erro estável antes de ler.
        let many: Vec<String> = (0..=MAX_TESTS).map(|i| format!("t{i}")).collect();
        let error = fixture.diff(json!({ "tests": many })).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("REGRESSION_TOO_MANY_TESTS".to_owned())
        );
        // União acima do teto: idem, sem truncar para 256.
        for i in 0..=MAX_TESTS {
            assert!(fs::write(fixture.root.join(format!("golden/t{i}.png")), b"x").is_ok());
        }
        let error = fixture.diff(json!({})).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("REGRESSION_TOO_MANY_TESTS".to_owned())
        );
        // Tetos de trabalho: fronteira exata aprova, acima reprova.
        assert!(check_work_totals(MAX_TOTAL_PIXELS, MAX_TOTAL_BYTES).is_ok());
        assert!(check_work_totals(MAX_TOTAL_PIXELS + 1, 0).is_err());
        assert!(check_work_totals(0, MAX_TOTAL_BYTES + 1).is_err());
        // IDs inválidos/duplicados na lista explícita.
        for tests in [json!(["Bad"]), json!(["hero", "hero"]), json!([7])] {
            let error = fixture.diff(json!({ "tests": tests })).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some("REGRESSION_INVALID_TEST_ID"),
                "{tests}"
            );
        }
    }

    #[test]
    fn oversized_dimensions_are_error_before_decode() {
        // IHDR declara 8192x16: recusado pela sondagem de dimensões,
        // sem decode (o arquivo nem é um PNG completo).
        let fixture = Fixture::new();
        let frame = solid(32, 32, [100, 100, 100, 255]);
        fixture.write_png("candidate", "huge", &frame);
        let mut header = vec![137, 80, 78, 71, 13, 10, 26, 10];
        header.extend_from_slice(&13u32.to_be_bytes());
        header.extend_from_slice(b"IHDR");
        header.extend_from_slice(&8192u32.to_be_bytes());
        header.extend_from_slice(&16u32.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        header.extend_from_slice(&[0, 0, 0, 0]);
        assert!(fs::write(fixture.root.join("golden/huge.png"), header).is_ok());
        let value = fixture
            .diff(json!({ "tests": ["huge"] }))
            .unwrap_or(Value::Null);
        let result = result_of(&value, "huge");
        assert_eq!(result["status"], "error", "{value}");
        assert_eq!(
            codes(&result["diagnostics"]),
            ["REGRESSION_IMAGE_TOO_LARGE"]
        );
        assert_eq!(result["diagnostics"][0]["details"]["width"], 8192);
        assert!(dimensions_too_large(4096, 2049));
        assert!(!dimensions_too_large(4096, 2048));
    }

    #[test]
    fn expired_and_midway_deadlines_cancel_without_partial_result() {
        let fixture = Fixture::new();
        let frame = solid(128, 128, [100, 110, 120, 255]);
        for test_id in ["a", "b", "c"] {
            fixture.write_png("golden", test_id, &frame);
            fixture.write_png("candidate", test_id, &frame);
        }
        let error = regression_diff(&fixture.request(json!({})), &Deadline::expired()).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
        // Calibra as checagens de uma chamada completa; com metade
        // desse orçamento a mesma chamada vence no meio do trabalho
        // (carga/listagem/leitura/decode/SSIM) e não devolve parcial.
        let (calibration, successes) = Deadline::counting(None);
        assert!(regression_diff(&fixture.request(json!({})), &calibration).is_ok());
        let complete = successes.load(Ordering::Relaxed);
        assert!(complete > 2, "checagens da chamada completa: {complete}");
        let (midway, _) = Deadline::counting(Some(complete / 2));
        let error = regression_diff(&fixture.request(json!({})), &midway).err();
        assert_eq!(
            error.map(|e| e.code.to_string()),
            Some("INTERNAL_TIMEOUT".to_owned())
        );
    }

    #[test]
    fn invalid_project_and_missing_fields_are_structured() {
        let fixture = Fixture::new();
        let deadline = Deadline::from_request(&json!({}));
        for (request, code) in [
            (
                json!({ "baseline_ref": "golden" }),
                "IR_INVALID_PROJECT_PATH",
            ),
            (
                json!({ "project_path": fixture.dir }),
                "REGRESSION_PATH_UNSAFE",
            ),
            (
                json!({ "project_path": fixture.dir, "baseline_ref": "golden", "candidate_ref": 7 }),
                "REGRESSION_PATH_UNSAFE",
            ),
        ] {
            let error = regression_diff(&request, &deadline).err();
            assert_eq!(
                error.as_ref().map(|e| e.code.as_ref()),
                Some(code),
                "{request}"
            );
        }
        assert!(fs::write(fixture.root.join("project.toml"), "schema_version = 1\n").is_ok());
        assert!(fixture.diff(json!({})).is_err());
    }

    #[test]
    fn stale_content_artifact_never_masks_changed_scene() {
        // #97: baseline por conteúdo, candidato com artefato antigo +
        // alias estável da captura nova (cena mudada). Explícito no
        // nome antigo e união automática reprovam por SSIM — nunca
        // passed do artefato antigo, nunca error de baseline ausente.
        let fixture = Fixture::new();
        let old = solid(64, 64, [120, 130, 140, 255]);
        let new = solid(64, 64, [200, 40, 40, 255]);
        let old_id = "main_hall-color-0123456789abcdef";
        fixture.write_png("golden", old_id, &old);
        fixture.write_png("candidate", old_id, &old);
        fixture.write_png("candidate", "main_hall-color", &new);
        for extra in [json!({ "tests": [old_id] }), json!({})] {
            let value = fixture.diff(extra).unwrap_or(Value::Null);
            assert_eq!(value["passed"], false, "{value}");
            let results = value["results"].as_array().cloned().unwrap_or_default();
            assert_eq!(results.len(), 1, "{value}");
            let result = result_of(&value, "main_hall-color");
            assert_eq!(result["status"], "failed", "{value}");
            assert_eq!(
                codes(&result["diagnostics"]),
                ["REGRESSION_SSIM_BELOW_THRESHOLD"],
                "{value}"
            );
        }
        // Alias idêntico ao baseline aprova.
        fixture.write_png("candidate", "main_hall-color", &old);
        let value = fixture
            .diff(json!({ "tests": [old_id] }))
            .unwrap_or(Value::Null);
        assert_eq!(value["passed"], true, "{value}");
        assert_eq!(result_of(&value, "main_hall-color")["ssim"], 1.0);
    }

    #[test]
    fn alias_pairing_never_falls_back_to_content_candidate() {
        // Artefatos de debug canonicalizam como o color; pass sem
        // produtor não vira alias de cena.
        for pass in ["color", "albedo", "normal", "depth"] {
            assert_eq!(
                scene_alias(&format!("main_hall-{pass}-0123456789abcdef")).as_deref(),
                Some(format!("main_hall-{pass}").as_str())
            );
        }
        assert_eq!(scene_alias("main_hall-motion-0123456789abcdef"), None);
        assert_eq!(scene_alias("main_hall-depth-xyz"), None);
        // Cenário do revisor: baseline tem o alias, candidato só tem
        // o artefato antigo por conteúdo (sem alias). O pareamento
        // por cena está ativo, então o candidato é o alias ausente:
        // REGRESSION_CANDIDATE_MISSING — nunca o conteúdo antigo
        // aprovando (falso verde).
        let fixture = Fixture::new();
        let old = solid(64, 64, [120, 130, 140, 255]);
        let old_id = "main_hall-color-0123456789abcdef";
        fixture.write_png("golden", "main_hall-color", &old);
        fixture.write_png("candidate", old_id, &old);
        for extra in [
            json!({ "tests": [old_id] }),
            json!({ "tests": ["main_hall-color", old_id] }),
            json!({ "tests": [old_id, "main_hall-color"] }),
            json!({}),
        ] {
            let value = fixture.diff(extra).unwrap_or(Value::Null);
            assert_eq!(value["passed"], false, "{value}");
            let results = value["results"].as_array().cloned().unwrap_or_default();
            assert_eq!(results.len(), 1, "{value}");
            let result = result_of(&value, "main_hall-color");
            assert_eq!(result["status"], "error", "{value}");
            assert_eq!(
                codes(&result["diagnostics"]),
                ["REGRESSION_CANDIDATE_MISSING"],
                "{value}"
            );
        }
        // Dedup nas duas ordens com alias presente e cena mudada:
        // um único teste, reprovado por SSIM contra o alias novo.
        let new = solid(64, 64, [200, 40, 40, 255]);
        fixture.write_png("candidate", "main_hall-color", &new);
        for tests in [
            json!(["main_hall-color", old_id]),
            json!([old_id, "main_hall-color"]),
        ] {
            let value = fixture
                .diff(json!({ "tests": tests }))
                .unwrap_or(Value::Null);
            assert_eq!(value["passed"], false, "{value}");
            let results = value["results"].as_array().cloned().unwrap_or_default();
            assert_eq!(results.len(), 1, "{value}");
            let result = result_of(&value, "main_hall-color");
            assert_eq!(result["status"], "failed", "{value}");
            assert_eq!(
                codes(&result["diagnostics"]),
                ["REGRESSION_SSIM_BELOW_THRESHOLD"],
                "{value}"
            );
        }
    }
}
