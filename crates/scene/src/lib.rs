//! `engine-scene` — modelo determinístico de cena (fatia 1 da issue #46).
//!
//! Entidades com IDs estáveis, hierarquia sem ciclos, transforms Y-up em
//! metros e componentes espelhando o schema de cena do IR v1
//! (`schemas/ir/v1/scene.schema.json`): mesmos nomes de `type` e campos
//! obrigatórios. Zero I/O. Hash de revisão `sha256:<hex>` sobre
//! serialização canônica, independente da ordem de inserção.

use std::collections::{BTreeMap, BTreeSet};

use engine_ir::{Diagnostic, Severity};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// ID estável de entidade: `^[a-z][a-z0-9_-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntityId(String);

impl EntityId {
    /// Cria validando o formato; `None` se inválido.
    pub fn new(id: impl Into<String>) -> Option<Self> {
        let id = id.into();
        is_valid_entity_id(&id).then_some(Self(id))
    }
    /// Cria sem validar (desserialização/testes de validação semântica).
    pub fn from_raw(id: impl Into<String>) -> Self {
        Self(id.into())
    }
    /// O ID como string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Verifica o formato de ID estável do IR v1.
pub fn is_valid_entity_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && id.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Transform local (Y-up, metros, quaternion `[x, y, z, w]`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    /// Posição em metros.
    pub position: [f64; 3],
    /// Rotação como quaternion.
    pub rotation: [f64; 4],
    /// Escala por eixo, estritamente positiva.
    pub scale: [f64; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

/// Projeção de câmera (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// Perspectiva.
    Perspective,
    /// Ortográfica.
    Orthographic,
}

/// Tipo de luz (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    /// Direcional.
    Directional,
    /// Pontual.
    Point,
    /// Spot.
    Spot,
}

/// Tipo de corpo rígido (IR v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyType {
    /// Dinâmico.
    Dynamic,
    /// Estático.
    Static,
    /// Cinemático.
    Kinematic,
}

/// Forma de colisão (IR v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    /// Caixa com meias-extensões em metros.
    Box {
        /// Meias-extensões `[x, y, z]`.
        half_extents: [f64; 3],
    },
    /// Esfera.
    Sphere {
        /// Raio em metros.
        radius: f64,
    },
    /// Cápsula.
    Capsule {
        /// Raio em metros.
        radius: f64,
        /// Altura do cilindro em metros.
        height: f64,
    },
    /// Malha de colisão referenciada.
    Mesh {
        /// Asset de malha.
        mesh: String,
    },
}

/// Componente de entidade, espelhando o `oneOf` do schema de cena IR v1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Component {
    /// Renderizador de malha.
    MeshRenderer {
        /// Asset de malha.
        mesh: String,
        /// Asset de material.
        material: String,
        /// Projeta sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_shadow: Option<bool>,
        /// Recebe sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receive_shadow: Option<bool>,
    },
    /// Câmera.
    Camera {
        /// Projeção.
        projection: Projection,
        /// Campo de visão vertical em graus.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fov_deg: Option<f64>,
        /// Tamanho ortográfico.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ortho_size: Option<f64>,
        /// Plano próximo em metros.
        near: f64,
        /// Plano distante em metros.
        far: f64,
        /// Câmera principal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main: Option<bool>,
    },
    /// Luz.
    Light {
        /// Tipo.
        kind: LightKind,
        /// Cor RGBA linear.
        color: [f64; 4],
        /// Intensidade.
        intensity: f64,
        /// Alcance em metros.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<f64>,
        /// Ângulo do cone em graus.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle_deg: Option<f64>,
        /// Projeta sombra.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cast_shadow: Option<bool>,
    },
    /// Corpo rígido.
    RigidBody {
        /// Tipo do corpo.
        body_type: BodyType,
        /// Massa em quilogramas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mass_kg: Option<f64>,
        /// Material físico referenciado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        physics_material: Option<String>,
        /// Forma de colisão.
        shape: Shape,
        /// Camada de colisão.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collision_layer: Option<String>,
    },
    /// Fonte de áudio.
    AudioSource {
        /// Asset de áudio.
        clip: String,
        /// Volume linear.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume: Option<f64>,
        /// Repete em loop.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#loop: Option<bool>,
        /// Áudio espacial.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spatial: Option<bool>,
    },
    /// Script associado.
    Script {
        /// Módulo de script referenciado.
        module: String,
        /// Ponto de entrada.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
    },
}

