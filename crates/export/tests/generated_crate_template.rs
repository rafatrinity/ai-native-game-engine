//! Contrato do template de crate gerado (ADR 0011, fatia 3 da #71).

use engine_export::{validate_generated_crate, GeneratedCrateTemplate};

const CLEAN_MANIFEST: &str = r#"
[package]
name = "generated-game"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
path = "src/lib.rs"
crate-type = ["rlib"]

[dependencies]
engine-core = { path = "vendor/engine-core" }

[features]
default = []
"#;

const CLEAN_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "src/lib.rs",
    "vendor/engine-core/Cargo.toml",
    "vendor/engine-core/src/lib.rs",
];

fn rules(manifest: &str, files: &[&str]) -> Result<(), Vec<&'static str>> {
    validate_generated_crate(&GeneratedCrateTemplate {
        cargo_toml: manifest,
        files,
    })
    .map_err(|error| {
        error
            .violations
            .iter()
            .map(|violation| violation.rule)
            .collect()
    })
}

fn expect_rule(manifest: &str, files: &[&str], rule: &str) -> Result<(), String> {
    match rules(manifest, files) {
        Ok(()) => Err(format!("esperava violação {rule}, template aceito")),
        Err(found) if found.contains(&rule) => Ok(()),
        Err(found) => Err(format!("esperava {rule}, veio {found:?}")),
    }
}

#[test]
fn clean_template_is_accepted() -> Result<(), String> {
    rules(CLEAN_MANIFEST, CLEAN_FILES).map_err(|found| format!("reprovado: {found:?}"))
}

#[test]
fn dotted_keys_and_multiline_arrays_are_accepted() -> Result<(), String> {
    let manifest = r#"
[package]
name = 'generated-game' # comentário
version = "0.1.0"
edition = "2021"
publish = false
[dependencies]
engine-core.path = "vendor/engine-core"
engine-core.features = [
    "std",
]
"#;
    rules(manifest, CLEAN_FILES).map_err(|found| format!("reprovado: {found:?}"))
}

#[test]
fn build_rs_file_is_rejected() -> Result<(), String> {
    let mut files = CLEAN_FILES.to_vec();
    files.push("build.rs");
    expect_rule(CLEAN_MANIFEST, &files, "BUILD_RS_PRESENT")?;
    let mut vendored = CLEAN_FILES.to_vec();
    vendored.push("vendor/engine-core/build.rs");
    expect_rule(CLEAN_MANIFEST, &vendored, "BUILD_RS_PRESENT")
}

#[test]
fn build_key_and_build_dependencies_are_rejected() -> Result<(), String> {
    let with_build =
        CLEAN_MANIFEST.replace("publish = false", "publish = false\nbuild = \"build.rs\"");
    expect_rule(&with_build, CLEAN_FILES, "BUILD_RS_PRESENT")?;
    let with_build_deps = format!("{CLEAN_MANIFEST}\n[build-dependencies]\ncc = \"1\"\n");
    expect_rule(&with_build_deps, CLEAN_FILES, "BUILD_DEPENDENCIES_PRESENT")
}

#[test]
fn proc_macro_is_rejected() -> Result<(), String> {
    let lib_proc_macro = CLEAN_MANIFEST.replace(
        "crate-type = [\"rlib\"]",
        "crate-type = [\"rlib\"]\nproc-macro = true",
    );
    expect_rule(&lib_proc_macro, CLEAN_FILES, "PROC_MACRO_PRESENT")?;
    let dep_proc_macro = CLEAN_MANIFEST.replace(
        "engine-core = { path = \"vendor/engine-core\" }",
        "derive-x = { path = \"vendor/derive-x\", proc-macro = true }",
    );
    expect_rule(&dep_proc_macro, CLEAN_FILES, "PROC_MACRO_PRESENT")
}

#[test]
fn non_vendored_dependencies_are_rejected() -> Result<(), String> {
    for (manifest, rule) in [
        (
            CLEAN_MANIFEST.replace(
                "engine-core = { path = \"vendor/engine-core\" }",
                "serde = \"1.0\"",
            ),
            "DEPENDENCY_NOT_VENDORED",
        ),
        (
            CLEAN_MANIFEST.replace(
                "path = \"vendor/engine-core\"",
                "git = \"https://example.invalid/repo\"",
            ),
            "DEPENDENCY_GIT",
        ),
        (
            CLEAN_MANIFEST.replace("vendor/engine-core", "../engine-core"),
            "DEPENDENCY_NOT_VENDORED",
        ),
        (
            CLEAN_MANIFEST.replace("vendor/engine-core", "vendor/../engine-core"),
            "DEPENDENCY_NOT_VENDORED",
        ),
        (
            CLEAN_MANIFEST.replace(
                "engine-core = { path = \"vendor/engine-core\" }",
                "engine-core = { version = \"0.1\", registry = \"internal\" }",
            ),
            "DEPENDENCY_REGISTRY",
        ),
    ] {
        expect_rule(&manifest, CLEAN_FILES, rule)?;
    }
    Ok(())
}

