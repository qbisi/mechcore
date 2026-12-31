//! Author-facing JSON wire schema, static expansion (`main_weapon`,
//! `technologies.<id>.weapon`, `timing: "main"`, `delivery: "main"`,
//! `mounts`, `range: {"main_plus": N}`, `damage` shorthand), and lossless
//! canonical serialization for [`crate::skills`] and entity hosts.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::pack_rules::{
    AttackTargets, AttackTiming, PerkEconomySpec, StructureSpec, TechInitOrder, TechSpec,
    UnitFilter, UnitSpec, VariantSpec, WeaponMount,
};
use crate::skills::{
    DamageAmount, DamageEffect, GroupPolicySpec, ImpactOrigin, ImpactWave, ModifierGroup,
    RangeSource, SkillDelivery, SkillEffectEntry, SkillSlotRole, SkillSlotSpec, SkillSpec,
    SlotOverrides, SlotPolicySpec, SlotScheduling, SlotTopology, SlotUnlock, WeaponLayout,
    WindupInterrupt, default_true, is_default_impact_origin, is_default_windup_interrupt, is_false,
    is_true, is_zero_f64,
};

/// Author-facing `mounts` value: either a shorthand index list (`[0]`, `[0, 3]`, `[]`)
/// expanding to `layout: "single"`, or a full [`SlotTopology`] object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MountsSpec {
    Indices(Vec<i32>),
    Topology(SlotTopology),
}

impl MountsSpec {
    #[must_use]
    pub fn into_topology(self) -> SlotTopology {
        match self {
            Self::Indices(indices) => SlotTopology::single(indices),
            Self::Topology(topo) => topo,
        }
    }

    #[must_use]
    pub fn from_topology(topo: &SlotTopology) -> Self {
        if topo.is_plain_single() {
            Self::Indices(topo.indices.clone())
        } else {
            Self::Topology(topo.clone())
        }
    }
}

/// Author-facing single range declaration: either an absolute distance in metres
/// or `{"main_plus": offset}` relative to the host's main weapon range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RangeSpec {
    Own(f64),
    MainPlus(f64),
}

impl Serialize for RangeSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct MainPlusObj {
            main_plus: f64,
        }
        match *self {
            Self::Own(v) => serializer.serialize_f64(v),
            Self::MainPlus(main_plus) => MainPlusObj { main_plus }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for RangeSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = RangeSpec;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a range in metres or {\"main_plus\": <offset>}")
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss)]
                Ok(RangeSpec::Own(v as f64))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss)]
                Ok(RangeSpec::Own(v as f64))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(RangeSpec::Own(v))
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut offset: Option<f64> = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "main_plus" {
                        if offset.is_some() {
                            return Err(de::Error::duplicate_field("main_plus"));
                        }
                        offset = Some(map.next_value()?);
                    } else {
                        return Err(de::Error::unknown_field(&key, &["main_plus"]));
                    }
                }
                let offset = offset.ok_or_else(|| de::Error::missing_field("main_plus"))?;
                Ok(RangeSpec::MainPlus(offset))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Author-facing `timing` value: either `"main"` (static compile-time copy of
/// the host main weapon's timing) or an explicit [`AttackTiming`] object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingOrMain {
    Main,
    Inline(AttackTiming),
}

impl Serialize for TimingOrMain {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Main => serializer.serialize_str("main"),
            Self::Inline(t) => t.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TimingOrMain {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(s) = value.as_str() {
            if s == "main" {
                return Ok(Self::Main);
            }
            return Err(de::Error::custom(format!(
                "expected \"main\" or timing object, found {s:?}"
            )));
        }
        let timing: AttackTiming = serde_json::from_value(value).map_err(de::Error::custom)?;
        Ok(Self::Inline(timing))
    }
}

/// Author-facing `delivery` value: either `"main"` (static compile-time copy
/// of the host main weapon's delivery, without copying `damage_multipliers`) or
/// an explicit [`SkillDelivery`].
#[derive(Debug, Clone, PartialEq)]
pub enum DeliveryOrMain {
    Main,
    Inline(SkillDelivery),
}

impl Serialize for DeliveryOrMain {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Main => serializer.serialize_str("main"),
            Self::Inline(d) => d.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DeliveryOrMain {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(s) = value.as_str()
            && s == "main"
        {
            return Ok(Self::Main);
        }
        let delivery: SkillDelivery = serde_json::from_value(value).map_err(de::Error::custom)?;
        Ok(Self::Inline(delivery))
    }
}