/// Entidade de cena (IR v1: `id` e `components` obrigatórios).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// ID estável e único na cena.
    pub id: EntityId,
    /// Nome legível opcional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Pai na hierarquia; `None` = raiz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<EntityId>,
    /// Transform local.
    #[serde(default)]
    pub transform: Transform,
    /// Componentes anexados, em ordem significativa.
    pub components: Vec<Component>,
}

impl Entity {
    /// Entidade raiz, transform identidade, sem componentes.
    pub fn new(id: EntityId) -> Self {
        Self {
            id,
            name: None,
            parent: None,
            transform: Transform::default(),
            components: Vec::new(),
        }
    }
}

/// Cena: coleção de entidades. Validação e hash independem da ordem de
/// inserção. A fatia 2 (patch atômico) constrói uma nova `Scene`, valida
/// e só então confirma — sem redesign.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    /// Entidades na ordem de inserção.
    pub entities: Vec<Entity>,
}

impl Scene {
    /// Cena vazia.
    pub fn new() -> Self {
        Self::default()
    }
    /// Cena a partir de entidades, sem validar.
    pub fn from_entities(entities: Vec<Entity>) -> Self {
        Self { entities }
    }
    /// Busca por ID (primeira ocorrência).
    pub fn get(&self, id: &EntityId) -> Option<&Entity> {
        self.entities.iter().find(|e| &e.id == id)
    }
    /// Filhos diretos, ordenados por ID.
    pub fn children_of(&self, id: &EntityId) -> Vec<&Entity> {
        let mut v: Vec<&Entity> = self
            .entities
            .iter()
            .filter(|e| e.parent.as_ref() == Some(id))
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
    /// Raízes, ordenadas por ID.
    pub fn roots(&self) -> Vec<&Entity> {
        let mut v: Vec<&Entity> = self
            .entities
            .iter()
            .filter(|e| e.parent.is_none())
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Validação semântica completa (não para no primeiro erro).
    pub fn validate(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for e in &self.entities {
            let id = e.id.as_str();
            if !is_valid_entity_id(id) {
                out.push(error(
                    "SCENE_ENTITY_ID_INVALID",
                    id,
                    format!("entity id '{id}' does not match ^[a-z][a-z0-9_-]{{0,63}}$"),
                ));
            }
            if !seen.insert(id) {
                out.push(error(
                    "SCENE_ENTITY_ID_DUPLICATE",
                    id,
                    format!("duplicate entity id '{id}'"),
                ));
            }
        }
        let mut by_id: BTreeMap<&str, &Entity> = BTreeMap::new();
        for e in &self.entities {
            by_id.entry(e.id.as_str()).or_insert(e);
        }
        for e in &self.entities {
            let id = e.id.as_str();
            if let Some(parent) = &e.parent {
                if parent == &e.id {
                    out.push(error(
                        "SCENE_PARENT_SELF",
                        id,
                        format!("entity '{id}' is its own parent"),
                    ));
                } else if !by_id.contains_key(parent.as_str()) {
                    out.push(error(
                        "SCENE_PARENT_MISSING",
                        id,
                        format!(
                            "entity '{id}' references missing parent '{}'",
                            parent.as_str()
                        ),
                    ));
                }
            }
            validate_transform(e, &mut out);
            if e.components.iter().any(component_non_finite) {
                out.push(error(
                    "SCENE_COMPONENT_NON_FINITE",
                    id,
                    format!("entity '{id}' has a component with a non-finite value"),
                ));
            }
        }
        let mut reported: BTreeSet<&str> = BTreeSet::new();
        for e in &self.entities {
            let mut visited: BTreeSet<&str> = BTreeSet::new();
            let mut current = Some(e);
            while let Some(node) = current {
                if !visited.insert(node.id.as_str()) {
                    if reported.insert(e.id.as_str()) {
                        out.push(error(
                            "SCENE_HIERARCHY_CYCLE",
                            e.id.as_str(),
                            format!("entity '{}' is part of a parent cycle", e.id.as_str()),
                        ));
                    }
                    break;
                }
                current = node
                    .parent
                    .as_ref()
                    .and_then(|p| by_id.get(p.as_str()).copied());
            }
        }
        out
    }

    /// `true` se `validate` não encontra diagnósticos.
    pub fn is_valid(&self) -> bool {
        self.validate().is_empty()
    }

    /// Hash de revisão `sha256:<hex>` sobre serialização canônica
    /// (entidades ordenadas por ID, strings com prefixo de comprimento,
    /// floats pelos bits IEEE-754).
    pub fn revision_hash(&self) -> String {
        let mut sorted: Vec<&Entity> = self.entities.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let mut h = Sha256::new();
        h.update(b"engine-scene/v1\0");
        wu64(&mut h, sorted.len() as u64);
        for e in sorted {
            wstr(&mut h, e.id.as_str());
            wopt_str(&mut h, &e.name);
            wopt_str(&mut h, &e.parent.as_ref().map(|p| p.as_str().to_string()));
            for v in e
                .transform
                .position
                .iter()
                .chain(&e.transform.rotation)
                .chain(&e.transform.scale)
            {
                wf64(&mut h, *v);
            }
            wu64(&mut h, e.components.len() as u64);
            for c in &e.components {
                write_component(&mut h, c);
            }
        }
        let digest = h.finalize();
        let mut hex = String::with_capacity(71);
        hex.push_str("sha256:");
        for b in digest {
            hex.push_str(&format!("{b:02x}"));
        }
        hex
    }
}

fn error(code: &str, entity_id: &str, message: String) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: Severity::Error,
        file: None,
        line: None,
        json_pointer: Some(format!("/entities/{entity_id}")),
        message,
        suggestion: None,
        retryable: false,
    }
}

