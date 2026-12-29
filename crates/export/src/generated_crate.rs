//! Validador local do template de crate gerado por IA (ADR 0011).
//!
//! O build de código gerado executa código nativo fora do sandbox WASM
//! (`build.rs`, proc-macros). Antes de qualquer worker cloud (M5), o
//! template aceito é fechado: sem `build.rs`, sem proc-macro, sem
//! dependência fora de `vendor/`, com `Cargo.lock` na raiz, sem
//! `[patch]`, sem `links`. Este
//! validador é a metade local e executável desse contrato: recebe o
//! texto do `Cargo.toml` e a lista de caminhos relativos do template e
//! reprova, nomeando a regra, qualquer desvio. Entrada ambígua ou fora
//! do subconjunto TOML suportado reprova (fail-closed), nunca passa em
//! silêncio.
//!
//! Limite honesto: o manifesto sozinho não prova que uma dependência
//! vendorizada não é proc-macro por dentro — isso exige inspecionar o
//! manifesto de cada crate em `vendor/` com o mesmo validador (o worker
//! do M5 valida a árvore inteira) e, no build, o isolamento forte do
//! ADR 0011. Aqui, dependência só entra vendorizada justamente para essa
//! inspeção ser possível sem rede.

use std::collections::BTreeMap;
use std::fmt;

/// Template de crate gerado a validar.
#[derive(Debug, Clone, Copy)]
pub struct GeneratedCrateTemplate<'a> {
    /// Texto completo do `Cargo.toml` do crate gerado.
    pub cargo_toml: &'a str,
    /// Caminhos relativos (separador `/`) de todos os arquivos do template.
    pub files: &'a [&'a str],
}

/// Uma violação do contrato, com regra estável e detalhe legível.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateViolation {
    /// Código estável da regra violada (ex.: `BUILD_RS_PRESENT`).
    pub rule: &'static str,
    /// Detalhe concreto (arquivo, seção ou chave) da violação.
    pub detail: String,
}

/// Erro de validação: todas as violações encontradas, em ordem estável.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// Violações encontradas; nunca vazio quando o erro é retornado.
    pub violations: Vec<TemplateViolation>,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, violation) in self.violations.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write!(f, "{}: {}", violation.rule, violation.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for TemplateError {}

fn violation(rule: &'static str, detail: impl Into<String>) -> TemplateViolation {
    TemplateViolation {
        rule,
        detail: detail.into(),
    }
}

/// Valida o template contra o contrato do ADR 0011.
///
/// Retorna `Ok(())` só para o template limpo; qualquer violação ou
/// manifesto fora do subconjunto suportado retorna [`TemplateError`]
/// com todas as violações detectáveis.
pub fn validate_generated_crate(
    template: &GeneratedCrateTemplate<'_>,
) -> Result<(), TemplateError> {
    let mut violations = Vec::new();
    validate_files(template.files, &mut violations);
    match parse_manifest(template.cargo_toml) {
        Ok(root) => validate_manifest(&root, &mut violations),
        Err(detail) => violations.push(violation("MANIFEST_MALFORMED", detail)),
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(TemplateError { violations })
    }
}

fn validate_files(files: &[&str], violations: &mut Vec<TemplateViolation>) {
    let mut has_manifest = false;
    let mut has_lockfile = false;
    let mut has_lib = false;
    for file in files {
        if file.is_empty()
            || file.starts_with('/')
            || file.contains('\\')
            || file.split('/').any(|part| part == ".." || part.is_empty())
        {
            violations.push(violation(
                "FILE_PATH_INVALID",
                format!("caminho fora do template: {file:?}"),
            ));
            continue;
        }
        if *file == "Cargo.toml" {
            has_manifest = true;
        }
        if *file == "Cargo.lock" {
            has_lockfile = true;
        }
        if *file == "src/lib.rs" {
            has_lib = true;
        }
        if file == &"build.rs" || file.ends_with("/build.rs") {
            violations.push(violation(
                "BUILD_RS_PRESENT",
                format!("script de build proibido: {file}"),
            ));
        }
        if file.starts_with(".cargo/") {
            violations.push(violation(
                "CARGO_CONFIG_PRESENT",
                format!("configuração local do cargo proibida: {file}"),
            ));
        }
    }
    if !has_manifest {
        violations.push(violation(
            "MANIFEST_MISSING",
            "template sem Cargo.toml na raiz",
        ));
    }
    if !has_lockfile {
        violations.push(violation(
            "LOCKFILE_MISSING",
            "template sem Cargo.lock na raiz (build reproduzível exige lock)",
        ));
    }
    if !has_lib {
        violations.push(violation(
            "LIB_MISSING",
            "template sem src/lib.rs (crate gerado é biblioteca)",
        ));
    }
}

// ---------------------------------------------------------------------------
// Subconjunto TOML: tabelas, chaves pontilhadas, strings, bool, inteiro,
// array e tabela inline. Qualquer outra construção é malformada aqui.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Bool(bool),
    Int(i64),
    Array(Vec<Value>),
    Table(BTreeMap<String, Value>),
}