/// Author-facing single-damage shorthand (`damage` field, mutually exclusive with `on_hit`).
#[derive(Debug, Clone, PartialEq)]
pub enum DamageShorthand {
    Flat(i64),
    ByLevel(Vec<i64>),
    RateOfMain(f64),
}

impl DamageShorthand {
    #[must_use]
    pub fn into_amount(self) -> DamageAmount {
        match self {
            Self::Flat(value) => DamageAmount::Flat { value },
            Self::ByLevel(values) => DamageAmount::ByLevel { values },
            Self::RateOfMain(rate) => DamageAmount::RateOfMain { rate },
        }
    }

    #[must_use]
    pub fn from_amount(amount: &DamageAmount) -> Self {
        match amount {
            DamageAmount::Flat { value } => Self::Flat(*value),
            DamageAmount::ByLevel { values } => Self::ByLevel(values.clone()),
            DamageAmount::RateOfMain { rate } => Self::RateOfMain(*rate),
        }
    }
}

impl Serialize for DamageShorthand {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct RateObj {
            rate_of_main: f64,
        }
        match self {
            Self::Flat(v) => serializer.serialize_i64(*v),
            Self::ByLevel(vs) => vs.serialize(serializer),
            Self::RateOfMain(rate_of_main) => RateObj {
                rate_of_main: *rate_of_main,
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DamageShorthand {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = DamageShorthand;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "an integer damage, an integer by-level array, or {\"rate_of_main\": <rate>}",
                )
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(DamageShorthand::Flat(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                let v = i64::try_from(v)
                    .map_err(|_| de::Error::custom(format!("damage {v} exceeds i64")))?;
                Ok(DamageShorthand::Flat(v))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = seq.next_element::<i64>()? {
                    out.push(v);
                }
                Ok(DamageShorthand::ByLevel(out))
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut rate: Option<f64> = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "rate_of_main" {
                        if rate.is_some() {
                            return Err(de::Error::duplicate_field("rate_of_main"));
                        }
                        rate = Some(map.next_value()?);
                    } else {
                        return Err(de::Error::unknown_field(&key, &["rate_of_main"]));
                    }
                }
                let rate = rate.ok_or_else(|| de::Error::missing_field("rate_of_main"))?;
                Ok(DamageShorthand::RateOfMain(rate))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Flattened author-facing weapon declaration shared across `main_weapon`,
/// `technologies.<id>.weapon`, and explicit `skill_slots.<id>`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorWeaponSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlock: Option<SlotUnlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling: Option<SlotScheduling>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub initially_locked: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred_on_travel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounts: Option<MountsSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupPolicySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifier_group: Option<ModifierGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<SlotPolicySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<AttackTargets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_range: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<RangeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_half_angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_target: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_switch_target: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub melee: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crosses_shields: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_shield_range: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<TimingOrMain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<DeliveryOrMain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ImpactOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windup_interrupt: Option<WindupInterrupt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_reaches_stealth: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_blocks_center: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<ImpactWave>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_multipliers: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage: Option<DamageShorthand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_hit: Option<Vec<SkillEffectEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_cast: Option<Vec<SkillEffectEntry>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WeaponOrigin {
    MainWeapon,
    TechWeapon,
    VariantWeapon,
    ExplicitSlot,
}

impl AuthorWeaponSpec {
    fn reject_join_group_skill_fields(&self, ctx: &str) -> Result<(), String> {
        let bad = [
            (self.targets.is_some(), "targets"),
            (self.min_range.is_some(), "min_range"),
            (self.lock_target.is_some(), "lock_target"),
            (self.quick_switch_target.is_some(), "quick_switch_target"),
            (self.melee.is_some(), "melee"),
            (self.crosses_shields.is_some(), "crosses_shields"),
            (self.extra_shield_range.is_some(), "extra_shield_range"),
            (self.timing.is_some(), "timing"),
            (self.delivery.is_some(), "delivery"),
            (self.origin.is_some(), "origin"),
            (self.splash_radius.is_some(), "splash_radius"),
            (self.windup_interrupt.is_some(), "windup_interrupt"),
            (
                self.retained_reaches_stealth.is_some(),
                "retained_reaches_stealth",
            ),
            (self.shield_blocks_center.is_some(), "shield_blocks_center"),
            (self.wave.is_some(), "wave"),
            (self.damage_multipliers.is_some(), "damage_multipliers"),
            (self.damage.is_some(), "damage"),
            (self.on_hit.is_some(), "on_hit"),
            (self.on_cast.is_some(), "on_cast"),
        ];
        for (present, field) in bad {
            if present {
                return Err(format!(
                    "{ctx}: `join_group` slot must omit `{field}` (inherits main weapon)"
                ));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn expand(
        self,
        slot_id: &str,
        origin: WeaponOrigin,
        tech_slug: Option<&str>,
        single_extra: bool,
        main_skill: Option<&SkillSpec>,
    ) -> Result<SkillSlotSpec, String> {
        let ctx = format!("slot {slot_id:?}");
        if origin == WeaponOrigin::MainWeapon {
            if self.order.is_some() {
                return Err(format!(
                    "{ctx}: `main_weapon` cannot specify `order` (fixed 0)"
                ));
            }
            if self.unlock.is_some() {
                return Err(format!(
                    "{ctx}: `main_weapon` cannot specify `unlock` (fixed \"always\")"
                ));
            }
            if self.scheduling.is_some() {
                return Err(format!(
                    "{ctx}: `main_weapon` cannot specify `scheduling` (fixed \"primary\")"
                ));
            }
            if self.initially_locked {
                return Err(format!(
                    "{ctx}: `main_weapon` cannot set `initially_locked`"
                ));
            }
            if self.deferred_on_travel {
                return Err(format!(
                    "{ctx}: `main_weapon` cannot set `deferred_on_travel`"
                ));
            }
        }
        if origin == WeaponOrigin::TechWeapon && self.unlock.is_some() {
            return Err(format!(
                "{ctx}: `technologies.<id>.weapon` cannot specify `unlock` (bound to its technology)"
            ));
        }
        if origin == WeaponOrigin::VariantWeapon && self.unlock.is_some() {
            return Err(format!(
                "{ctx}: `variants.<id>.weapon` cannot specify `unlock` (bound to its variant)"
            ));
        }

        let scheduling = match origin {
            WeaponOrigin::MainWeapon => SlotScheduling::Primary,
            WeaponOrigin::TechWeapon => {
                let s = self.scheduling.unwrap_or(SlotScheduling::Independent);
                if s == SlotScheduling::Primary {
                    return Err(format!(
                        "{ctx}: `technologies.<id>.weapon` cannot use `scheduling = \"primary\"`"
                    ));
                }
                s
            }
            WeaponOrigin::VariantWeapon => {
                let s = self.scheduling.unwrap_or(SlotScheduling::Independent);
                if s == SlotScheduling::Primary {
                    return Err(format!(
                        "{ctx}: `variants.<id>.weapon` cannot use `scheduling = \"primary\"`"
                    ));
                }
                s
            }
            WeaponOrigin::ExplicitSlot => self.scheduling.unwrap_or(SlotScheduling::Independent),
        };

        let order = match (origin, scheduling, self.order) {
            (WeaponOrigin::MainWeapon, _, _) | (_, SlotScheduling::Primary, None) => 0,
            (_, _, Some(v)) => v,
            (_, _, None) if single_extra => 10,
            (_, _, None) => {
                return Err(format!(
                    "{ctx}: explicit `order` is required when a host declares multiple extra weapons"
                ));
            }
        };

        if scheduling == SlotScheduling::JoinGroup {
            self.reject_join_group_skill_fields(&ctx)?;
        }

        let unlock = match origin {
            WeaponOrigin::MainWeapon => SlotUnlock::Always,
            WeaponOrigin::TechWeapon => SlotUnlock::Tech {
                tech: tech_slug.expect("tech weapon has tech slug").to_owned(),
            },
            WeaponOrigin::VariantWeapon => SlotUnlock::Variant {
                variant: tech_slug
                    .expect("variant weapon has variant slug")
                    .to_owned(),
            },
            WeaponOrigin::ExplicitSlot => self.unlock.unwrap_or(SlotUnlock::Always),
        };

        let topology = match (origin, self.mounts) {
            (WeaponOrigin::MainWeapon, None) => SlotTopology::single(vec![0]),
            (_, Some(m)) => m.into_topology(),
            (_, None) => {
                return Err(format!("{ctx}: missing required `mounts` declaration"));
            }
        };

        if scheduling == SlotScheduling::JoinGroup {
            let range_offset = match self.range {
                None => 0.0,
                Some(RangeSpec::MainPlus(offset)) => offset,
                Some(RangeSpec::Own(_)) => {
                    return Err(format!(
                        "{ctx}: `join_group` slot `range` must use {{\"main_plus\": <offset>}}"
                    ));
                }
            };
            let overrides = if self.range.is_some() || self.attack_half_angle.is_some() {
                Some(SlotOverrides {
                    range_offset,
                    attack_half_angle: self.attack_half_angle,
                })
            } else {
                None
            };
            return Ok(SkillSlotSpec {
                order,
                unlock,
                initially_locked: self.initially_locked,
                deferred_on_travel: self.deferred_on_travel,
                scheduling,
                topology,
                range_source: RangeSource::Own,
                group: self.group,
                overrides,
                modifier_group: self.modifier_group,
                policy: self.policy,
                skill: None,
            });
        }

        let is_main = scheduling == SlotScheduling::Primary;
        let targets = self
            .targets
            .ok_or_else(|| format!("{ctx}: missing required `targets`"))?;
        let attack_half_angle = self
            .attack_half_angle
            .ok_or_else(|| format!("{ctx}: missing required `attack_half_angle`"))?;
        let (range_source, range) = match self.range {
            None => return Err(format!("{ctx}: missing required `range`")),
            Some(RangeSpec::Own(r)) => (RangeSource::Own, r),
            Some(RangeSpec::MainPlus(offset)) => {
                if is_main {
                    return Err(format!(
                        "{ctx}: `main_plus` range is only allowed on extra slots"
                    ));
                }
                (RangeSource::MainPlusOffset { offset }, offset)
            }
        };

        let timing = match self.timing {
            None => return Err(format!("{ctx}: missing required `timing`")),
            Some(TimingOrMain::Inline(t)) => t,
            Some(TimingOrMain::Main) => {
                if is_main {
                    return Err(format!(
                        "{ctx}: `timing: \"main\"` cannot self-reference the main slot"
                    ));
                }
                main_skill
                    .ok_or_else(|| {
                        format!("{ctx}: `timing: \"main\"` requires a valid host main weapon")
                    })?
                    .timing
            }
        };

        let delivery = match self.delivery {
            None => return Err(format!("{ctx}: missing required `delivery`")),
            Some(DeliveryOrMain::Inline(d)) => d,
            Some(DeliveryOrMain::Main) => {
                if is_main {
                    return Err(format!(
                        "{ctx}: `delivery: \"main\"` cannot self-reference the main slot"
                    ));
                }
                main_skill
                    .ok_or_else(|| {
                        format!("{ctx}: `delivery: \"main\"` requires a valid host main weapon")
                    })?
                    .delivery
                    .clone()
            }
        };

        if self.damage.is_some() && self.on_hit.is_some() {
            return Err(format!(
                "{ctx}: `damage` and `on_hit` are mutually exclusive"
            ));
        }
        let on_hit = match (self.damage, self.on_hit) {
            (Some(dmg), None) => vec![SkillEffectEntry::Damage(DamageEffect {
                amount: dmg.into_amount(),
                shield_override: None,
                ignites_oil: false,
            })],
            (None, Some(list)) => list,
            (None, None) => Vec::new(),
            (Some(_), Some(_)) => unreachable!(),
        };

        Ok(SkillSlotSpec {
            order,
            unlock,
            initially_locked: self.initially_locked,
            deferred_on_travel: self.deferred_on_travel,
            scheduling,
            topology,
            range_source,
            group: self.group,
            overrides: None,
            modifier_group: self.modifier_group,
            policy: self.policy,
            skill: Some(SkillSpec {
                targets,
                min_range: self.min_range.unwrap_or(0.0),
                range,
                attack_half_angle,
                lock_target: self.lock_target.unwrap_or(true),
                quick_switch_target: self.quick_switch_target.unwrap_or(true),
                melee: self.melee.unwrap_or(false),
                crosses_shields: self.crosses_shields.unwrap_or(false),
                extra_shield_range: self.extra_shield_range.unwrap_or(0.0),
                timing,
                delivery,
                origin: self.origin.unwrap_or_default(),
                splash_radius: self.splash_radius.unwrap_or(0.0),
                windup_interrupt: self.windup_interrupt.unwrap_or_default(),
                retained_reaches_stealth: self.retained_reaches_stealth.unwrap_or(false),
                shield_blocks_center: self.shield_blocks_center.unwrap_or(true),
                wave: self.wave,
                damage_multipliers: self.damage_multipliers.unwrap_or_default(),
                on_cast: self.on_cast.unwrap_or_default(),
                on_hit,
            }),
        })
    }

    pub(crate) fn from_slot(
        slot: &SkillSlotSpec,
        origin: WeaponOrigin,
        single_extra: bool,
    ) -> Self {
        let omit_mounts = origin == WeaponOrigin::MainWeapon
            && slot.topology.is_plain_single()
            && slot.topology.indices == [0];
        let mounts = (!omit_mounts).then(|| MountsSpec::from_topology(&slot.topology));
        let order = match origin {
            WeaponOrigin::MainWeapon => None,
            WeaponOrigin::TechWeapon | WeaponOrigin::VariantWeapon | WeaponOrigin::ExplicitSlot => {
                let default_order = (slot.scheduling == SlotScheduling::Primary && slot.order == 0)
                    || (single_extra
                        && slot.scheduling != SlotScheduling::Primary
                        && slot.order == 10);
                (!default_order).then_some(slot.order)
            }
        };
        let unlock = match origin {
            WeaponOrigin::MainWeapon | WeaponOrigin::TechWeapon | WeaponOrigin::VariantWeapon => {
                None
            }
            WeaponOrigin::ExplicitSlot => (!slot.unlock.is_always()).then(|| slot.unlock.clone()),
        };
        let scheduling = match origin {
            WeaponOrigin::MainWeapon => None,
            WeaponOrigin::TechWeapon | WeaponOrigin::VariantWeapon => {
                (slot.scheduling != SlotScheduling::Independent).then_some(slot.scheduling)
            }
            WeaponOrigin::ExplicitSlot => Some(slot.scheduling),
        };
        let mut out = Self {
            order,
            unlock,
            scheduling,
            initially_locked: slot.initially_locked,
            deferred_on_travel: slot.deferred_on_travel,
            mounts,
            group: slot.group,
            modifier_group: slot.modifier_group,
            policy: slot.policy.clone().filter(|p| !p.is_empty()),
            ..Self::default()
        };
        if slot.scheduling == SlotScheduling::JoinGroup {
            if let Some(ov) = slot.overrides {
                if ov.range_offset != 0.0 {
                    out.range = Some(RangeSpec::MainPlus(ov.range_offset));
                }
                out.attack_half_angle = ov.attack_half_angle;
            }
            return out;
        }
        if let Some(sk) = &slot.skill {
            out.targets = Some(sk.targets);
            out.min_range = (!is_zero_f64(&sk.min_range)).then_some(sk.min_range);
            out.range = Some(match slot.range_source {
                RangeSource::Own => RangeSpec::Own(sk.range),
                RangeSource::MainPlusOffset { offset } => RangeSpec::MainPlus(offset),
            });
            out.attack_half_angle = Some(sk.attack_half_angle);
            out.lock_target = (!sk.lock_target).then_some(false);
            out.quick_switch_target = (!sk.quick_switch_target).then_some(false);
            out.melee = sk.melee.then_some(true);
            out.crosses_shields = sk.crosses_shields.then_some(true);
            out.extra_shield_range =
                (!is_zero_f64(&sk.extra_shield_range)).then_some(sk.extra_shield_range);
            out.timing = Some(TimingOrMain::Inline(sk.timing));
            out.delivery = Some(DeliveryOrMain::Inline(sk.delivery.clone()));
            out.origin = (!is_default_impact_origin(&sk.origin)).then_some(sk.origin);
            out.splash_radius = (!is_zero_f64(&sk.splash_radius)).then_some(sk.splash_radius);
            out.windup_interrupt =
                (!is_default_windup_interrupt(&sk.windup_interrupt)).then_some(sk.windup_interrupt);
            out.retained_reaches_stealth = sk.retained_reaches_stealth.then_some(true);
            out.shield_blocks_center = (!sk.shield_blocks_center).then_some(false);
            out.wave = sk.wave;
            out.damage_multipliers =
                (!sk.damage_multipliers.is_empty()).then(|| sk.damage_multipliers.clone());
            if let [SkillEffectEntry::Damage(dmg)] = sk.on_hit.as_slice()
                && dmg.shield_override.is_none()
                && !dmg.ignites_oil
            {
                out.damage = Some(DamageShorthand::from_amount(&dmg.amount));
            } else if !sk.on_hit.is_empty() {
                out.on_hit = Some(sk.on_hit.clone());
            }
            if !sk.on_cast.is_empty() {
                out.on_cast = Some(sk.on_cast.clone());
            }
        }
        out
    }
}

/// Wire representation of [`TechSpec`] including optional inline `weapon`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TechSpecWire {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_order: Option<TechInitOrder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<crate::pack_rules::Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon: Option<AuthorWeaponSpec>,
}

/// Wire representation of [`VariantSpec`] including optional inline `weapon`.
///
/// Unlike [`TechSpecWire`], `emp_immune` defaults to `true` (variants are EMP-immune
/// unless explicitly opted into EMP via `emp_immune: false`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantSpecWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<PerkEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<crate::pack_rules::Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon: Option<AuthorWeaponSpec>,
}

pub(crate) type ExpandedUnitWeapons = (
    BTreeMap<String, SkillSlotSpec>,
    BTreeMap<String, TechSpec>,
    BTreeMap<String, VariantSpec>,
);

pub(crate) type ProjectedUnitWeapons = (
    Option<AuthorWeaponSpec>,
    BTreeMap<String, AuthorWeaponSpec>,
    BTreeMap<String, TechSpecWire>,
    BTreeMap<String, VariantSpecWire>,
);

type CollectedInlineWeapons = (
    BTreeMap<String, TechSpec>,
    Vec<(String, AuthorWeaponSpec)>,
    BTreeMap<String, VariantSpec>,
    Vec<(String, AuthorWeaponSpec)>,
);

fn collect_inline_weapons(
    explicit_slots: &BTreeMap<String, AuthorWeaponSpec>,
    techs_wire: BTreeMap<String, TechSpecWire>,
    variants_wire: BTreeMap<String, VariantSpecWire>,
) -> Result<CollectedInlineWeapons, String> {
    let mut technologies = BTreeMap::new();
    let mut tech_weapons: Vec<(String, AuthorWeaponSpec)> = Vec::new();
    let mut tech_weapon_slugs = std::collections::BTreeSet::new();
    for (tech_slug, tw) in techs_wire {
        if let Some(weapon) = tw.weapon {
            if tech_slug == "main" {
                return Err(
                    "slot \"main\": `technologies.main.weapon` cannot use reserved slot id \"main\""
                        .to_owned(),
                );
            }
            if explicit_slots.contains_key(&tech_slug) {
                return Err(format!(
                    "duplicate slot {tech_slug:?}: declared by both `technologies.{tech_slug}.weapon` and `skill_slots`"
                ));
            }
            tech_weapon_slugs.insert(tech_slug.clone());
            tech_weapons.push((tech_slug.clone(), weapon));
        }
        technologies.insert(
            tech_slug,
            TechSpec {
                supply: tw.supply,
                emp_immune: tw.emp_immune,
                deferred: tw.deferred,
                init_order: tw.init_order,
                effects: tw.effects,
            },
        );
    }

    let mut variants = BTreeMap::new();
    let mut variant_weapons: Vec<(String, AuthorWeaponSpec)> = Vec::new();
    for (variant_slug, vw) in variants_wire {
        if let Some(weapon) = vw.weapon {
            if variant_slug == "main" {
                return Err(
                    "slot \"main\": `variants.main.weapon` cannot use reserved slot id \"main\""
                        .to_owned(),
                );
            }
            if explicit_slots.contains_key(&variant_slug) {
                return Err(format!(
                    "duplicate slot {variant_slug:?}: declared by both `variants.{variant_slug}.weapon` and `skill_slots`"
                ));
            }
            if tech_weapon_slugs.contains(&variant_slug) {
                return Err(format!(
                    "duplicate slot {variant_slug:?}: declared by both `technologies.{variant_slug}.weapon` and `variants.{variant_slug}.weapon` (use an explicit `skill_slots` entry with `unlock: {{variant: {variant_slug:?}}}`)"
                ));
            }
            variant_weapons.push((variant_slug.clone(), weapon));
        }
        variants.insert(
            variant_slug,
            VariantSpec {
                supply: vw.supply,
                emp_immune: vw.emp_immune,
                deferred: vw.deferred,
                economy: vw.economy,
                filter: vw.filter,
                effects: vw.effects,
            },
        );
    }
    Ok((technologies, tech_weapons, variants, variant_weapons))
}

/// Expands `main_weapon`, `technologies.<id>.weapon`, `variants.<id>.weapon`,
/// and explicit `skill_slots` into a single canonical `skill_slots` map plus
/// normalized `technologies` and `variants` maps.
pub(crate) fn expand_unit_weapons(
    main_weapon: Option<AuthorWeaponSpec>,
    explicit_slots: BTreeMap<String, AuthorWeaponSpec>,
    techs_wire: BTreeMap<String, TechSpecWire>,
    variants_wire: BTreeMap<String, VariantSpecWire>,
) -> Result<ExpandedUnitWeapons, String> {
    if main_weapon.is_some() && explicit_slots.contains_key("main") {
        return Err(
            "duplicate slot \"main\": declared by both `main_weapon` and `skill_slots`".to_owned(),
        );
    }

    let (technologies, tech_weapons, variants, variant_weapons) =
        collect_inline_weapons(&explicit_slots, techs_wire, variants_wire)?;

    let explicit_extra_count = explicit_slots
        .values()
        .filter(|w| w.scheduling != Some(SlotScheduling::Primary))
        .count();
    let total_extra_count = tech_weapons.len() + variant_weapons.len() + explicit_extra_count;
    let single_extra = total_extra_count == 1;

    let mut skill_slots = BTreeMap::new();
    // 1. Expand main slot first so extra slots can expand `"main"` timing/delivery.
    if let Some(mw) = main_weapon {
        let slot = mw.expand("main", WeaponOrigin::MainWeapon, None, false, None)?;
        skill_slots.insert("main".to_owned(), slot);
    } else {
        for (slot_id, w) in &explicit_slots {
            if w.scheduling == Some(SlotScheduling::Primary) {
                let slot =
                    w.clone()
                        .expand(slot_id, WeaponOrigin::ExplicitSlot, None, false, None)?;
                skill_slots.insert(slot_id.clone(), slot);
            }
        }
    }

    let main_skill = skill_slots
        .values()
        .find(|s| s.role() == SkillSlotRole::Main)
        .and_then(|s| s.skill.clone());

    // 2. Expand remaining explicit slots.
    for (slot_id, w) in explicit_slots {
        if w.scheduling == Some(SlotScheduling::Primary) {
            continue;
        }
        let slot = w.expand(
            &slot_id,
            WeaponOrigin::ExplicitSlot,
            None,
            single_extra,
            main_skill.as_ref(),
        )?;
        skill_slots.insert(slot_id, slot);
    }

    // 3. Expand inline technology weapons.
    for (tech_slug, w) in tech_weapons {
        let slot = w.expand(
            &tech_slug,
            WeaponOrigin::TechWeapon,
            Some(&tech_slug),
            single_extra,
            main_skill.as_ref(),
        )?;
        skill_slots.insert(tech_slug, slot);
    }

    // 4. Expand inline variant weapons.
    for (variant_slug, w) in variant_weapons {
        let slot = w.expand(
            &variant_slug,
            WeaponOrigin::VariantWeapon,
            Some(&variant_slug),
            single_extra,
            main_skill.as_ref(),
        )?;
        skill_slots.insert(variant_slug, slot);
    }

    Ok((skill_slots, technologies, variants))
}

/// Projects normalized [`UnitSpec`] slots back into canonical author-facing
/// `main_weapon`, `technologies.<id>.weapon`, `variants.<id>.weapon`, and
/// residual `skill_slots`.
pub(crate) fn project_unit_weapons(unit: &UnitSpec) -> ProjectedUnitWeapons {
    let extra_count = unit
        .skill_slots
        .values()
        .filter(|s| s.role() == SkillSlotRole::Extra)
        .count();
    let single_extra = extra_count == 1;

    let mut main_weapon = None;
    let mut explicit_slots = BTreeMap::new();
    let mut tech_weapon_map: BTreeMap<String, AuthorWeaponSpec> = BTreeMap::new();
    let mut variant_weapon_map: BTreeMap<String, AuthorWeaponSpec> = BTreeMap::new();

    for (slot_id, slot) in &unit.skill_slots {
        if slot_id == "main"
            && slot.scheduling == SlotScheduling::Primary
            && slot.order == 0
            && slot.unlock.is_always()
            && !slot.initially_locked
            && !slot.deferred_on_travel
            && slot.overrides.is_none()
            && slot.range_source == RangeSource::Own
        {
            main_weapon = Some(AuthorWeaponSpec::from_slot(
                slot,
                WeaponOrigin::MainWeapon,
                false,
            ));
        } else if slot.role() == SkillSlotRole::Extra
            && slot.unlock.tech_slug() == Some(slot_id.as_str())
            && unit.technologies.contains_key(slot_id)
        {
            tech_weapon_map.insert(
                slot_id.clone(),
                AuthorWeaponSpec::from_slot(slot, WeaponOrigin::TechWeapon, single_extra),
            );
        } else if slot.role() == SkillSlotRole::Extra
            && slot.unlock.variant_slug() == Some(slot_id.as_str())
            && unit.variants.contains_key(slot_id)
        {
            variant_weapon_map.insert(
                slot_id.clone(),
                AuthorWeaponSpec::from_slot(slot, WeaponOrigin::VariantWeapon, single_extra),
            );
        } else {
            explicit_slots.insert(
                slot_id.clone(),
                AuthorWeaponSpec::from_slot(slot, WeaponOrigin::ExplicitSlot, single_extra),
            );
        }
    }

    let mut techs_wire = BTreeMap::new();
    for (slug, tech) in &unit.technologies {
        techs_wire.insert(
            slug.clone(),
            TechSpecWire {
                supply: tech.supply,
                emp_immune: tech.emp_immune,
                deferred: tech.deferred,
                init_order: tech.init_order,
                effects: tech.effects.clone(),
                weapon: tech_weapon_map.remove(slug),
            },
        );
    }

    let mut variants_wire = BTreeMap::new();
    for (slug, variant) in &unit.variants {
        variants_wire.insert(
            slug.clone(),
            VariantSpecWire {
                supply: variant.supply,
                emp_immune: variant.emp_immune,
                deferred: variant.deferred,
                economy: variant.economy.clone(),
                filter: variant.filter.clone(),
                effects: variant.effects.clone(),
                weapon: variant_weapon_map.remove(slug),
            },
        );
    }

    (main_weapon, explicit_slots, techs_wire, variants_wire)
}

/// Expands a fortification's optional `main_weapon` and `skill_slots`.
pub(crate) fn expand_structure_weapons(
    main_weapon: Option<AuthorWeaponSpec>,
    explicit_slots: BTreeMap<String, AuthorWeaponSpec>,
) -> Result<BTreeMap<String, SkillSlotSpec>, String> {
    if main_weapon.is_some() && explicit_slots.contains_key("main") {
        return Err(
            "duplicate slot \"main\": declared by both `main_weapon` and `skill_slots`".to_owned(),
        );
    }
    let mut out = BTreeMap::new();
    if let Some(mw) = main_weapon {
        let slot = mw.expand("main", WeaponOrigin::MainWeapon, None, false, None)?;
        out.insert("main".to_owned(), slot);
    }
    for (slot_id, w) in explicit_slots {
        let slot = w.expand(&slot_id, WeaponOrigin::ExplicitSlot, None, false, None)?;
        out.insert(slot_id, slot);
    }
    Ok(out)
}

/// Projects a fortification's normalized `skill_slots` back into `main_weapon`
/// and residual `skill_slots`.
pub(crate) fn project_structure_weapons(
    skill_slots: &BTreeMap<String, SkillSlotSpec>,
) -> (Option<AuthorWeaponSpec>, BTreeMap<String, AuthorWeaponSpec>) {
    let mut main_weapon = None;
    let mut explicit_slots = BTreeMap::new();
    for (slot_id, slot) in skill_slots {
        if slot_id == "main"
            && slot.scheduling == SlotScheduling::Primary
            && slot.order == 0
            && slot.unlock.is_always()
            && !slot.initially_locked
            && !slot.deferred_on_travel
            && slot.overrides.is_none()
            && slot.range_source == RangeSource::Own
        {
            main_weapon = Some(AuthorWeaponSpec::from_slot(
                slot,
                WeaponOrigin::MainWeapon,
                false,
            ));
        } else {
            explicit_slots.insert(
                slot_id.clone(),
                AuthorWeaponSpec::from_slot(slot, WeaponOrigin::ExplicitSlot, false),
            );
        }
    }
    (main_weapon, explicit_slots)
}

impl SlotTopology {
    /// Constructs a plain `single` topology for `indices` with all optional fields defaulted.
    #[must_use]
    pub const fn single(indices: Vec<i32>) -> Self {
        Self {
            layout: WeaponLayout::Single,
            indices,
            per_skill: None,
            fusillade: None,
            allow_same_target: None,
            mount: WeaponMount::Default,
            rotation_speed: None,
            fixed_to_body: false,
            arcs: None,
            default_rotation_search: false,
        }
    }

    /// Whether this topology can be serialized losslessly as a plain `[indices...]` array.
    #[must_use]
    pub fn is_plain_single(&self) -> bool {
        self.layout == WeaponLayout::Single
            && self.per_skill.is_none()
            && self.fusillade.is_none()
            && self.allow_same_target.is_none()
            && self.mount == WeaponMount::Default
            && self.rotation_speed.is_none()
            && !self.fixed_to_body
            && self.arcs.is_none()
            && !self.default_rotation_search
    }
}

/// Deserializes a `BTreeMap<String, T>` while attaching `"{label} {slug:?}: "`
/// context to any inner deserialization or expansion error.
pub(crate) fn deserialize_named_map<'de, D, T>(
    deserializer: D,
    label: &str,
) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (slug, value) in raw {
        let item: T = serde_json::from_value(value)
            .map_err(|err| de::Error::custom(format!("{label} {slug:?}: {err}")))?;
        out.insert(slug, item);
    }
    Ok(out)
}

#[allow(dead_code)]
const _: fn(&bool) -> bool = is_true;
#[allow(dead_code)]
const _: fn() -> bool = default_true;
#[allow(dead_code)]
const _: Option<StructureSpec> = None;