#[test]
fn patch_links_and_cargo_config_are_rejected() -> Result<(), String> {
    let patched = format!(
        "{CLEAN_MANIFEST}\n[patch.crates-io]\nengine-core = {{ path = \"vendor/evil\" }}\n"
    );
    expect_rule(&patched, CLEAN_FILES, "PATCH_PRESENT")?;
    let links = CLEAN_MANIFEST.replace("publish = false", "publish = false\nlinks = \"native\"");
    expect_rule(&links, CLEAN_FILES, "LINKS_PRESENT")?;
    let mut files = CLEAN_FILES.to_vec();
    files.push(".cargo/config.toml");
    expect_rule(CLEAN_MANIFEST, &files, "CARGO_CONFIG_PRESENT")
}

#[test]
fn closed_template_rejects_unknown_surface() -> Result<(), String> {
    for (manifest, rule) in [
        (
            format!("{CLEAN_MANIFEST}\n[profile.release]\nopt-level = 3\n"),
            "SECTION_UNSUPPORTED",
        ),
        (
            format!("{CLEAN_MANIFEST}\n[workspace]\n"),
            "WORKSPACE_SECTION_PRESENT",
        ),
        (
            format!("{CLEAN_MANIFEST}\n[target.'cfg(unix)'.dependencies]\nx = \"1\"\n"),
            "TARGET_SECTION_PRESENT",
        ),
        (
            CLEAN_MANIFEST.replace("publish = false", "publish = true"),
            "PUBLISH_NOT_DISABLED",
        ),
        (
            CLEAN_MANIFEST.replace("crate-type = [\"rlib\"]", "crate-type = [\"cdylib\"]"),
            "CRATE_TYPE_UNSUPPORTED",
        ),
    ] {
        expect_rule(&manifest, CLEAN_FILES, rule)?;
    }
    Ok(())
}

#[test]
fn missing_pieces_and_bad_paths_are_rejected() -> Result<(), String> {
    expect_rule(CLEAN_MANIFEST, &["src/lib.rs"], "MANIFEST_MISSING")?;
    expect_rule(CLEAN_MANIFEST, &["Cargo.toml"], "LIB_MISSING")?;
    let mut files = CLEAN_FILES.to_vec();
    files.push("../escape.rs");
    expect_rule(CLEAN_MANIFEST, &files, "FILE_PATH_INVALID")?;
    expect_rule(
        "[lib]\npath = \"src/lib.rs\"\n",
        CLEAN_FILES,
        "PACKAGE_MISSING",
    )
}

