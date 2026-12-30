//! Fire, smoke, rain and the like. An effect is only described here: the renderer works out every particle from the time alone,
//! so nothing has to be simulated, baked or stored.
use crate::doc::hex;
use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EffectKind {
    /// Flames with sparks and a little smoke. Lights what is around it.
    #[default]
    Fire,
    /// A column that the wind carries off.
    Smoke,
    /// From a cup, a pot, a pipe.
    Steam,
    /// Once, at `start`: flash, ball of fire, debris, smoke. Lights what is around it.
    Explosion,
    /// Thrown up along the object's own Z: welding, grinding, a short circuit.
    Sparks,
    /// Rockets that burst one after another at the top of the box.
    Fireworks,
    /// Falls from the top of the box to its bottom and splashes; roofs keep it off.
    Rain,
    /// Lies for a moment where it lands.
    Snow,
    /// Motes floating in the light.
    Dust,
    /// Paper that tumbles down.
    Confetti,
}

/// Rises from, or falls onto, the object's position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Effect {
    pub effect: EffectKind,
    /// Width, depth and height in metres. Rain, snow, dust and confetti fill this box. Default: a natural size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[f64; 3]>,
    /// How much of it, 0..5.
    pub amount: f64,
    /// 1 is natural, 0.3 slow motion.
    pub speed: f64,
    /// Default: the natural colour; confetti and fireworks: many.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Second of the timeline at which it begins; 0: it is going already.
    pub start: f64,
    /// Seconds until it runs dry; 0: never.
    pub duration: f64,
}

impl Default for Effect {
    fn default() -> Self {
        Self { effect: EffectKind::Fire, size: None, amount: 1.0, speed: 1.0, color: None, start: 0.0, duration: 0.0 }
    }
}

impl Effect {
    pub fn size(&self) -> [f64; 3] {
        use EffectKind::*;
        self.size.unwrap_or(match self.effect {
            Fire => [0.6, 0.6, 1.0],
            Smoke => [0.6, 0.6, 3.0],
            Steam => [0.08, 0.08, 0.35],
            Explosion => [4.0, 4.0, 4.0],
            Sparks => [0.1, 0.1, 1.0],
            Fireworks => [12.0, 12.0, 14.0],
            Rain | Snow => [12.0, 12.0, 6.0],
            Dust => [5.0, 5.0, 3.0],
            Confetti => [4.0, 4.0, 3.0],
        })
    }

    /// Fills the air around things instead of being one.
    pub fn is_weather(&self) -> bool {
        matches!(self.effect, EffectKind::Rain | EffectKind::Snow | EffectKind::Dust)
    }

    pub fn check(&self) -> Result<()> {
        self.color.as_ref().map(|c| hex(c)).transpose()?;
        if self.size().iter().any(|x| !(1e-3..=1000.0).contains(x)) {
            bail!("size of an effect: width, depth and height, each 0.001 to 1000 metres");
        }
        if !((0.0..=5.0).contains(&self.amount) && (0.01..=10.0).contains(&self.speed)) {
            bail!("amount of an effect is 0 to 5 and speed 0.01 to 10");
        }
        if !((0.0..=3600.0).contains(&self.start) && (0.0..=3600.0).contains(&self.duration)) {
            bail!("start and duration are seconds from 0 to 3600");
        }
        Ok(())
    }
}
