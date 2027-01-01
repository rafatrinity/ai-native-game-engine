//! Testes de arquitetura do workspace (issue #4).
//!
//! Leem os `Cargo.toml` com um parser mínimo, só com `std`. Ele cobre o
//! subconjunto de TOML usado em manifests, não a linguagem inteira.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

/// Política de fronteiras: fonte única em
/// `architecture/crate-boundaries.json`, lida também pelo verificador
/// Python do CI (`.github/scripts/architecture_policy.py`). Divergência
/// entre os dois caminhos é impossível sem editar o mesmo arquivo.
struct Policy {
    crates: Vec<String>,
    forbidden_edges: BTreeMap<String, BTreeSet<String>>,
    core_crates: Vec<String>,
    isolation_banned: Vec<String>,
}

enum Json {
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

fn parse_json(text: &str) -> Result<Json, String> {
    fn ws(chars: &[char], i: &mut usize) {
        // Só o whitespace do JSON, como o `json` do Python: NBSP e
        // afins fora de string são erro nos dois caminhos.
        while chars
            .get(*i)
            .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        {
            *i += 1;
        }
    }
    fn value(chars: &[char], i: &mut usize) -> Result<Json, String> {
        ws(chars, i);
        match chars.get(*i) {
            Some('"') => {
                *i += 1;
                let mut out = String::new();
                loop {
                    match chars.get(*i) {
                        Some('"') => {
                            *i += 1;
                            return Ok(Json::Str(out));
                        }
                        Some('\\') => {
                            *i += 1;
                            match chars.get(*i) {
                                Some(c @ ('"' | '\\' | '/')) => out.push(*c),
                                Some('b') => out.push('\u{8}'),
                                Some('f') => out.push('\u{c}'),
                                Some('n') => out.push('\n'),
                                Some('t') => out.push('\t'),
                                Some('r') => out.push('\r'),
                                Some('u') => {
                                    let hex: String =
                                        chars.get(*i + 1..*i + 5).unwrap_or(&[]).iter().collect();
                                    let code = u32::from_str_radix(&hex, 16)
                                        .ok()
                                        .filter(|_| hex.len() == 4)
                                        .ok_or("escape \\u JSON inválido")?;
                                    // Surrogate isolado/par: o Python
                                    // também rejeita (string não codifica
                                    // em UTF-8); aqui char::from_u32 recusa.
                                    out.push(
                                        char::from_u32(code).ok_or("escape \\u JSON inválido")?,
                                    );
                                    *i += 4;
                                }
                                other => return Err(format!("escape JSON inválido: {other:?}")),
                            }
                            *i += 1;
                        }
                        Some(c) if (*c as u32) < 0x20 => {
                            return Err("controle bruto em string JSON".to_owned());
                        }
                        Some(c) => {
                            out.push(*c);
                            *i += 1;
                        }
                        None => return Err("string JSON sem fechamento".to_owned()),
                    }
                }
            }
            Some('[') => {
                *i += 1;
                let mut items = Vec::new();
                ws(chars, i);
                if chars.get(*i) == Some(&']') {
                    *i += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(value(chars, i)?);
                    ws(chars, i);
                    match chars.get(*i) {
                        Some(',') => *i += 1,
                        Some(']') => {
                            *i += 1;
                            return Ok(Json::Arr(items));
                        }
                        other => return Err(format!("array JSON malformado: {other:?}")),
                    }
                }
            }
            Some('{') => {
                *i += 1;
                let mut entries = Vec::new();
                ws(chars, i);
                if chars.get(*i) == Some(&'}') {
                    *i += 1;
                    return Ok(Json::Obj(entries));
                }
                loop {
                    let key = match value(chars, i)? {
                        Json::Str(k) => k,
                        _ => return Err("chave de objeto JSON não é string".to_owned()),
                    };
                    ws(chars, i);
                    if chars.get(*i) != Some(&':') {
                        return Err("objeto JSON sem `:`".to_owned());
                    }
                    *i += 1;
                    if entries.iter().any(|(k, _)| *k == key) {
                        return Err(format!("chave JSON duplicada `{key}`"));
                    }
                    entries.push((key, value(chars, i)?));
                    ws(chars, i);
                    match chars.get(*i) {
                        Some(',') => *i += 1,
                        Some('}') => {
                            *i += 1;
                            return Ok(Json::Obj(entries));
                        }
                        other => return Err(format!("objeto JSON malformado: {other:?}")),
                    }
                }
            }
            other => Err(format!(
                "valor JSON fora do subconjunto da política: {other:?}"
            )),
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let parsed = value(&chars, &mut i)?;
    ws(&chars, &mut i);
    if i != chars.len() {
        return Err("lixo após o JSON da política".to_owned());
    }
    Ok(parsed)
}

fn json_strings(value: &Json) -> Result<Vec<String>, String> {
    match value {
        Json::Arr(items) => items
            .iter()
            .map(|item| match item {
                Json::Str(s) => Ok(s.clone()),
                _ => Err("política: esperado array de strings".to_owned()),
            })
            .collect(),
        _ => Err("política: esperado array de strings".to_owned()),
    }
}

/// Lista não vazia de strings sem duplicatas — espelho de
/// `_string_list` no verificador Python.
fn policy_string_list(value: &Json, field: &str) -> Result<Vec<String>, String> {
    let items = json_strings(value)?;
    if items.is_empty() {
        return Err(format!("política: `{field}` deve ser lista não vazia"));
    }
    let unique: BTreeSet<&String> = items.iter().collect();
    if unique.len() != items.len() {
        return Err(format!("política: `{field}` com duplicatas"));
    }
    Ok(items)
}

/// Mesma validação estrutural de `validate_policy` no Python.
/// Fixtures compartilhados em `.github/scripts/fixtures/policy/`
/// provam a paridade: os dois aceitam `valid.json` e rejeitam o resto.
fn parse_policy(text: &str) -> Result<Policy, String> {
    let Json::Obj(fields) = parse_json(text)? else {
        return Err("política: raiz deve ser objeto".to_owned());
    };
    let names: BTreeSet<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    if names
        != BTreeSet::from([
            "crates",
            "forbidden_edges",
            "core_crates",
            "isolation_banned",
        ])
    {
        return Err("política: raiz deve ter exatamente crates/forbidden_edges/\
             core_crates/isolation_banned"
            .to_owned());
    }
    let get = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("política sem `{name}`"))
    };
    let crates = policy_string_list(get("crates")?, "crates")?;
    let valid_crate_name = |name: &str| {
        name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    if !crates.iter().all(|c| valid_crate_name(c)) {
        return Err("política: nome de crate inválido em `crates`".to_owned());
    }
    let Json::Obj(edges) = get("forbidden_edges")? else {
        return Err("política: `forbidden_edges` deve ser objeto".to_owned());
    };
    let mut forbidden_edges = BTreeMap::new();
    for (crate_name, targets) in edges {
        let targets = json_strings(targets)?;
        if targets.iter().any(|t| !crates.contains(t)) {
            return Err(format!(
                "política: alvos proibidos inválidos para `{crate_name}`"
            ));
        }
        let unique: BTreeSet<&String> = targets.iter().collect();
        if unique.len() != targets.len() {
            return Err(format!(
                "política: alvos proibidos duplicados para `{crate_name}`"
            ));
        }
        if targets.contains(crate_name) {
            return Err(format!("política: `{crate_name}` proíbe a si mesmo"));
        }
        forbidden_edges.insert(crate_name.clone(), targets.into_iter().collect());
    }
    if forbidden_edges.len() != crates.len()
        || crates.iter().any(|c| !forbidden_edges.contains_key(c))
    {
        return Err("política: `forbidden_edges` deve ter uma entrada por crate".to_owned());
    }
    let core_crates = policy_string_list(get("core_crates")?, "core_crates")?;
    if core_crates.iter().any(|c| !crates.contains(c)) {
        return Err("política: `core_crates` deve ser subconjunto de `crates`".to_owned());
    }
    let isolation_banned = policy_string_list(get("isolation_banned")?, "isolation_banned")?;
    if !isolation_banned.iter().all(|b| {
        !b.is_empty()
            && b.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) {
        return Err("política: `isolation_banned` deve conter segmentos \
             minúsculos [a-z0-9] (a comparação é por segmento)"
            .to_owned());
    }
    Ok(Policy {
        crates,
        forbidden_edges,
        core_crates,
        isolation_banned,
    })
}

fn load_policy() -> Result<Policy, String> {
    let path = workspace_root().join("architecture/crate-boundaries.json");
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("não foi possível ler {}: {e}", path.display()))?;
    parse_policy(&text)
}

/// Caminho completo de uma chave (tabela + chave) e seu valor bruto.
type Entry = (Vec<String>, String);

struct Dependency {
    /// Nome da chave no manifest (pode ser um apelido).
    key: String,
    /// Atributos: `path`, `version`, `package`, `workspace`...
    attrs: BTreeMap<String, String>,
    dev: bool,
    /// Herdada de `[workspace.dependencies]` via `workspace = true`
    /// (o `path`, se houver, é relativo à raiz do workspace).
    inherited: bool,
}

impl Dependency {
    /// Nome real do pacote, considerando `package = "..."`.
    fn package(&self) -> &str {
        self.attrs.get("package").unwrap_or(&self.key)
    }

    fn internal_target(&self) -> Option<&str> {
        self.package().strip_prefix("engine-")
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn read_manifest(relative: &str) -> Result<Vec<Entry>, String> {
    let path = workspace_root().join(relative);
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("não foi possível ler {}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{relative}: {error}"))
}

fn crate_manifest(name: &str) -> Result<Vec<Entry>, String> {
    read_manifest(&format!("crates/{name}/Cargo.toml"))
}

/// Percorre `text` informando, para cada caractere fora de aspas, a
/// profundidade de `[]`/`{}`. Devolve a profundidade final.
fn scan(text: &str, mut visit: impl FnMut(usize, char, i32)) -> i32 {
    let mut depth = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && open == '"' {
                escaped = true;
            } else if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
        visit(index, ch, depth);
    }
    depth
}

fn strip_comment(line: &str) -> &str {
    let mut end = line.len();
    scan(line, |index, ch, _| {
        if ch == '#' && index < end {
            end = index;
        }
    });
    line.get(..end).unwrap_or(line).trim()
}

/// Divide nos separadores que estão fora de aspas, colchetes e chaves.
fn split_top(text: &str, separator: char) -> Vec<&str> {
    let mut cuts = Vec::new();
    scan(text, |index, ch, depth| {
        if ch == separator && depth == 0 {
            cuts.push(index);
        }
    });
    let mut parts = Vec::new();
    let mut start = 0;
    for cut in cuts {
        parts.push(text.get(start..cut).unwrap_or_default().trim());
        start = cut + separator.len_utf8();
    }
    parts.push(text.get(start..).unwrap_or_default().trim());
    parts
}

/// Desfaz aspas TOML: string básica resolve escapes (inclusive
/// `\uXXXX`, para `tok\u0069o` não esconder `tokio` deste caminho
/// enquanto o `tomllib` do Python resolve), literal é verbatim e o
/// resto (número, booleano, array) volta como está. Escape inválido
/// mantém a barra, e a validação de nome de pacote o reprova depois.
fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('\'') && text.ends_with('\'') {
        return text[1..text.len() - 1].to_owned();
    }
    if text.len() < 2 || !text.starts_with('"') || !text.ends_with('"') {
        return text.to_owned();
    }
    let inner = &text[1..text.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('b') => out.push('\u{8}'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('f') => out.push('\u{c}'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(kind @ ('u' | 'U')) => {
                let digits = if kind == 'u' { 4 } else { 8 };
                let hex: String = chars.by_ref().take(digits).collect();
                match u32::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|_| hex.len() == digits)
                    .and_then(char::from_u32)
                {
                    Some(decoded) => out.push(decoded),
                    None => {
                        out.push('\\');
                        out.push(kind);
                        out.push_str(&hex);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn key_path(text: &str) -> Vec<String> {
    split_top(text, '.').into_iter().map(unquote).collect()
}

/// Valor sentinela da entrada que marca a existência de uma tabela
/// (cabeçalho ou inline), mesmo vazia: sem ela, `[dependencies.tokio]`
/// sem atributos sumiria deste caminho e passaria no isolamento,
/// enquanto o `tomllib` do Python enxerga a dependência.
const TABLE_MARKER: &str = "\u{0}table";

/// Tabelas já definidas, para reprovar redefinição como o `tomllib`:
/// cabeçalho/inline repetido, ou estender por chave pontilhada uma
/// tabela já definida (e vice-versa), é TOML inválido — e era um jeito
/// de a segunda declaração sobrescrever a primeira neste parser.
#[derive(Default)]
struct DefinedTables {
    defined: BTreeSet<Vec<String>>,
    dotted: BTreeSet<Vec<String>>,
}

impl DefinedTables {
    fn define(&mut self, path: &[String]) -> Result<(), String> {
        if self.defined.contains(path) || self.dotted.contains(path) {
            return Err(format!("tabela redefinida: `{}`", path.join(".")));
        }
        self.defined.insert(path.to_vec());
        Ok(())
    }

    fn dotted_intermediate(&mut self, path: &[String]) -> Result<(), String> {
        if self.defined.contains(path) {
            return Err(format!(
                "chave pontilhada estende tabela definida: `{}`",
                path.join(".")
            ));
        }
        self.dotted.insert(path.to_vec());
        Ok(())
    }
}

/// Registra `chave = valor`, expandindo tabelas inline em caminhos completos.
fn insert(
    prefix: &[String],
    assignment: &str,
    out: &mut Vec<Entry>,
    tables: &mut DefinedTables,
) -> Result<(), String> {
    let mut parts = split_top(assignment, '=').into_iter();
    let key = parts.next().unwrap_or_default();
    let value = parts.collect::<Vec<_>>().join("=");
    if key.is_empty() || value.is_empty() {
        return Err(format!("linha não reconhecida: `{assignment}`"));
    }
    let key_parts = key_path(key);
    for cut in 1..key_parts.len() {
        let mut intermediate = prefix.to_vec();
        intermediate.extend_from_slice(&key_parts[..cut]);
        tables.dotted_intermediate(&intermediate)?;
    }
    let mut path = prefix.to_vec();
    path.extend(key_parts);

    match value.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
        Some(inner) => {
            tables.define(&path)?;
            out.push((path.clone(), TABLE_MARKER.to_owned()));
            for item in split_top(inner, ',') {
                if !item.is_empty() {
                    insert(&path, item, out, tables)?;
                }
            }
        }
        None => out.push((path, unquote(&value))),
    }
    Ok(())
}

fn parse(text: &str) -> Result<Vec<Entry>, String> {
    if text.contains("\"\"\"") || text.contains("'''") {
        return Err("strings multilinha não são suportadas pelo parser".to_owned());
    }
    let mut entries = Vec::new();
    let mut table = Vec::new();
    let mut tables = DefinedTables::default();
    let mut pending = String::new();
    for line in text.lines() {
        pending.push_str(strip_comment(line));
        pending.push(' ');
        if scan(&pending, |_, _, _| {}) > 0 {
            continue;
        }
        let logical = std::mem::take(&mut pending);
        let logical = logical.trim();
        if logical.starts_with('[') {
            let inner = logical
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .filter(|inner| !inner.contains(['[', ']']));
            match inner {
                Some(inner) => {
                    table = key_path(inner);
                    tables.define(&table)?;
                    entries.push((table.clone(), TABLE_MARKER.to_owned()));
                }
                None => {
                    return Err(format!("cabeçalho de tabela malformado: `{logical}`"));
                }
            }
        } else if !logical.is_empty() {
            insert(&table, logical, &mut entries, &mut tables)?;
        }
    }
    if !pending.trim().is_empty() {
        return Err("colchete ou chave sem fechamento".to_owned());
    }
    // Atribuição duplicada do mesmo caminho é TOML inválido; sem esta
    // checagem a última sobrescreveria a primeira em silêncio.
    let mut seen = BTreeSet::new();
    for (path, value) in &entries {
        if value != TABLE_MARKER && !seen.insert(path) {
            return Err(format!("chave duplicada: `{}`", path.join(".")));
        }
    }
    Ok(entries)
}

/// Dependências declaradas em `[workspace.dependencies]`, por chave,
/// para resolver `workspace = true` nos crates.
fn workspace_dependencies_from(entries: &[Entry]) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut found: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (path, value) in entries {
        if path.first().map(String::as_str) != Some("workspace")
            || path.get(1).map(String::as_str) != Some("dependencies")
        {
            continue;
        }
        let Some(key) = path.get(2) else {
            continue;
        };
        let attrs = found.entry(key.clone()).or_default();
        if value != TABLE_MARKER {
            let attr = path.get(3).map_or("version", String::as_str);
            attrs.insert(attr.to_owned(), value.clone());
        }
    }
    found
}

fn workspace_dependencies() -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    Ok(workspace_dependencies_from(&read_manifest("Cargo.toml")?))
}

/// Nome de chave/pacote válido, espelho de `PACKAGE_NAME` no Python:
/// reprova vazio, espaço e escape não resolvido em vez de deixar o
/// nome escapar da comparação de isolamento.
fn valid_package_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Dependências de `[dependencies]`, `[dev-dependencies]`,
/// `[build-dependencies]` e das variantes `[target.*]`.
///
/// Cada seção é uma ocorrência própria: o mesmo apelido em
/// `[dependencies]` e em `[target.*.dependencies]` (ou
/// `[build-dependencies]`) nunca se sobrescreve. `workspace = true` é
/// resolvido contra `[workspace.dependencies]` da raiz; apelido sem
/// entrada correspondente é erro explícito, nunca silêncio.
fn dependencies(entries: &[Entry]) -> Result<Vec<Dependency>, String> {
    dependencies_with_workspace(entries, &workspace_dependencies()?)
}

fn dependencies_with_workspace(
    entries: &[Entry],
    workspace: &BTreeMap<String, BTreeMap<String, String>>,
) -> Result<Vec<Dependency>, String> {
    let mut found: BTreeMap<(Vec<String>, String), BTreeMap<String, String>> = BTreeMap::new();
    for (path, value) in entries {
        let start = if path.first().is_some_and(|s| s == "target") {
            2
        } else {
            0
        };
        match path.get(start).map(String::as_str) {
            Some("dependencies" | "build-dependencies" | "dev-dependencies") => {}
            _ => continue,
        }
        let Some(key) = path.get(start + 1) else {
            continue;
        };
        // A seção completa (inclui o predicado target) faz parte da chave:
        // ocorrências em seções distintas não colidem.
        let section: Vec<String> = path[..=start].to_vec();
        let attrs = found.entry((section, key.clone())).or_default();
        if value == TABLE_MARKER {
            // Tabela vazia ainda é dependência declarada.
            continue;
        }
        // `nome = "1.0"` é a forma curta de `version = "1.0"`.
        let attr = path.get(start + 2).map_or("version", String::as_str);
        if attrs.insert(attr.to_owned(), value.clone()).is_some() {
            return Err(format!("atributo duplicado em `{key}.{attr}`"));
        }
    }
    let mut result = Vec::new();
    for ((section, key), mut attrs) in found {
        if !valid_package_name(&key) {
            return Err(format!("nome de dependência inválido: `{key}`"));
        }
        let dev = section.last().map(String::as_str) == Some("dev-dependencies");
        let mut inherited = false;
        match attrs.get("workspace").map(String::as_str) {
            Some("true") => {
                let base = workspace.get(&key).ok_or_else(|| {
                    format!("`{key}.workspace = true` sem entrada em [workspace.dependencies]")
                })?;
                // Atributos locais (ex.: features) vencem; o resto é herdado.
                for (attr, value) in base {
                    attrs.entry(attr.clone()).or_insert_with(|| value.clone());
                }
                attrs.remove("workspace");
                inherited = true;
            }
            Some("false") | None => {}
            Some(other) => {
                return Err(format!(
                    "`{key}.workspace` deve ser booleano, achado `{other}`"
                ));
            }
        }
        let dep = Dependency {
            key,
            attrs,
            dev,
            inherited,
        };
        if !valid_package_name(dep.package()) {
            return Err(format!(
                "`{}.package` inválido: `{}`",
                dep.key,
                dep.package()
            ));
        }
        result.push(dep);
    }
    Ok(result)
}

/// Compara por segmentos separados por `-` ou `_`: `hyper-util` e `aws-sdk-s3`
/// são proibidos, `hypervisor-tools` não.
fn is_banned(name: &str, banned: &[String]) -> bool {
    name.to_ascii_lowercase()
        .split(['-', '_'])
        .any(|segment| banned.iter().any(|b| b == segment))
}

/// Isolamento do núcleo julga os DOIS nomes da dependência — a chave
/// (apelido) e o pacote real —, mesma semântica do verificador Python:
/// `tokio = { package = "serde" }` reprova pelo apelido e
/// `net = { package = "tokio" }` pelo pacote. (Aresta interna, ao
/// contrário, é julgada só pelo pacote real: apelido `engine-*` com
/// pacote inocente não é dependência do crate apelidado.)
fn isolation_banned(dep: &Dependency, banned: &[String]) -> bool {
    is_banned(&dep.key, banned) || is_banned(dep.package(), banned)
}

/// Arestas internas que entram no build (dev-dependencies ficam de fora).
fn internal_graph(policy: &Policy) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut graph = BTreeMap::new();
    for name in &policy.crates {
        let targets = dependencies(&crate_manifest(name)?)?
            .iter()
            .filter(|dep| !dep.dev)
            .filter_map(|dep| dep.internal_target().map(str::to_owned))
            .collect();
        graph.insert(name.clone(), targets);
    }
    Ok(graph)
}

fn visit_node(
    node: &str,
    graph: &BTreeMap<String, BTreeSet<String>>,
    stack: &mut Vec<String>,
    done: &mut BTreeSet<String>,
) -> Option<Vec<String>> {
    if let Some(position) = stack.iter().position(|item| item == node) {
        let mut cycle: Vec<String> = stack[position..].to_vec();
        cycle.push(node.to_owned());
        return Some(cycle);
    }
    if done.contains(node) {
        return None;
    }
    stack.push(node.to_owned());
    for next in graph.get(node).into_iter().flatten() {
        if let Some(cycle) = visit_node(next, graph, stack, done) {
            return Some(cycle);
        }
    }
    stack.pop();
    done.insert(node.to_owned());
    None
}

fn find_cycle(graph: &BTreeMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
    let mut done = BTreeSet::new();
    graph
        .keys()
        .find_map(|node| visit_node(node, graph, &mut Vec::new(), &mut done))
}

fn edge_violations(graph: &BTreeMap<String, BTreeSet<String>>, policy: &Policy) -> Vec<String> {
    let mut violations = Vec::new();
    for (from, banned) in &policy.forbidden_edges {
        for to in graph.get(from).into_iter().flatten() {
            if banned.contains(to) {
                violations.push(format!("engine-{from} -> engine-{to}"));
            }
        }
    }
    violations
}

#[test]
fn workspace_lists_exactly_the_policy_crates() -> Result<(), String> {
    let policy = load_policy()?;
    let root = workspace_root();
    for name in &policy.crates {
        assert!(
            root.join("crates").join(name).join("Cargo.toml").is_file(),
            "crate `{name}`: crates/{name}/Cargo.toml não existe"
        );
    }

    let entries = read_manifest("Cargo.toml")?;
    let raw = entries
        .iter()
        .find(|(path, _)| path.join(".") == "workspace.members")
        .map(|(_, value)| value.as_str())
        .ok_or("Cargo.toml raiz sem `[workspace] members`")?;
    let inner = raw.trim_start_matches('[').trim_end_matches(']');
    let mut members: Vec<String> = split_top(inner, ',')
        .into_iter()
        .filter(|item| !item.is_empty())
        .map(unquote)
        .collect();
    members.sort();

    let mut expected: Vec<String> = policy
        .crates
        .iter()
        .map(|n| format!("crates/{n}"))
        .collect();
    expected.sort();
    assert_eq!(
        members, expected,
        "`[workspace] members` deve listar exatamente os crates da política"
    );
    Ok(())
}

#[test]
fn internal_dependencies_respect_the_allowed_direction() -> Result<(), String> {
    let policy = load_policy()?;
    let graph = internal_graph(&policy)?;
    let violations = edge_violations(&graph, &policy);
    assert!(violations.is_empty(), "arestas proibidas: {violations:?}");
    Ok(())
}

#[test]
fn core_crates_stay_isolated_from_network_and_cloud() -> Result<(), String> {
    let policy = load_policy()?;
    let mut violations = Vec::new();
    for name in &policy.core_crates {
        for dep in dependencies(&crate_manifest(name)?)? {
            if isolation_banned(&dep, &policy.isolation_banned) {
                violations.push(format!(
                    "engine-{name} -> {} (pacote {})",
                    dep.key,
                    dep.package()
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "crates do núcleo com dependência proibida: {violations:?}"
    );
    Ok(())
}

/// ADR 0009: o runtime WASM (e seu timer de parede) fica só em `engine-script`.
#[test]
fn wasmtime_is_restricted_to_the_script_crate() -> Result<(), String> {
    let policy = load_policy()?;
    let mut users = BTreeSet::new();
    for name in &policy.crates {
        for dep in dependencies(&crate_manifest(name)?)? {
            if dep.package().starts_with("wasmtime") {
                users.insert(name.as_str());
            }
        }
    }
    assert_eq!(users, BTreeSet::from(["script"]));
    Ok(())
}

#[test]
fn every_crate_inherits_workspace_metadata_and_lints() -> Result<(), String> {
    let mut violations = Vec::new();
    let root_entries = read_manifest("Cargo.toml")?;
    let publish_false = root_entries
        .iter()
        .any(|(path, value)| path.join(".") == "workspace.package.publish" && value == "false");
    if !publish_false {
        violations.push("raiz: falta `publish = false` em [workspace.package]".to_owned());
    }
    let policy = load_policy()?;
    for name in &policy.crates {
        let entries = crate_manifest(name)?;
        let required = [
            "package.version.workspace",
            "package.edition.workspace",
            "package.license.workspace",
            "package.publish.workspace",
            "lints.workspace",
        ];
        for key in required {
            let inherited = entries
                .iter()
                .any(|(path, value)| path.join(".") == key && value == "true");
            if !inherited {
                violations.push(format!("engine-{name}: falta `{key} = true`"));
            }
        }
        let package_name = entries
            .iter()
            .find(|(path, _)| path.join(".") == "package.name")
            .map(|(_, value)| value.as_str());
        if package_name != Some(&format!("engine-{name}")) {
            violations.push(format!(
                "crates/{name}: package.name deveria ser engine-{name}, achado {package_name:?}"
            ));
        }
    }
    assert!(violations.is_empty(), "herança ausente: {violations:?}");
    Ok(())
}

#[test]
fn internal_dependencies_point_to_existing_crates_by_path() -> Result<(), String> {
    let policy = load_policy()?;
    let mut violations = Vec::new();
    for name in &policy.crates {
        for dep in dependencies(&crate_manifest(name)?)? {
            let path = dep.attrs.get("path");
            let Some(target) = dep.internal_target() else {
                if let Some(path) = path {
                    violations.push(format!(
                        "engine-{name}: `{}` usa path `{path}` sem ser engine-*",
                        dep.key
                    ));
                }
                continue;
            };
            if !policy.crates.iter().any(|c| c == target) {
                violations.push(format!("engine-{name}: engine-{target} não existe"));
            }
            let expected = if dep.inherited {
                format!("crates/{target}")
            } else {
                format!("../{target}")
            };
            if path != Some(&expected) {
                violations.push(format!(
                    "engine-{name}: engine-{target} precisa de path = \"{expected}\", achado {path:?}"
                ));
            }
            if dep.attrs.contains_key("version") {
                violations.push(format!(
                    "engine-{name}: engine-{target} não pode declarar `version`"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "dependências internas inválidas: {violations:?}"
    );
    Ok(())
}

#[test]
fn internal_dependency_graph_is_acyclic() -> Result<(), String> {
    let cycle = find_cycle(&internal_graph(&load_policy()?)?);
    assert!(cycle.is_none(), "ciclo entre crates engine-*: {cycle:?}");
    Ok(())
}

#[test]
fn cycle_detector_reports_a_synthetic_cycle() {
    let graph: BTreeMap<String, BTreeSet<String>> = [("a", "b"), ("b", "c"), ("c", "a")]
        .into_iter()
        .map(|(from, to)| (from.to_owned(), BTreeSet::from([to.to_owned()])))
        .collect();
    assert_eq!(
        find_cycle(&graph),
        Some(["a", "b", "c", "a"].map(str::to_owned).to_vec()),
        "o DFS deveria encontrar o ciclo a -> b -> c -> a"
    );

    let self_loop: BTreeMap<String, BTreeSet<String>> =
        [("a".to_owned(), BTreeSet::from(["a".to_owned()]))]
            .into_iter()
            .collect();
    assert_eq!(
        find_cycle(&self_loop),
        Some(["a", "a"].map(str::to_owned).to_vec()),
        "o DFS deveria encontrar o auto-loop a -> a"
    );

    let diamond: BTreeMap<String, BTreeSet<String>> = [
        ("a", vec!["b", "c"]),
        ("b", vec!["d"]),
        ("c", vec!["d"]),
        ("d", vec![]),
    ]
    .into_iter()
    .map(|(from, tos)| {
        (
            from.to_owned(),
            tos.into_iter().map(str::to_owned).collect(),
        )
    })
    .collect();
    assert_eq!(find_cycle(&diamond), None, "diamante é acíclico");
}

#[test]
fn parser_reads_every_supported_dependency_form() -> Result<(), String> {
    let entries = parse(
        r#"
[package]
description = "tokio # [dependencies]"
[dependencies]
alias = { package = "tokio", version = "1", features = [
    "rt", # comentário
] }
engine-ir.path = "../ir"
hypervisor-tools = "1"
[target.'cfg(target_os = "linux")'.dependencies.hyper-util]
version = "0.1"
"#,
    )?;
    let found: Vec<(String, bool)> = dependencies(&entries)?
        .iter()
        .map(|dep| {
            (
                dep.package().to_owned(),
                is_banned(dep.package(), &["tokio".to_owned(), "hyper".to_owned()]),
            )
        })
        .collect();
    let expected = [
        ("tokio", true),
        ("engine-ir", false),
        ("hyper-util", true),
        ("hypervisor-tools", false),
    ];
    assert_eq!(found.len(), expected.len(), "dependências lidas: {found:?}");
    for (name, banned) in expected {
        assert!(
            found.contains(&(name.to_owned(), banned)),
            "esperado ({name}, {banned}) em {found:?}"
        );
    }
    Ok(())
}

#[test]
fn parser_keeps_same_alias_in_distinct_sections() -> Result<(), String> {
    // Regressão: o mesmo apelido em seções distintas não pode se
    // sobrescrever e esconder uma dependência proibida ou aresta.
    let entries = parse(
        r#"
[dependencies]
net = { package = "tokio", version = "1" }
dep = { package = "engine-render", path = "../render" }

[target.'cfg(target_os = "windows")'.dependencies]
net = { package = "serde", version = "1" }

[build-dependencies]
dep = { package = "engine-ir", path = "../ir" }
"#,
    )?;
    let packages: Vec<String> = dependencies(&entries)?
        .iter()
        .map(|dep| dep.package().to_owned())
        .collect();
    for expected in ["tokio", "serde", "engine-render", "engine-ir"] {
        assert!(
            packages.iter().any(|name| name == expected),
            "esperado {expected} em {packages:?}"
        );
    }
    Ok(())
}

#[test]
fn malformed_table_header_is_rejected() {
    assert!(parse("[dependencies] lixo = 1\n").is_err());
    assert!(parse("[[dependencies]]\n").is_err());
    assert!(parse("[dependencies\n").is_err());
}

/// Prova negativa da fonte única: a mesma política que o CI lê reprova uma
/// aresta sintética proibida neste caminho (Rust), como o verificador
/// Python reprova no dele (test_architecture_policy.py).
/// Paridade Python×Rust: os mesmos fixtures adversariais são
/// exercitados pelo unittest do verificador Python. Só `valid.json`
/// pode ser aceito; todo o resto reprova nos dois caminhos.
#[test]
fn shared_policy_fixtures_match_the_python_verifier() -> Result<(), String> {
    let dir = workspace_root().join(".github/scripts/fixtures/policy");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|e| format!("fixtures ilegíveis em {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort();
    assert!(
        names.iter().any(|n| n == "valid.json") && names.len() > 10,
        "fixtures compartilhados incompletos: {names:?}"
    );
    for name in &names {
        let text = fs::read_to_string(dir.join(name))
            .map_err(|e| format!("fixture {name} ilegível: {e}"))?;
        let result = parse_policy(&text);
        if name == "valid.json" {
            assert!(
                result.is_ok(),
                "valid.json deveria passar: {:?}",
                result.err()
            );
        } else {
            assert!(result.is_err(), "{name} deveria reprovar, passou");
        }
    }
    Ok(())
}

/// Paridade Python×Rust sobre manifests: os mesmos fixtures são
/// exercitados pelo unittest do verificador Python, como se fossem o
/// manifest do crate `core` (proibido de depender de engine-runtime,
/// engine-shaders e
/// de nomes com segmento proibido). O prefixo do nome diz o veredito:
/// `isolation-*`/`workspace-isolation-*` reprovam por isolamento,
/// `edge-*`/`workspace-edge-*` por fronteira, `clean-*`/
/// `workspace-clean*` passam e `error-*` reprova como malformado.
#[test]
fn shared_manifest_fixtures_match_the_python_verifier() -> Result<(), String> {
    let policy = load_policy()?;
    let dir = workspace_root().join(".github/scripts/fixtures/manifests");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|e| format!("fixtures ilegíveis em {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(
        names.len() > 10,
        "fixtures compartilhados incompletos: {names:?}"
    );
    for name in &names {
        let path = dir.join(name);
        let (crate_text, workspace) = if path.is_dir() {
            let root_text = fs::read_to_string(path.join("root.toml"))
                .map_err(|e| format!("fixture {name}/root.toml ilegível: {e}"))?;
            let crate_text = fs::read_to_string(path.join("crate.toml"))
                .map_err(|e| format!("fixture {name}/crate.toml ilegível: {e}"))?;
            (crate_text, workspace_dependencies_from(&parse(&root_text)?))
        } else {
            let crate_text =
                fs::read_to_string(&path).map_err(|e| format!("fixture {name} ilegível: {e}"))?;
            (crate_text, BTreeMap::new())
        };
        let stem = name.strip_suffix(".toml").unwrap_or(name);
        let outcome = parse(&crate_text)
            .and_then(|entries| dependencies_with_workspace(&entries, &workspace));
        if stem.starts_with("error-") {
            assert!(outcome.is_err(), "{name} deveria reprovar, passou");
            continue;
        }
        let deps = outcome.map_err(|e| format!("{name}: {e}"))?;
        let isolation = deps
            .iter()
            .any(|dep| isolation_banned(dep, &policy.isolation_banned));
        let targets: BTreeSet<String> = deps
            .iter()
            .filter(|dep| !dep.dev)
            .filter_map(|dep| dep.internal_target().map(str::to_owned))
            .collect();
        let graph: BTreeMap<String, BTreeSet<String>> =
            [("core".to_owned(), targets)].into_iter().collect();
        let edge = !edge_violations(&graph, &policy).is_empty();
        if stem.starts_with("isolation-") || stem.starts_with("workspace-isolation-") {
            assert!(isolation, "{name}: esperado isolamento, deps sem proibido");
        } else if stem.starts_with("edge-") || stem.starts_with("workspace-edge-") {
            assert!(edge, "{name}: esperado fronteira proibida");
        } else if stem.starts_with("clean-") || stem.starts_with("workspace-clean") {
            assert!(
                !isolation && !edge,
                "{name} deveria passar (isolation={isolation}, edge={edge})"
            );
        } else {
            return Err(format!("fixture sem prefixo de veredito: {name}"));
        }
    }
    Ok(())
}

#[test]
fn real_policy_shaders_edges_match_decision_91() -> Result<(), String> {
    // #91 (fatia 1): `engine-mcp` é composition root e pode depender de
    // `engine-shaders`; núcleo, runtime, export e script continuam
    // proibidos, e `render` mantém a exceção futura da #88.
    let policy = load_policy()?;
    for crate_name in [
        "ir", "core", "physics", "scene", "runtime", "export", "script",
    ] {
        assert!(
            policy
                .forbidden_edges
                .get(crate_name)
                .is_some_and(|targets| targets.contains("shaders")),
            "{crate_name} deveria proibir shaders"
        );
    }
    for crate_name in ["mcp", "render"] {
        assert!(
            policy
                .forbidden_edges
                .get(crate_name)
                .is_some_and(|targets| !targets.contains("shaders")),
            "{crate_name} não deveria proibir shaders"
        );
    }
    Ok(())
}

#[test]
fn real_policy_artifact_is_a_leaf_with_restricted_consumers() -> Result<(), String> {
    // #49 (fatia 3): `engine-artifact` é folha — não depende de nenhum
    // crate interno — e só `core` (reexportação de compatibilidade),
    // `shaders`, `assets` e `export` podem depender dele. Todo o resto
    // (ir, physics, scene, render, runtime, mcp, script) é proibido, e
    // `shaders` não pode depender de nenhum outro crate interno além
    // dele. O isolamento de rede/nuvem do núcleo também cobre a folha.
    let policy = load_policy()?;
    let artifact_forbidden = policy
        .forbidden_edges
        .get("artifact")
        .ok_or("política sem entrada para `artifact`")?;
    for other in policy.crates.iter().filter(|name| *name != "artifact") {
        assert!(
            artifact_forbidden.contains(other),
            "artifact (folha) deveria proibir {other}"
        );
    }
    for consumer in ["core", "shaders", "assets", "export"] {
        assert!(
            policy
                .forbidden_edges
                .get(consumer)
                .is_some_and(|targets| !targets.contains("artifact")),
            "{consumer} deveria poder depender de artifact"
        );
    }
    for banned in [
        "ir", "physics", "scene", "render", "runtime", "mcp", "script",
    ] {
        assert!(
            policy
                .forbidden_edges
                .get(banned)
                .is_some_and(|targets| targets.contains("artifact")),
            "{banned} deveria proibir artifact"
        );
    }
    let shaders_forbidden = policy
        .forbidden_edges
        .get("shaders")
        .ok_or("política sem entrada para `shaders`")?;
    for other in policy
        .crates
        .iter()
        .filter(|name| *name != "shaders" && *name != "artifact")
    {
        assert!(
            shaders_forbidden.contains(other),
            "shaders só pode depender de artifact; deveria proibir {other}"
        );
    }
    assert!(
        policy.core_crates.iter().any(|name| name == "artifact"),
        "artifact deveria estar sob o isolamento do núcleo (core_crates)"
    );
    Ok(())
}

#[test]
fn policy_rejects_a_synthetic_forbidden_edge() -> Result<(), String> {
    let policy = load_policy()?;
    let graph: BTreeMap<String, BTreeSet<String>> =
        [("ir".to_owned(), BTreeSet::from(["core".to_owned()]))]
            .into_iter()
            .collect();
    assert_eq!(
        edge_violations(&graph, &policy),
        ["engine-ir -> engine-core"]
    );
    Ok(())
}