#[test]
fn malformed_manifest_is_rejected_fail_closed() -> Result<(), String> {
    for manifest in [
        "[package\nname = \"x\"\n",
        "[package]\nname \"x\"\n",
        "[package]\nname = \"x\"\nname = \"y\"\n",
        "[package]\nname = \"\"\"x\"\"\"\n",
        "[package]\nversion = 0.1.0\n",
        "[[bin]]\nname = \"x\"\n",
        "[package]\nname = { path = \"vendor/x\"\n",
        "[package]\nname = \"unterminated\n",
        "[package]\n= \"x\"\n",
    ] {
        expect_rule(manifest, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    }
    Ok(())
}

#[test]
fn error_display_names_every_rule() -> Result<(), String> {
    let mut files = CLEAN_FILES.to_vec();
    files.push("build.rs");
    let error = validate_generated_crate(&GeneratedCrateTemplate {
        cargo_toml: "[patch.crates-io]\n",
        files: &files,
    })
    .err()
    .ok_or_else(|| "esperava erro".to_string())?;
    let text = error.to_string();
    if text.contains("BUILD_RS_PRESENT") && text.contains("PATCH_PRESENT") {
        Ok(())
    } else {
        Err(format!("display sem as regras: {text}"))
    }
}

#[test]
fn more_closed_template_violations_are_named() -> Result<(), String> {
    for (manifest, rule) in [
        (
            CLEAN_MANIFEST.replace("publish = false", "publish = false\nbuild-dependencies = 1"),
            "PACKAGE_KEY_UNSUPPORTED",
        ),
        (
            CLEAN_MANIFEST.replace("name = \"generated-game\"\n", ""),
            "PACKAGE_KEY_MISSING",
        ),
        (
            CLEAN_MANIFEST.replace("path = \"src/lib.rs\"", "path = \"src/other.rs\""),
            "LIB_PATH_UNSUPPORTED",
        ),
        (
            CLEAN_MANIFEST.replace("crate-type = [\"rlib\"]", "harness = false"),
            "LIB_KEY_UNSUPPORTED",
        ),
        (
            CLEAN_MANIFEST.replace("default = []", "default = \"std\""),
            "FEATURE_INVALID",
        ),
        (
            CLEAN_MANIFEST.replace(
                "engine-core = { path = \"vendor/engine-core\" }",
                "engine-core = { path = \"vendor/engine-core\", artifact = \"bin\" }",
            ),
            "DEPENDENCY_KEY_UNSUPPORTED",
        ),
        (
            CLEAN_MANIFEST.replace("vendor/engine-core", "vendor/"),
            "DEPENDENCY_NOT_VENDORED",
        ),
        (
            CLEAN_MANIFEST.replace("vendor/engine-core", "vendor/./engine-core"),
            "DEPENDENCY_NOT_VENDORED",
        ),
        (
            format!("{CLEAN_MANIFEST}\n[package]\nname = \"dup\"\n"),
            "MANIFEST_MALFORMED",
        ),
        (
            CLEAN_MANIFEST.replace(
                "publish = false",
                "publish = false\ndescription = \"a\\qb\"",
            ),
            "MANIFEST_MALFORMED",
        ),
    ] {
        expect_rule(&manifest, CLEAN_FILES, rule)?;
    }
    Ok(())
}

#[test]
fn escapes_and_scalar_values_parse() -> Result<(), String> {
    let manifest = CLEAN_MANIFEST.replace(
        "publish = false",
        "publish = false\ndescription = \"linha\\ncom\\ttab e \\\"aspas\\\"\"\nrust-version = \"1.85\"",
    );
    rules(&manifest, CLEAN_FILES).map_err(|found| format!("reprovado: {found:?}"))
}

#[test]
fn missing_root_lockfile_is_rejected() -> Result<(), String> {
    let without_lock: Vec<&str> = CLEAN_FILES
        .iter()
        .copied()
        .filter(|file| *file != "Cargo.lock")
        .collect();
    expect_rule(CLEAN_MANIFEST, &without_lock, "LOCKFILE_MISSING")?;
    // Lock só dentro de vendor/ não é o lock da raiz do template.
    let vendored_lock: Vec<&str> = CLEAN_FILES
        .iter()
        .copied()
        .map(|file| {
            if file == "Cargo.lock" {
                "vendor/engine-core/Cargo.lock"
            } else {
                file
            }
        })
        .collect();
    expect_rule(CLEAN_MANIFEST, &vendored_lock, "LOCKFILE_MISSING")
}

#[test]
fn duplicate_explicit_table_declaration_is_rejected() -> Result<(), String> {
    // Tabela vazia duplicada: nada para fundir, mas a declaração repete.
    let empty_duplicate = format!("{CLEAN_MANIFEST}\n[features]\n");
    expect_rule(&empty_duplicate, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    let empty_pair = format!("{CLEAN_MANIFEST}\n[lib]\n");
    expect_rule(&empty_pair, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    // Forma citada da mesma tabela também é duplicata.
    let quoted_duplicate = format!("{CLEAN_MANIFEST}\n[\"package\"]\n");
    expect_rule(&quoted_duplicate, CLEAN_FILES, "MANIFEST_MALFORMED")
}

#[test]
fn implicit_table_may_be_declared_explicitly_once() -> Result<(), String> {
    // Chave pontilhada cria dependencies.engine-core implícita; a
    // declaração explícita única depois continua válida.
    let dotted_then_explicit = r#"
[package]
name = "generated-game"
version = "0.1.0"
edition = "2021"
publish = false
[dependencies]
engine-core.path = "vendor/engine-core"
[dependencies.engine-core]
features = ["std"]
"#;
    rules(dotted_then_explicit, CLEAN_FILES).map_err(|found| format!("reprovado: {found:?}"))?;
    // Mas declarar de novo depois da explícita é duplicata.
    let explicit_twice = format!("{dotted_then_explicit}\n[dependencies.engine-core]\n");
    expect_rule(&explicit_twice, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    // Pai implícito de cabeçalho também aceita uma declaração explícita.
    let parent_after_child = r#"
[package]
name = "generated-game"
version = "0.1.0"
edition = "2021"
publish = false
[dependencies.engine-core]
path = "vendor/engine-core"
[dependencies]
other = { path = "vendor/other" }
"#;
    rules(parent_after_child, CLEAN_FILES).map_err(|found| format!("reprovado: {found:?}"))
}

#[test]
fn explicit_and_inline_tables_cannot_be_extended() -> Result<(), String> {
    // Subseção explícita não se estende por chave pontilhada da pai.
    let explicit_then_dotted = r#"
[package]
name = "generated-game"
version = "0.1.0"
edition = "2021"
publish = false
[dependencies.engine-core]
path = "vendor/engine-core"
[dependencies]
engine-core.features = ["std"]
"#;
    expect_rule(explicit_then_dotted, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    // Tabela inline é fechada: nem cabeçalho depois, nem chave pontilhada.
    let header_after_inline =
        format!("{CLEAN_MANIFEST}\n[dependencies.engine-core]\nfeatures = [\"std\"]\n");
    expect_rule(&header_after_inline, CLEAN_FILES, "MANIFEST_MALFORMED")?;
    let dotted_into_inline = CLEAN_MANIFEST.replace(
        "engine-core = { path = \"vendor/engine-core\" }",
        "engine-core = { path = \"vendor/engine-core\" }\nengine-core.features = [\"std\"]",
    );
    expect_rule(&dotted_into_inline, CLEAN_FILES, "MANIFEST_MALFORMED")
}
