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
        while chars.get(*i).is_some_and(|c| c.is_whitespace()) {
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
                                Some('n') => out.push('\n'),
                                Some('t') => out.push('\t'),
                                Some('r') => out.push('\r'),
                                other => return Err(format!("escape JSON inválido: {other:?}")),
                            }
                            *i += 1;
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

fn load_policy() -> Result<Policy, String> {
    let path = workspace_root().join("architecture/crate-boundaries.json");
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("não foi possível ler {}: {e}", path.display()))?;
    let Json::Obj(fields) = parse_json(&text)? else {
        return Err("política: raiz deve ser objeto".to_owned());
    };
    let get = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
            .ok_or_else(|| format!("política sem `{name}`"))
    };
    let crates = json_strings(get("crates")?)?;
    let Json::Obj(edges) = get("forbidden_edges")? else {
        return Err("política: `forbidden_edges` deve ser objeto".to_owned());
    };
    let mut forbidden_edges = BTreeMap::new();
    for (crate_name, targets) in edges {
        forbidden_edges.insert(
            crate_name.clone(),
            json_strings(targets)?.into_iter().collect(),
        );
    }
    if forbidden_edges.len() != crates.len()
        || crates.iter().any(|c| !forbidden_edges.contains_key(c))
    {
        return Err("política: `forbidden_edges` deve ter uma entrada por crate".to_owned());
    }
    Ok(Policy {
        crates,
        forbidden_edges,
        core_crates: json_strings(get("core_crates")?)?,
        isolation_banned: json_strings(get("isolation_banned")?)?,
    })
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

fn unquote(text: &str) -> String {
    text.trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_owned()
}

fn key_path(text: &str) -> Vec<String> {
    split_top(text, '.').into_iter().map(unquote).collect()
}

/// Registra `chave = valor`, expandindo tabelas inline em caminhos completos.
fn insert(prefix: &[String], assignment: &str, out: &mut Vec<Entry>) -> Result<(), String> {
    let mut parts = split_top(assignment, '=').into_iter();
    let key = parts.next().unwrap_or_default();
    let value = parts.collect::<Vec<_>>().join("=");
    if key.is_empty() || value.is_empty() {
        return Err(format!("linha não reconhecida: `{assignment}`"));
    }
    let mut path = prefix.to_vec();
    path.extend(key_path(key));

    match value.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
        Some(inner) => {
            for item in split_top(inner, ',') {
                if !item.is_empty() {
                    insert(&path, item, out)?;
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
                Some(inner) => table = key_path(inner),
                None => {
                    return Err(format!("cabeçalho de tabela malformado: `{logical}`"));
                }
            }
        } else if !logical.is_empty() {
            insert(&table, logical, &mut entries)?;
        }
    }
    if pending.trim().is_empty() {
        Ok(entries)
    } else {
        Err("colchete ou chave sem fechamento".to_owned())
    }
}

/// Dependências declaradas em `[workspace.dependencies]` no `Cargo.toml`
/// raiz, por chave, para resolver `workspace = true` nos crates.
fn workspace_dependencies() -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    let mut found: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (path, value) in read_manifest("Cargo.toml")? {
        if path.first().map(String::as_str) != Some("workspace")
            || path.get(1).map(String::as_str) != Some("dependencies")
        {
            continue;
        }
        let Some(key) = path.get(2) else {
            continue;
        };
        let attr = path.get(3).map_or("version", String::as_str);
        found
            .entry(key.clone())
            .or_default()
            .insert(attr.to_owned(), value);
    }
    Ok(found)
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
    let workspace = workspace_dependencies()?;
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
        // `nome = "1.0"` é a forma curta de `version = "1.0"`.
        let attr = path.get(start + 2).map_or("version", String::as_str);
        attrs.insert(attr.to_owned(), value.clone());
    }
    let mut result = Vec::new();
    for ((section, key), mut attrs) in found {
        let dev = section.last().map(String::as_str) == Some("dev-dependencies");
        let mut inherited = false;
        if attrs.get("workspace").map(String::as_str) == Some("true") {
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
        result.push(Dependency {
            key,
            attrs,
            dev,
            inherited,
        });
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
fn workspace_lists_exactly_the_nine_expected_crates() -> Result<(), String> {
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
        "`[workspace] members` deve listar exatamente os 9 crates esperados"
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
            if is_banned(&dep.key, &policy.isolation_banned)
                || is_banned(dep.package(), &policy.isolation_banned)
            {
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