impl Value {
    fn as_table(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Table(table) => Some(table),
            _ => None,
        }
    }
}

/// Como uma tabela nasceu: implícita (pai de cabeçalho ou de chave
/// pontilhada) pode ser declarada explicitamente uma vez; explícita
/// (cabeçalho) e inline (fechada) não podem ser redeclaradas nem
/// estendidas por chave pontilhada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableOrigin {
    Implicit,
    Explicit,
    Inline,
}

fn parse_manifest(text: &str) -> Result<BTreeMap<String, Value>, String> {
    let mut root = BTreeMap::new();
    let mut origins: BTreeMap<Vec<String>, TableOrigin> = BTreeMap::new();
    let mut section: Vec<String> = Vec::new();
    let mut pending = String::new();
    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim().to_string();
        if pending.is_empty() && line.is_empty() {
            continue;
        }
        if !pending.is_empty() {
            pending.push(' ');
        }
        pending.push_str(&line);
        if bracket_depth(&pending)? > 0 {
            continue;
        }
        let statement = std::mem::take(&mut pending);
        if statement.starts_with('[') {
            section = parse_section_header(&statement)?;
            declare_table(&mut root, &mut origins, &section)
                .map_err(|detail| format!("seção duplicada ou conflitante: {detail}"))?;
        } else {
            let (key_path, value_text) = split_assignment(&statement)?;
            let value = parse_value(value_text.trim())?;
            let mut full_path = section.clone();
            full_path.extend(key_path);
            insert_value(&mut root, &mut origins, section.len(), &full_path, value)
                .map_err(|detail| format!("chave duplicada ou conflitante: {detail}"))?;
        }
    }
    if !pending.is_empty() {
        return Err("expressão não fechada no fim do manifesto".to_string());
    }
    Ok(root)
}

fn strip_comment(line: &str) -> &str {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_basic => escaped = true,
            '"' if !in_literal => in_basic = !in_basic,
            '\'' if !in_basic => in_literal = !in_literal,
            '#' if !in_basic && !in_literal => return &line[..index],
            _ => {}
        }
    }
    line
}

fn bracket_depth(text: &str) -> Result<i32, String> {
    let mut depth = 0i32;
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_basic => escaped = true,
            '"' if !in_literal => in_basic = !in_basic,
            '\'' if !in_basic => in_literal = !in_literal,
            '[' | '{' if !in_basic && !in_literal => depth += 1,
            ']' | '}' if !in_basic && !in_literal => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("fechamento sem abertura: {text}"));
                }
            }
            _ => {}
        }
    }
    if in_basic || in_literal {
        return Err(format!("string não fechada: {text}"));
    }
    Ok(depth)
}

