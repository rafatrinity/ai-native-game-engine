//! Testes de arquitetura do workspace (issue #4).
//!
//! Leem os `Cargo.toml` com um parser mínimo, só com `std`. Ele cobre o
//! subconjunto de TOML usado em manifests, não a linguagem inteira.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

const CRATES: [&str; 8] = [
    "ir", "core", "physics", "scene", "render", "runtime", "mcp", "export",
];

const FORBIDDEN_EDGES: [(&str, &[&str]); 8] = [
    (
        "ir",
        &[
            "core", "physics", "scene", "render", "runtime", "mcp", "export",
        ],
    ),
    (
        "core",
        &["physics", "scene", "render", "runtime", "mcp", "export"],
    ),
    ("physics", &["scene", "render", "runtime", "mcp", "export"]),
    ("scene", &["physics", "render", "runtime", "mcp", "export"]),
    ("render", &["physics", "runtime", "mcp", "export"]),
    ("runtime", &["mcp", "export"]),
    ("mcp", &["export"]),
    ("export", &["mcp"]),
];

const CORE_CRATES: [&str; 4] = ["ir", "core", "physics", "scene"];

const ISOLATION_BANNED: [&str; 12] = [
    "tokio", "reqwest", "hyper", "tonic", "prost", "webrtc", "nvenc", "aws", "gcp", "azure",
    "axum", "actix",
];

/// Caminho completo de uma chave (tabela + chave) e seu valor bruto.
type Entry = (Vec<String>, String);

struct Dependency {
    /// Nome da chave no manifest (pode ser um apelido).
    key: String,
    /// Atributos: `path`, `version`, `package`, `workspace`...
    attrs: BTreeMap<String, String>,
    dev: bool,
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
            table = key_path(logical.trim_matches(|c| c == '[' || c == ']'));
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

/// Dependências de `[dependencies]`, `[dev-dependencies]`,
/// `[build-dependencies]` e das variantes `[target.*]`.
fn dependencies(entries: &[Entry]) -> Vec<Dependency> {
    let mut found: BTreeMap<(bool, String), BTreeMap<String, String>> = BTreeMap::new();
    for (path, value) in entries {
        let start = if path.first().is_some_and(|s| s == "target") {
            2
        } else {
            0
        };
        let dev = match path.get(start).map(String::as_str) {
            Some("dependencies" | "build-dependencies") => false,
            Some("dev-dependencies") => true,
            _ => continue,
        };
        let Some(key) = path.get(start + 1) else {
            continue;
        };
        let attrs = found.entry((dev, key.clone())).or_default();
        // `nome = "1.0"` é a forma curta de `version = "1.0"`.
        let attr = path.get(start + 2).map_or("version", String::as_str);
        attrs.insert(attr.to_owned(), value.clone());
    }
    found
        .into_iter()
        .map(|((dev, key), attrs)| Dependency { key, attrs, dev })
        .collect()
}

/// Compara por segmentos separados por `-` ou `_`: `hyper-util` e `aws-sdk-s3`
/// são proibidos, `hypervisor-tools` não.
fn is_banned(name: &str) -> bool {
    name.split(['-', '_'])
        .any(|segment| ISOLATION_BANNED.contains(&segment))
}

/// Arestas internas que entram no build (dev-dependencies ficam de fora).
fn internal_graph() -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut graph = BTreeMap::new();
    for name in CRATES {
        let targets = dependencies(&crate_manifest(name)?)
            .iter()
            .filter(|dep| !dep.dev)
            .filter_map(|dep| dep.internal_target().map(str::to_owned))
            .collect();
        graph.insert(name.to_owned(), targets);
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
        let mut cycle: Vec<String> = stack.iter().skip(position).cloned().collect();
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

#[test]
fn workspace_lists_exactly_the_eight_expected_crates() -> Result<(), String> {
    let root = workspace_root();
    for name in CRATES {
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

    let mut expected: Vec<String> = CRATES.iter().map(|n| format!("crates/{n}")).collect();
    expected.sort();
    assert_eq!(
        members, expected,
        "`[workspace] members` deve listar exatamente os 8 crates esperados"
    );
    Ok(())
}

#[test]
fn internal_dependencies_respect_the_allowed_direction() -> Result<(), String> {
    let graph = internal_graph()?;
    let mut violations = Vec::new();
    for (from, banned) in FORBIDDEN_EDGES {
        for to in graph.get(from).into_iter().flatten() {
            if banned.contains(&to.as_str()) {
                violations.push(format!("engine-{from} -> engine-{to}"));
            }
        }
    }
    assert!(violations.is_empty(), "arestas proibidas: {violations:?}");
    Ok(())
}

#[test]
fn core_crates_stay_isolated_from_network_and_cloud() -> Result<(), String> {
    let mut violations = Vec::new();
    for name in CORE_CRATES {
        for dep in dependencies(&crate_manifest(name)?) {
            if is_banned(&dep.key) || is_banned(dep.package()) {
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

#[test]
fn every_crate_inherits_workspace_metadata_and_lints() -> Result<(), String> {
    let mut violations = Vec::new();
    for name in CRATES {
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
    }
    assert!(violations.is_empty(), "herança ausente: {violations:?}");
    Ok(())
}

#[test]
fn internal_dependencies_point_to_existing_crates_by_path() -> Result<(), String> {
    let mut violations = Vec::new();
    for name in CRATES {
        for dep in dependencies(&crate_manifest(name)?) {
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
            if !CRATES.contains(&target) {
                violations.push(format!("engine-{name}: engine-{target} não existe"));
            }
            let expected = format!("../{target}");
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
    let cycle = find_cycle(&internal_graph()?);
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
    let found: Vec<(String, bool)> = dependencies(&entries)
        .iter()
        .map(|dep| (dep.package().to_owned(), is_banned(dep.package())))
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