fn validate_transform(e: &Entity, out: &mut Vec<Diagnostic>) {
    let id = e.id.as_str();
    let t = &e.transform;
    if !t
        .position
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|v| v.is_finite())
    {
        out.push(error(
            "SCENE_TRANSFORM_NON_FINITE",
            id,
            format!("entity '{id}' has a non-finite transform value"),
        ));
        return;
    }
    if t.scale.iter().any(|v| *v <= 0.0) {
        out.push(error(
            "SCENE_TRANSFORM_SCALE_INVALID",
            id,
            format!("entity '{id}' has a non-positive scale component"),
        ));
    }
    if t.rotation.iter().map(|v| v * v).sum::<f64>() == 0.0 {
        out.push(error(
            "SCENE_TRANSFORM_ROTATION_INVALID",
            id,
            format!("entity '{id}' has a zero-norm rotation quaternion"),
        ));
    }
}

fn component_non_finite(c: &Component) -> bool {
    let bad = |v: &Option<f64>| v.is_some_and(|x| !x.is_finite());
    match c {
        Component::MeshRenderer { .. } | Component::Script { .. } => false,
        Component::Camera {
            fov_deg,
            ortho_size,
            near,
            far,
            ..
        } => bad(fov_deg) || bad(ortho_size) || !near.is_finite() || !far.is_finite(),
        Component::Light {
            color,
            intensity,
            range,
            angle_deg,
            ..
        } => {
            color.iter().any(|v| !v.is_finite())
                || !intensity.is_finite()
                || bad(range)
                || bad(angle_deg)
        }
        Component::RigidBody { mass_kg, shape, .. } => {
            bad(mass_kg)
                || match shape {
                    Shape::Box { half_extents } => half_extents.iter().any(|v| !v.is_finite()),
                    Shape::Sphere { radius } => !radius.is_finite(),
                    Shape::Capsule { radius, height } => !radius.is_finite() || !height.is_finite(),
                    Shape::Mesh { .. } => false,
                }
        }
        Component::AudioSource { volume, .. } => bad(volume),
    }
}

fn wu64(h: &mut Sha256, v: u64) {
    h.update(v.to_be_bytes());
}
fn wstr(h: &mut Sha256, v: &str) {
    wu64(h, v.len() as u64);
    h.update(v.as_bytes());
}
fn wf64(h: &mut Sha256, v: f64) {
    h.update(v.to_bits().to_be_bytes());
}
fn wopt_str(h: &mut Sha256, v: &Option<String>) {
    match v {
        None => h.update([0u8]),
        Some(s) => {
            h.update([1u8]);
            wstr(h, s);
        }
    }
}
fn wopt_f64(h: &mut Sha256, v: &Option<f64>) {
    match v {
        None => h.update([0u8]),
        Some(x) => {
            h.update([1u8]);
            wf64(h, *x);
        }
    }
}
fn wopt_bool(h: &mut Sha256, v: &Option<bool>) {
    h.update([match v {
        None => 0u8,
        Some(false) => 1,
        Some(true) => 2,
    }]);
}