fn parse_section_header(statement: &str) -> Result<Vec<String>, String> {
    if statement.starts_with("[[") {
        return Err(format!("array de tabelas não suportado: {statement}"));
    }
    let inner = statement
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(|| format!("cabeçalho de seção inválido: {statement}"))?;
    parse_key_path(inner.trim())
}

fn parse_key_path(text: &str) -> Result<Vec<String>, String> {
    if text.is_empty() {
        return Err("chave vazia".to_string());
    }
    let mut parts = Vec::new();
    for part in text.split('.') {
        let part = part.trim();
        let unquoted = if let Some(inner) = part
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        {
            inner.to_string()
        } else if let Some(inner) = part
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
        {
            inner.to_string()
        } else if !part.is_empty()
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            part.to_string()
        } else {
            return Err(format!("chave inválida: {part:?}"));
        };
        if unquoted.is_empty() {
            return Err("chave vazia".to_string());
        }
        parts.push(unquoted);
    }
    Ok(parts)
}

fn split_assignment(statement: &str) -> Result<(Vec<String>, &str), String> {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (index, ch) in statement.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_basic => escaped = true,
            '"' if !in_literal => in_basic = !in_basic,
            '\'' if !in_basic => in_literal = !in_literal,
            '=' if !in_basic && !in_literal => {
                let key_path = parse_key_path(statement[..index].trim())?;
                return Ok((key_path, &statement[index + 1..]));
            }
            _ => {}
        }
    }
    Err(format!("linha sem atribuição: {statement}"))
}

/// Atravessa `path` criando tabelas implícitas onde faltam. Tabela
/// inline é fechada: atravessá-la (estender por chave pontilhada ou
/// declarar subseção) é conflito, assim como atravessar não-tabela.
fn ensure_table<'a>(
    root: &'a mut BTreeMap<String, Value>,
    origins: &mut BTreeMap<Vec<String>, TableOrigin>,
    explicit_ok_until: usize,
    path: &[String],
) -> Result<&'a mut BTreeMap<String, Value>, String> {
    let mut current = root;
    let mut prefix: Vec<String> = Vec::new();
    for part in path {
        prefix.push(part.clone());
        let existed = current.contains_key(part);
        let entry = current
            .entry(part.clone())
            .or_insert_with(|| Value::Table(BTreeMap::new()));
        match entry {
            Value::Table(table) => {
                match origins.get(&prefix) {
                    Some(TableOrigin::Inline) => return Err(prefix.join(".")),
                    // Explícita só se atravessa como ancestral da seção
                    // corrente (ou pai de cabeçalho); além disso, chave
                    // pontilhada estaria redefinindo a tabela.
                    Some(TableOrigin::Explicit) if prefix.len() > explicit_ok_until => {
                        return Err(prefix.join("."));
                    }
                    Some(_) => {}
                    None if existed => return Err(prefix.join(".")),
                    None => {
                        origins.insert(prefix.clone(), TableOrigin::Implicit);
                    }
                }
                current = table;
            }
            _ => return Err(path.join(".")),
        }
    }
    Ok(current)
}

/// Declaração explícita `[path]`: os pais nascem implícitos e o alvo
/// só aceita nascer agora ou ter nascido implícito. Redeclarar tabela
/// explícita ou inline — mesmo vazia, sem nada para fundir — reprova.
fn declare_table(
    root: &mut BTreeMap<String, Value>,
    origins: &mut BTreeMap<Vec<String>, TableOrigin>,
    path: &[String],
) -> Result<(), String> {
    let (last, parents) = path.split_last().ok_or_else(|| "chave vazia".to_string())?;
    let parent = ensure_table(root, origins, usize::MAX, parents)?;
    match parent.get_mut(last) {
        None => {
            parent.insert(last.clone(), Value::Table(BTreeMap::new()));
            origins.insert(path.to_vec(), TableOrigin::Explicit);
            Ok(())
        }
        Some(Value::Table(_)) if origins.get(path) == Some(&TableOrigin::Implicit) => {
            origins.insert(path.to_vec(), TableOrigin::Explicit);
            Ok(())
        }
        Some(_) => Err(path.join(".")),
    }
}

