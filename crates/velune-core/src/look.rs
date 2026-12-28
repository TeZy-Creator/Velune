//! Ready-made materials and lighting, so that things look right without tuning.
use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};

type Preset = (&'static str, fn() -> Value);

macro_rules! presets {
    ($($name:literal: $v:tt,)*) => { &[$(($name, || json!($v))),*] };
}

pub const MATERIALS: &[Preset] = presets! {
    "oak": {"color": "#b98a56", "color2": "#8a5f36", "texture": "wood", "roughness": 0.55, "texture_scale": 0.9},
    "walnut": {"color": "#6b4630", "color2": "#3f2719", "texture": "wood", "roughness": 0.45, "texture_scale": 0.9},
    "pine": {"color": "#dcb67f", "color2": "#b98850", "texture": "wood", "roughness": 0.6},
    "floorboards": {"color": "#a9774a", "color2": "#5d3d25", "texture": "planks", "roughness": 0.5, "texture_scale": 1.2},
    "painted_wood": {"color": "#e8e4da", "color2": "#cfc9bb", "texture": "planks", "roughness": 0.6, "bump": 0.6},
    "brick": {"color": "#9c4a35", "color2": "#b9b0a2", "texture": "brick", "roughness": 0.85, "texture_scale": 0.65},
    "white_brick": {"color": "#e6e1d8", "color2": "#c4bdb0", "texture": "brick", "roughness": 0.8, "texture_scale": 0.65},
    "concrete": {"color": "#a5a39e", "color2": "#8b8984", "texture": "concrete", "roughness": 0.85, "bump": 0.6},
    "plaster": {"color": "#ece7dc", "color2": "#ddd6c8", "texture": "concrete", "roughness": 0.8, "bump": 0.35, "texture_scale": 1.5},
    "stone": {"color": "#8f8a82", "color2": "#5d5953", "texture": "stone", "roughness": 0.85, "texture_scale": 1.5},
    "rock": {"color": "#7d776e", "color2": "#57524b", "texture": "concrete", "roughness": 0.95, "bump": 2.0, "texture_scale": 2.5},
    "marble": {"color": "#efece6", "color2": "#8f8d8a", "texture": "marble", "roughness": 0.15, "bump": 0.0, "clearcoat": 0.4, "texture_scale": 1.5},
    "black_marble": {"color": "#1d1d20", "color2": "#c9c4ba", "texture": "marble", "roughness": 0.12, "bump": 0.0, "clearcoat": 0.5, "texture_scale": 1.5},
    "tiles": {"color": "#e9ebea", "color2": "#a9aaa6", "texture": "tiles", "roughness": 0.2},
    "terracotta": {"color": "#c0683f", "color2": "#9c4f2e", "texture": "grain", "roughness": 0.8},
    "roof_tiles": {"color": "#a5482f", "color2": "#6e2d1d", "texture": "roof", "roughness": 0.75, "texture_scale": 1.6},
    "slate_roof": {"color": "#5b636b", "color2": "#3a4046", "texture": "roof", "roughness": 0.6, "texture_scale": 1.6},
    "asphalt": {"color": "#3d3e40", "color2": "#5a5b5d", "texture": "grain", "roughness": 0.95, "texture_scale": 0.6},
    "grass": {"color": "#6f8f3e", "color2": "#466427", "texture": "grass", "roughness": 0.95, "texture_scale": 1.5},
    "dirt": {"color": "#7a5c40", "color2": "#54402c", "texture": "concrete", "roughness": 1.0, "bump": 2.5, "texture_scale": 1.2},
    "sand": {"color": "#dcc391", "color2": "#c2a46e", "texture": "sand", "roughness": 0.95, "texture_scale": 2.0},
    "snow": {"color": "#f3f6fa", "color2": "#dbe5f0", "texture": "snow", "roughness": 0.7, "texture_scale": 2.0},
    "bark": {"color": "#6d5139", "color2": "#3a2a1c", "texture": "bark", "roughness": 0.95, "bump": 1.5, "texture_scale": 0.6},
    "leaves": {"color": "#4f7a35", "color2": "#2f5522", "texture": "grass", "roughness": 0.85, "texture_scale": 0.7},
    "water": {"color": "#b4e6e4", "color2": "#a8dcdc", "texture": "water", "roughness": 0.05, "transmission": 1.0, "bump": 0.5, "texture_scale": 1.5},
    "honey": {"color": "#e8960f", "roughness": 0.12, "transmission": 0.8},
    "oil": {"color": "#d9bc3c", "roughness": 0.08, "transmission": 0.92},
    "milk": {"color": "#f4f1ea", "roughness": 0.15, "clearcoat": 0.3},
    "lava": {"color": "#3a1206", "color2": "#14090a", "texture": "stone", "roughness": 0.7, "emissive": "#ff4a08", "emissive_strength": 2.0},
    "glass": {"color": "#8fa6a6", "roughness": 0.03, "opacity": 0.12},
    "frosted_glass": {"color": "#e9f0f0", "roughness": 0.45, "opacity": 0.55},
    "steel": {"color": "#c6c8ca", "metallic": 1.0, "roughness": 0.25},
    "brushed_steel": {"color": "#bfc1c3", "color2": "#a5a7a9", "metallic": 1.0, "roughness": 0.35, "texture": "brushed", "texture_scale": 0.5},
    "black_metal": {"color": "#26282b", "metallic": 0.85, "roughness": 0.45},
    "gold": {"color": "#f3c14f", "metallic": 1.0, "roughness": 0.2},
    "copper": {"color": "#d9855c", "metallic": 1.0, "roughness": 0.25},
    "brass": {"color": "#d6ac58", "metallic": 1.0, "roughness": 0.28},
    "rusty_metal": {"color": "#8d8f91", "color2": "#8a4a26", "metallic": 0.6, "roughness": 0.65, "texture": "rust"},
    "car_paint": {"color": "#b01e24", "metallic": 0.35, "roughness": 0.35, "clearcoat": 1.0},
    "plastic": {"color": "#d8412f", "roughness": 0.35, "clearcoat": 0.2},
    "rubber": {"color": "#232324", "roughness": 0.9},
    "leather": {"color": "#7b4a2d", "color2": "#54301c", "texture": "leather", "roughness": 0.55, "texture_scale": 0.4},
    "fabric": {"color": "#5f7387", "color2": "#495a6b", "texture": "fabric", "roughness": 0.95, "texture_scale": 0.25},
    "paper": {"color": "#f4f1e8", "roughness": 0.9},
    "skin": {"color": "#e0a98a", "roughness": 0.55},
    "porcelain": {"color": "#f5f4f0", "roughness": 0.15, "clearcoat": 0.8},
    "lamp": {"color": "#fff1d0", "emissive": "#ffd08a", "emissive_strength": 6.0},
    "neon": {"color": "#ff5fa2", "emissive": "#ff3d8f", "emissive_strength": 8.0},
};

pub const ENVIRONMENTS: &[Preset] = presets! {
    "studio": {},
    "daylight": {"sky": "#6fa3d8", "horizon": "#cfe2f0", "ground": "#77705f", "background": "sky", "intensity": 1.0,
        "sun_color": "#fff3dd", "sun_intensity": 4.0, "sun_azimuth": -55, "sun_elevation": 48, "sun_softness": 0.2, "fog": 0.001},
    "overcast": {"sky": "#b9c3cc", "horizon": "#d5dade", "ground": "#6f6c66", "background": "sky", "intensity": 1.25,
        "sun_color": "#eef2f6", "sun_intensity": 0.8, "sun_azimuth": -60, "sun_elevation": 65, "sun_softness": 1.0, "fog": 0.004},
    "golden_hour": {"sky": "#6d8fbd", "horizon": "#f6cf9d", "ground": "#6b5a48", "background": "sky", "intensity": 0.8,
        "sun_color": "#ffc98a", "sun_intensity": 4.5, "sun_azimuth": -35, "sun_elevation": 16, "sun_softness": 0.3, "fog": 0.002, "bloom": 0.25},
    "sunset": {"sky": "#3b4a7a", "horizon": "#f08a4f", "ground": "#43353a", "background": "sky", "intensity": 0.7,
        "sun_color": "#ff9a55", "sun_intensity": 3.6, "sun_azimuth": -20, "sun_elevation": 7, "sun_softness": 0.4, "fog": 0.004, "bloom": 0.35},
    "night": {"sky": "#0d1428", "horizon": "#25304a", "ground": "#0d0e12", "background": "sky", "intensity": 0.5,
        "sun_color": "#a9c1ff", "sun_intensity": 0.5, "sun_azimuth": -130, "sun_elevation": 40, "sun_softness": 0.3, "fog": 0.006, "bloom": 0.5, "exposure": 1.3},
    "interior": {"sky": "#d8d3c8", "horizon": "#cfc6b8", "ground": "#8b7b69", "background": "#d9d4ca", "intensity": 0.75,
        "sun_color": "#fff0d6", "sun_intensity": 2.0, "sun_azimuth": -60, "sun_elevation": 38, "sun_softness": 0.6, "ao": 0.8},
    "product": {"sky": "#ffffff", "horizon": "#f4f4f2", "ground": "#d9d7d2", "background": "#ececea", "intensity": 0.9,
        "sun_color": "#ffffff", "sun_intensity": 2.4, "sun_azimuth": -60, "sun_elevation": 55, "sun_softness": 0.8, "ao": 0.7},
};

/// Turns {"preset": name, ...changes} into plain values. A preset starts from the defaults, not from the old look.
pub fn expand(table: &[Preset], set: &mut Map<String, Value>) -> Result<bool> {
    let Some(name) = set.shift_remove("preset") else { return Ok(false) };
    let name = name.as_str().unwrap_or("");
    let (_, make) = table.iter().find(|p| p.0 == name).ok_or_else(|| {
        anyhow!("no preset '{name}' (presets: {})", table.iter().map(|p| p.0).collect::<Vec<_>>().join(", "))
    })?;
    let Value::Object(mut v) = make() else { unreachable!() };
    v.extend(std::mem::take(set));
    *set = v;
    Ok(true)
}

pub fn names(table: &[Preset]) -> String {
    table.iter().map(|p| p.0).collect::<Vec<_>>().join(" ")
}