fn write_component(h: &mut Sha256, c: &Component) {
    match c {
        Component::MeshRenderer {
            mesh,
            material,
            cast_shadow,
            receive_shadow,
        } => {
            h.update(b"mesh_renderer\0");
            wstr(h, mesh);
            wstr(h, material);
            wopt_bool(h, cast_shadow);
            wopt_bool(h, receive_shadow);
        }
        Component::Camera {
            projection,
            fov_deg,
            ortho_size,
            near,
            far,
            main,
        } => {
            h.update(b"camera\0");
            h.update([match projection {
                Projection::Perspective => 0u8,
                Projection::Orthographic => 1,
            }]);
            wopt_f64(h, fov_deg);
            wopt_f64(h, ortho_size);
            wf64(h, *near);
            wf64(h, *far);
            wopt_bool(h, main);
        }
        Component::Light {
            kind,
            color,
            intensity,
            range,
            angle_deg,
            cast_shadow,
        } => {
            h.update(b"light\0");
            h.update([match kind {
                LightKind::Directional => 0u8,
                LightKind::Point => 1,
                LightKind::Spot => 2,
            }]);
            for v in color {
                wf64(h, *v);
            }
            wf64(h, *intensity);
            wopt_f64(h, range);
            wopt_f64(h, angle_deg);
            wopt_bool(h, cast_shadow);
        }
        Component::RigidBody {
            body_type,
            mass_kg,
            physics_material,
            shape,
            collision_layer,
        } => {
            h.update(b"rigid_body\0");
            h.update([match body_type {
                BodyType::Dynamic => 0u8,
                BodyType::Static => 1,
                BodyType::Kinematic => 2,
            }]);
            wopt_f64(h, mass_kg);
            wopt_str(h, physics_material);
            match shape {
                Shape::Box { half_extents } => {
                    h.update(b"box\0");
                    for v in half_extents {
                        wf64(h, *v);
                    }
                }
                Shape::Sphere { radius } => {
                    h.update(b"sphere\0");
                    wf64(h, *radius);
                }
                Shape::Capsule { radius, height } => {
                    h.update(b"capsule\0");
                    wf64(h, *radius);
                    wf64(h, *height);
                }
                Shape::Mesh { mesh } => {
                    h.update(b"mesh\0");
                    wstr(h, mesh);
                }
            }
            wopt_str(h, collision_layer);
        }
        Component::AudioSource {
            clip,
            volume,
            r#loop,
            spatial,
        } => {
            h.update(b"audio_source\0");
            wstr(h, clip);
            wopt_f64(h, volume);
            wopt_bool(h, r#loop);
            wopt_bool(h, spatial);
        }
        Component::Script { module, entry } => {
            h.update(b"script\0");
            wstr(h, module);
            wopt_str(h, entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: &str) -> Entity {
        Entity::new(EntityId::from_raw(id))
    }
    fn codes(scene: &Scene) -> Vec<String> {
        scene.validate().into_iter().map(|d| d.code).collect()
    }

    #[test]
    fn valid_and_empty_scenes_pass() {
        assert!(Scene::new().is_valid());
        let mut child = entity("child");
        child.parent = Some(EntityId::from_raw("root"));
        child.components.push(Component::MeshRenderer {
            mesh: "assets/cube.glb".into(),
            material: "assets/mat.json".into(),
            cast_shadow: None,
            receive_shadow: None,
        });
        assert!(Scene::from_entities(vec![entity("root"), child]).is_valid());
    }

    #[test]
    fn rejects_duplicate_and_invalid_ids() {
        assert_eq!(
            codes(&Scene::from_entities(vec![entity("dup"), entity("dup")])),
            vec!["SCENE_ENTITY_ID_DUPLICATE"]
        );
        for bad in ["", "Root", "1root", "-root", "ro ot"] {
            assert_eq!(
                codes(&Scene::from_entities(vec![entity(bad)])),
                vec!["SCENE_ENTITY_ID_INVALID"],
                "id {bad:?}"
            );
        }
        assert!(Scene::from_entities(vec![entity(&"a".repeat(64))]).is_valid());
        assert_eq!(
            codes(&Scene::from_entities(vec![entity(&"a".repeat(65))])),
            vec!["SCENE_ENTITY_ID_INVALID"]
        );
    }

    #[test]
    fn rejects_missing_self_and_cyclic_parents() {
        let mut orphan = entity("orphan");
        orphan.parent = Some(EntityId::from_raw("ghost"));
        assert_eq!(
            codes(&Scene::from_entities(vec![orphan])),
            vec!["SCENE_PARENT_MISSING"]
        );
        let mut selfish = entity("selfish");
        selfish.parent = Some(EntityId::from_raw("selfish"));
        assert!(codes(&Scene::from_entities(vec![selfish])).contains(&"SCENE_PARENT_SELF".into()));
        let (mut a, mut b) = (entity("a"), entity("b"));
        a.parent = Some(EntityId::from_raw("b"));
        b.parent = Some(EntityId::from_raw("a"));
        let found = codes(&Scene::from_entities(vec![a, b]));
        assert_eq!(
            found
                .iter()
                .filter(|c| *c == "SCENE_HIERARCHY_CYCLE")
                .count(),
            2
        );
    }

    #[test]
    fn rejects_bad_transforms_and_components() {
        for bad in [f64::NAN, f64::INFINITY] {
            let mut e = entity("e");
            e.transform.position[1] = bad;
            assert_eq!(
                codes(&Scene::from_entities(vec![e])),
                vec!["SCENE_TRANSFORM_NON_FINITE"]
            );
        }
        let mut e = entity("e");
        e.transform.scale[0] = 0.0;
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_TRANSFORM_SCALE_INVALID"]
        );
        let mut e = entity("e");
        e.transform.rotation = [0.0; 4];
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_TRANSFORM_ROTATION_INVALID"]
        );
        let mut e = entity("lamp");
        e.components.push(Component::Light {
            kind: LightKind::Point,
            color: [1.0; 4],
            intensity: f64::NAN,
            range: None,
            angle_deg: None,
            cast_shadow: None,
        });
        assert_eq!(
            codes(&Scene::from_entities(vec![e])),
            vec!["SCENE_COMPONENT_NON_FINITE"]
        );
    }

    #[test]
    fn hash_format_order_independence_and_sensitivity() {
        let hash = Scene::new().revision_hash();
        assert!(hash.starts_with("sha256:") && hash.len() == 71);
        let mut child = entity("child");
        child.parent = Some(EntityId::from_raw("root"));
        child.transform.position = [1.5, -2.25, 3.0];
        child.components.push(Component::RigidBody {
            body_type: BodyType::Dynamic,
            mass_kg: Some(2.5),
            physics_material: None,
            shape: Shape::Sphere { radius: 0.5 },
            collision_layer: None,
        });
        let root = entity("root");
        let fwd = Scene::from_entities(vec![root.clone(), child.clone()]);
        let rev = Scene::from_entities(vec![child, root]);
        assert_eq!(fwd.revision_hash(), rev.revision_hash());
        let mut moved = entity("root");
        moved.transform.position[0] = 1.0;
        assert_ne!(
            Scene::from_entities(vec![entity("root")]).revision_hash(),
            Scene::from_entities(vec![moved]).revision_hash()
        );
        let mut neg = entity("root");
        neg.transform.position[0] = -0.0;
        assert_ne!(
            Scene::from_entities(vec![entity("root")]).revision_hash(),
            Scene::from_entities(vec![neg]).revision_hash()
        );
    }

    #[test]
    fn hierarchy_queries_sorted() {
        let (mut b, mut a) = (entity("b"), entity("a"));
        b.parent = Some(EntityId::from_raw("root"));
        a.parent = Some(EntityId::from_raw("root"));
        let scene = Scene::from_entities(vec![b, entity("root"), a, entity("zeta")]);
        let children: Vec<&str> = scene
            .children_of(&EntityId::from_raw("root"))
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(children, vec!["a", "b"]);
        let roots: Vec<&str> = scene.roots().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(roots, vec!["root", "zeta"]);
    }

    #[test]
    fn component_serde_matches_ir_type_names() {
        let c = Component::RigidBody {
            body_type: BodyType::Static,
            mass_kg: None,
            physics_material: None,
            shape: Shape::Box {
                half_extents: [1.0; 3],
            },
            collision_layer: None,
        };
        let json = serde_json::to_string(&c).unwrap_or_default();
        assert!(json.contains("\"type\":\"rigid_body\""), "{json}");
        assert!(json.contains("\"body_type\":\"static\""), "{json}");
        assert!(json.contains("\"kind\":\"box\""), "{json}");
    }
}