fn register_inline_table(
    origins: &mut BTreeMap<Vec<String>, TableOrigin>,
    path: &[String],
    table: &BTreeMap<String, Value>,
) {
    origins.insert(path.to_vec(), TableOrigin::Inline);
    for (key, value) in table {
        if let Value::Table(subtable) = value {
            let mut subpath = path.to_vec();
            subpath.push(key.clone());
            register_inline_table(origins, &subpath, subtable);
        }
    }
}

fn insert_value(
    root: &mut BTreeMap<String, Value>,
    origins: &mut BTreeMap<Vec<String>, TableOrigin>,
    section_len: usize,
    path: &[String],
    value: Value,
) -> Result<(), String> {
    let (last, parents) = path.split_last().ok_or_else(|| "chave vazia".to_string())?;
    let table = ensure_table(root, origins, section_len, parents)?;
    if table.contains_key(last) {
        return Err(path.join("."));
    }
    if let Value::Table(inline) = &value {
        register_inline_table(origins, path, inline);
    }
    table.insert(last.clone(), value);
    Ok(())
}

fn parse_value(text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Err("valor vazio".to_string());
    }
    if let Some(rest) = text.strip_prefix('"') {
        if rest.starts_with("\"\"") {
            return Err("string multilinha não suportada".to_string());
        }
        let (value, consumed) = parse_basic_string(text)?;
        if text[consumed..].trim().is_empty() {
            return Ok(Value::Str(value));
        }
        return Err(format!("lixo após string: {text}"));
    }
    if let Some(rest) = text.strip_prefix('\'') {
        if rest.starts_with("''") {
            return Err("string multilinha não suportada".to_string());
        }
        let end = rest
            .find('\'')
            .ok_or_else(|| format!("string literal não fechada: {text}"))?;
        if rest[end + 1..].trim().is_empty() {
            return Ok(Value::Str(rest[..end].to_string()));
        }
        return Err(format!("lixo após string: {text}"));
    }
    match text {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if text.starts_with('[') {
        let inner = text
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .ok_or_else(|| format!("array inválido: {text}"))?;
        let mut items = Vec::new();
        for item in split_top_level(inner)? {
            if !item.trim().is_empty() {
                items.push(parse_value(item.trim())?);
            }
        }
        return Ok(Value::Array(items));
    }
    if text.starts_with('{') {
        let inner = text
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .ok_or_else(|| format!("tabela inline inválida: {text}"))?;
        let mut table = BTreeMap::new();
        let mut origins: BTreeMap<Vec<String>, TableOrigin> = BTreeMap::new();
        for item in split_top_level(inner)? {
            if item.trim().is_empty() {
                continue;
            }
            let (key_path, value_text) = split_assignment(item.trim())?;
            let value = parse_value(value_text.trim())?;
            insert_value(&mut table, &mut origins, 0, &key_path, value)
                .map_err(|detail| format!("chave duplicada na tabela inline: {detail}"))?;
        }
        return Ok(Value::Table(table));
    }
    let digits: String = text.chars().filter(|ch| *ch != '_').collect();
    if let Ok(number) = digits.parse::<i64>() {
        if text
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == '_' || ch == '+' || ch == '-')
        {
            return Ok(Value::Int(number));
        }
    }
    Err(format!("valor fora do subconjunto suportado: {text}"))
}

fn parse_basic_string(text: &str) -> Result<(String, usize), String> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    chars.next();
    let mut escaped = false;
    for (index, ch) in chars {
        if escaped {
            let decoded = match ch {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                _ => return Err(format!("escape não suportado: \\{ch}")),
            };
            value.push(decoded);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Ok((value, index + 1));
        } else {
            value.push(ch);
        }
    }
    Err(format!("string não fechada: {text}"))
}

