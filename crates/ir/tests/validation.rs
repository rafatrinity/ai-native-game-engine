//! Integração com as fixtures congeladas do IR v1 (`schemas/ir/v1/fixtures/`):
//! o validador Rust e o validador Python do CI precisam concordar.

use engine_ir::{parse_and_validate, DocumentKind};

const VALID_SCENE: &str = include_str!("../../../schemas/ir/v1/fixtures/valid/scene.json");
const VALID_PROJECT: &str = include_str!("../../../schemas/ir/v1/fixtures/valid/project.toml");
const INVALID_SCENE: &str =
    include_str!("../../../schemas/ir/v1/fixtures/invalid/scene--componente-desconhecido.json");
const INVALID_MATERIAL: &str =
    include_str!("../../../schemas/ir/v1/fixtures/invalid/material--roughness-fora-da-faixa.json");

#[test]
fn valid_fixtures_pass() {
    assert!(parse_and_validate(
        DocumentKind::Scene,
        "scenes/main_hall.scene.json",
        VALID_SCENE
    )
    .is_ok());
    assert!(parse_and_validate(DocumentKind::Project, "project.toml", VALID_PROJECT).is_ok());
}

#[test]
fn invalid_fixtures_fail_with_structured_diagnostics() {
    let scene_err = parse_and_validate(
        DocumentKind::Scene,
        "scenes/main_hall.scene.json",
        INVALID_SCENE,
    );
    match scene_err {
        Ok(_) => unreachable!("fixture invalida de cena foi aceita"),
        Err(diagnostics) => {
            assert!(!diagnostics.is_empty());
            assert!(diagnostics
                .iter()
                .all(|d| d.code == "IR_SCHEMA_VIOLATION" && d.json_pointer.is_some()));
        }
    }
    let material_err = parse_and_validate(
        DocumentKind::Material,
        "materials/hero.material.json",
        INVALID_MATERIAL,
    );
    assert!(material_err.is_err());
}
