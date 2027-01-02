//! Static combat instructions. Mode-only fields are never effect variants.
use crate::BehaviorTemplate;
use crate::pack_rules::{Effect, EffectSkillScope};
use crate::skills::{AuthorWeaponSpec, is_valid_skill_slug};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponGroups {
    Main,
    Extra,
    MainAndExtra,
    All,
}

#[derive(Debug, PartialEq)]
pub enum CombatEffect {
    Unit(Box<Effect>, WeaponGroups),
    Weapon(Box<AuthorWeaponSpec>),
    RvoTeamGroup,
    MaxLifeAdd(i64),
    DestroyedBuff {
        name: String,
        duration: f64,
    },
    Contraption {
        mine_damage_rate: Option<f64>,
        shield_energy_rate: Option<f64>,
    },
    FlankTravel(f64),
    Deferred(String),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Special {
    Weapon(Box<AuthorWeaponSpec>),
    RvoTeamGroup {},
    StatModifiers {
        max_life_add: i64,
    },
    DestroyedBuff {
        name: String,
        duration: f64,
    },
    ContraptionModifiers {
        mine_damage_rate: Option<f64>,
        shield_energy_rate: Option<f64>,
    },
    FlankModifiers {
        travel_time_rate: f64,
    },
    Deferred {
        reason: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Unit,
    Global,
    Equipment,
    Tower,
}

pub(super) fn compile(
    raw: Value,
    target: Target,
    behaviors: &BTreeMap<String, BehaviorTemplate>,
) -> Result<CombatEffect, String> {
    let kind = raw["type"].as_str().ok_or("missing effect type")?;
    if matches!(
        kind,
        "weapon"
            | "rvo_team_group"
            | "destroyed_buff"
            | "contraption_modifiers"
            | "flank_modifiers"
            | "deferred"
    ) || target == Target::Tower
    {
        let spec: Special = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        return match spec {
            Special::Weapon(w) if target == Target::Unit => Ok(CombatEffect::Weapon(w)),
            Special::RvoTeamGroup {} if target == Target::Unit => Ok(CombatEffect::RvoTeamGroup),
            Special::StatModifiers { max_life_add } if target == Target::Tower => {
                Ok(CombatEffect::MaxLifeAdd(max_life_add))
            }
            Special::DestroyedBuff { name, duration }
                if target == Target::Tower && is_valid_skill_slug(&name) && duration > 0.0 =>
            {
                Ok(CombatEffect::DestroyedBuff { name, duration })
            }
            Special::ContraptionModifiers {
                mine_damage_rate,
                shield_energy_rate,
            } if target == Target::Global
                && (mine_damage_rate.is_some() || shield_energy_rate.is_some()) =>
            {
                Ok(CombatEffect::Contraption {
                    mine_damage_rate,
                    shield_energy_rate,
                })
            }
            Special::FlankModifiers { travel_time_rate } if target == Target::Global => {
                Ok(CombatEffect::FlankTravel(travel_time_rate))
            }
            Special::Deferred { reason } if !reason.trim().is_empty() => {
                Ok(CombatEffect::Deferred(reason))
            }
            _ => Err("invalid effect payload or incompatible scope".into()),
        };
    }
    if [
        "mine_damage_rate",
        "shield_energy_rate",
        "flank_travel_time_rate",
    ]
    .iter()
    .any(|key| raw.get(key).is_some())
    {
        return Err("expected a dedicated contraption or flank effect".into());
    }
    let effect: Effect = serde_json::from_value(raw).map_err(|e| e.to_string())?;
    if matches!(effect, Effect::DeploymentTrait { .. }) {
        return Err("deployment_trait is not a combat effect".into());
    }
    effect.validate_with_templates("effect", behaviors)?;
    let group = match &effect {
        Effect::StatModifiers(stats) => stats.skill_scope,
        Effect::TargetingRule(rule) => rule.skill_scope,
        _ => None,
    };
    let groups = match group {
        Some(EffectSkillScope::AllSkills) => WeaponGroups::All,
        Some(EffectSkillScope::Extra) => WeaponGroups::Extra,
        None if target == Target::Equipment => WeaponGroups::MainAndExtra,
        _ => WeaponGroups::Main,
    };
    Ok(CombatEffect::Unit(Box::new(effect), groups))
}