fn split_top_level(text: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_basic => escaped = true,
            '"' if !in_literal => in_basic = !in_basic,
            '\'' if !in_basic => in_literal = !in_literal,
            '[' | '{' if !in_basic && !in_literal => depth += 1,
            ']' | '}' if !in_basic && !in_literal => depth -= 1,
            ',' if depth == 0 && !in_basic && !in_literal => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || in_basic || in_literal {
        return Err(format!("expressão não fechada: {text}"));
    }
    parts.push(&text[start..]);
    Ok(parts)
}

// ---------------------------------------------------------------------------
// Regras do contrato sobre a árvore parseada.
// ---------------------------------------------------------------------------

const PACKAGE_KEYS: &[&str] = &[
    "name",
    "version",
    "edition",
    "license",
    "description",
    "publish",
    "rust-version",
];
const LIB_KEYS: &[&str] = &["name", "path", "crate-type", "proc-macro", "test", "bench"];
const DEP_KEYS: &[&str] = &[
    "path",
    "version",
    "package",
    "features",
    "default-features",
    "optional",
];

fn validate_manifest(root: &BTreeMap<String, Value>, violations: &mut Vec<TemplateViolation>) {
    for (section, value) in root {
        match section.as_str() {
            "package" => validate_package(value, violations),
            "lib" => validate_lib(value, violations),
            "dependencies" => validate_dependencies(value, "dependencies", violations),
            "features" => validate_features(value, violations),
            "patch" => violations.push(violation(
                "PATCH_PRESENT",
                "[patch] pode substituir dependência vendorizada",
            )),
            "build-dependencies" => violations.push(violation(
                "BUILD_DEPENDENCIES_PRESENT",
                "[build-dependencies] executa código no build",
            )),
            "target" => violations.push(violation(
                "TARGET_SECTION_PRESENT",
                "[target.*] fora do template fechado (fail-closed)",
            )),
            "workspace" => violations.push(violation(
                "WORKSPACE_SECTION_PRESENT",
                "crate gerado não declara workspace",
            )),
            other => violations.push(violation(
                "SECTION_UNSUPPORTED",
                format!("seção fora do template fechado: [{other}]"),
            )),
        }
    }
    if !root.contains_key("package") {
        violations.push(violation(
            "PACKAGE_MISSING",
            "manifesto sem seção [package]",
        ));
    }
}

fn validate_package(value: &Value, violations: &mut Vec<TemplateViolation>) {
    let Some(table) = value.as_table() else {
        violations.push(violation("MANIFEST_MALFORMED", "[package] não é tabela"));
        return;
    };
    for key in table.keys() {
        match key.as_str() {
            "build" => violations.push(violation(
                "BUILD_RS_PRESENT",
                "chave build em [package] aponta script de build",
            )),
            "links" => violations.push(violation(
                "LINKS_PRESENT",
                "links em [package] liga biblioteca nativa",
            )),
            known if PACKAGE_KEYS.contains(&known) => {}
            other => violations.push(violation(
                "PACKAGE_KEY_UNSUPPORTED",
                format!("chave fora do template fechado: package.{other}"),
            )),
        }
    }
    for required in ["name", "version", "edition"] {
        if !table.contains_key(required) {
            violations.push(violation(
                "PACKAGE_KEY_MISSING",
                format!("[package] sem {required}"),
            ));
        }
    }
    if table.get("publish") != Some(&Value::Bool(false)) {
        violations.push(violation(
            "PUBLISH_NOT_DISABLED",
            "crate gerado exige publish = false explícito",
        ));
    }
}

fn validate_lib(value: &Value, violations: &mut Vec<TemplateViolation>) {
    let Some(table) = value.as_table() else {
        violations.push(violation("MANIFEST_MALFORMED", "[lib] não é tabela"));
        return;
    };
    for (key, entry) in table {
        match key.as_str() {
            "proc-macro" => {
                if entry != &Value::Bool(false) {
                    violations.push(violation(
                        "PROC_MACRO_PRESENT",
                        "[lib] proc-macro executa código no build do consumidor",
                    ));
                }
            }
            "path" => {
                if entry != &Value::Str("src/lib.rs".to_string()) {
                    violations.push(violation(
                        "LIB_PATH_UNSUPPORTED",
                        "lib.path fora de src/lib.rs",
                    ));
                }
            }
            "crate-type" => {
                let allowed = matches!(entry, Value::Array(items)
                    if items.iter().all(|item| item == &Value::Str("lib".to_string())
                        || item == &Value::Str("rlib".to_string())));
                if !allowed {
                    violations.push(violation(
                        "CRATE_TYPE_UNSUPPORTED",
                        "crate-type fora de lib/rlib (cdylib/staticlib ligam nativo)",
                    ));
                }
            }
            known if LIB_KEYS.contains(&known) => {}
            other => violations.push(violation(
                "LIB_KEY_UNSUPPORTED",
                format!("chave fora do template fechado: lib.{other}"),
            )),
        }
    }
}

fn validate_features(value: &Value, violations: &mut Vec<TemplateViolation>) {
    let Some(table) = value.as_table() else {
        violations.push(violation("MANIFEST_MALFORMED", "[features] não é tabela"));
        return;
    };
    for (name, entry) in table {
        let valid = matches!(entry, Value::Array(items)
            if items.iter().all(|item| matches!(item, Value::Str(_))));
        if !valid {
            violations.push(violation(
                "FEATURE_INVALID",
                format!("feature {name} deve ser array de strings"),
            ));
        }
    }
}

fn validate_dependencies(value: &Value, section: &str, violations: &mut Vec<TemplateViolation>) {
    let Some(table) = value.as_table() else {
        violations.push(violation(
            "MANIFEST_MALFORMED",
            format!("[{section}] não é tabela"),
        ));
        return;
    };
    for (name, entry) in table {
        validate_dependency(name, entry, violations);
    }
}

fn validate_dependency(name: &str, entry: &Value, violations: &mut Vec<TemplateViolation>) {
    let Some(table) = entry.as_table() else {
        violations.push(violation(
            "DEPENDENCY_NOT_VENDORED",
            format!("dependência {name} sem tabela com path vendorizado"),
        ));
        return;
    };
    for key in table.keys() {
        match key.as_str() {
            "git" | "branch" | "tag" | "rev" => violations.push(violation(
                "DEPENDENCY_GIT",
                format!("dependência {name} vem de git, não de vendor/"),
            )),
            "registry" | "registry-index" => violations.push(violation(
                "DEPENDENCY_REGISTRY",
                format!("dependência {name} vem de registry, não de vendor/"),
            )),
            "proc-macro" => violations.push(violation(
                "PROC_MACRO_PRESENT",
                format!("dependência {name} declara proc-macro"),
            )),
            known if DEP_KEYS.contains(&known) => {}
            other => violations.push(violation(
                "DEPENDENCY_KEY_UNSUPPORTED",
                format!("chave fora do template fechado: {name}.{other}"),
            )),
        }
    }
    match table.get("path") {
        Some(Value::Str(path)) if is_vendored_path(path) => {}
        Some(Value::Str(path)) => violations.push(violation(
            "DEPENDENCY_NOT_VENDORED",
            format!("dependência {name} com path fora de vendor/: {path}"),
        )),
        _ => violations.push(violation(
            "DEPENDENCY_NOT_VENDORED",
            format!("dependência {name} sem path vendorizado"),
        )),
    }
}

fn is_vendored_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("vendor/") else {
        return false;
    };
    !rest.is_empty()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
