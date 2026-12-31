//! Standalone `kind: state` documents and expanded `solve` problem serialization.
//!
//! `docs/spec/document/state.md` and `docs/spec/mechcore/solve.md` define both:
//! a standalone state supplements root/side rule context (`build`, `reinforce`,
//! `max_round`, `map_id`, `seed`, `tech_loadout`) so single-step deployment and
//! simulation run without an external `match` header, while `problem_json`
//! produces the pure-JSON expanded problem descriptor for `solve` and `arena`.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map as JsonMap, Value as JsonValue};
use yaml_serde::Value as YamlValue;

use crate::layout::StaticPlacement;
use crate::r#match::{
    Allowances, MatchFormat, MatchSide, OpeningOffer, RawReinforcePool, SideState, State,
};

/// Structurally parsed standalone `kind: state` carrier preserving omitted vs
/// empty vs explicit zero/delta/expanded fields without executing mode policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawStandaloneState {
    pub build: Option<String>,
    pub reinforce: Option<bool>,
    pub max_round: Option<i32>,
    pub map_id: Option<i32>,
    pub seed: Option<i32>,
    pub round: i32,
    pub body: RawStandaloneBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawStandaloneBody {
    Opening(Box<RawStandaloneOpening>),
    Round(Box<RawStandaloneRound>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawStandaloneOpening {
    pub reinforce_pool: Option<Vec<i32>>,
    pub blue: StandaloneOpeningSide,
    pub red: StandaloneOpeningSide,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawStandaloneRound {
    pub state: State,
    pub raw_reinforce_pool: RawReinforcePool,
    pub has_random_state: bool,
    pub side_has_random_state: [bool; 2],
    pub tech_loadout: [Option<BTreeMap<i32, Vec<i32>>>; 2],
    pub shop: [Option<Allowances>; 2],
    pub reinforce_chosen: [Option<bool>; 2],
}

/// Structurally parses a standalone `kind: state` document from UTF-8 YAML or
/// JSON bytes without running reinforcement compaction, allowance defaults,
/// or opening offer-count policy.
///
/// # Errors
///
/// Returns an error when the bytes are malformed or violate structural schema rules.
pub fn parse_raw_standalone_yaml_bytes(bytes: &[u8]) -> Result<RawStandaloneState, String> {
    let value: YamlValue = yaml_serde::from_slice(bytes).map_err(|e| e.to_string())?;
    parse_raw_standalone_yaml_value(value)
}

/// Structurally parses a standalone `kind: state` JSON value without running
/// mode policy.
///
/// # Errors
///
/// Returns an error when the JSON value is malformed or violates structural schema rules.
pub fn parse_raw_standalone_json_value(value: &JsonValue) -> Result<RawStandaloneState, String> {
    let yaml = json_to_yaml(value)?;
    parse_raw_standalone_yaml_value(yaml)
}

/// Structurally parses a standalone `kind: state` YAML value, preserving
/// omitted vs explicit `seed`, `reinforce_pool` (omitted/delta/members),
/// `shop`, `tech_loadout`, `reinforce_chosen`, and `max_round`.
///
/// # Errors
///
/// Returns an error when fields, types, or structural invariants are invalid.
#[allow(clippy::too_many_lines)]
pub fn parse_raw_standalone_yaml_value(mut value: YamlValue) -> Result<RawStandaloneState, String> {
    if value.get("kind").and_then(YamlValue::as_str) != Some("state") {
        return Err("expected kind: state".into());
    }
    let round = value
        .get("round")
        .and_then(YamlValue::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0)
        .ok_or("state needs round >= 0")?;

    let build = {
        let fields = value.as_mapping_mut().ok_or("state must be a mapping")?;
        remove_opt(fields, "build")
            .map(|v| yaml_serde::from_value::<Option<String>>(v).map_err(|e| format!("build: {e}")))
            .transpose()?
            .flatten()
    };
    if let Some(ref b) = build
        && b.trim().is_empty()
    {
        return Err("state build must not be empty".into());
    }
    crate::compiled_catalog::require_current_build(build.as_deref())?;
    let fields = value.as_mapping_mut().ok_or("state must be a mapping")?;
    let reinforce = remove_opt(fields, "reinforce")
        .map(|v| yaml_serde::from_value::<Option<bool>>(v).map_err(|e| format!("reinforce: {e}")))
        .transpose()?
        .flatten();
    let max_round = optional_i32(fields, "max_round")?;
    if let Some(mr) = max_round
        && mr < 1
    {
        return Err(format!("state max_round must be >= 1, not {mr}"));
    }
    let map_id = optional_i32(fields, "map_id")?;
    let seed = optional_i32(fields, "seed")?;
    if seed == Some(0) {
        return Err("state seed 0 is not valid".into());
    }

    if round == 0 {
        let body = parse_raw_opening_body(fields, reinforce)?;
        return Ok(RawStandaloneState {
            build,
            reinforce,
            max_round,
            map_id,
            seed,
            round,
            body: RawStandaloneBody::Opening(Box::new(body)),
        });
    }

    let pool_key = YamlValue::String("reinforce_pool".into());
    let had_pool_mapping = fields
        .get(&pool_key)
        .is_some_and(|pool_val| !pool_val.is_sequence());
    let mut raw_pool_members = None;
    if let Some(pool_val) = fields.get(&pool_key) {
        if reinforce == Some(false) {
            return Err("state states reinforce_pool while reinforcements are disabled".into());
        }
        if pool_val.is_sequence()
            && let Some(seq) = fields.remove(&pool_key)
        {
            let members = crate::names::card::many::deserialize(seq)
                .map_err(|e| format!("reinforce_pool: {e}"))?;
            raw_pool_members = Some(members);
        }
    }

    let has_random_state = extract_random_state(fields, "state")?;
    let mut side_has_random_state = [false, false];
    let mut tech_loadout = [None, None];
    let mut parsed_shop = [None, None];
    let mut reinforce_chosen = [None, None];

    for (idx, side_name) in ["blue", "red"].into_iter().enumerate() {
        let side_val = fields
            .get_mut(YamlValue::String(side_name.into()))
            .ok_or_else(|| format!("state is missing side {side_name}"))?;
        let side_map = side_val
            .as_mapping_mut()
            .ok_or_else(|| format!("state side {side_name} must be a mapping"))?;
        crate::board::normalize_expanded_round_side(
            side_map,
            side_name,
            round,
            u32::try_from(idx).unwrap_or(0),
        )?;
        side_has_random_state[idx] = extract_random_state(side_map, side_name)?;
        if let Some(loadout) = remove_opt(side_map, "tech_loadout") {
            tech_loadout[idx] = Some(
                crate::names::loadout::deserialize(loadout)
                    .map_err(|e| format!("{side_name} tech_loadout: {e}"))?,
            );
        }
        if let Some(shop_val) = remove_opt(side_map, "shop") {
            let shop: Allowances =
                yaml_serde::from_value(shop_val).map_err(|e| format!("{side_name} shop: {e}"))?;
            check_shop(&shop, side_name)?;
            parsed_shop[idx] = Some(shop);
        }
        reinforce_chosen[idx] = remove_opt(side_map, "reinforce_chosen")
            .map(|v| {
                yaml_serde::from_value::<bool>(v)
                    .map_err(|e| format!("{side_name} reinforce_chosen: {e}"))
            })
            .transpose()?;
        let unlocked_key = YamlValue::String("unlocked_units".into());
        if !side_map.contains_key(&unlocked_key) {
            side_map.insert(unlocked_key, YamlValue::Sequence(Vec::new()));
        }
        let towers_key = YamlValue::String("tower_strengthen_levels".into());
        if !side_map.contains_key(&towers_key) {
            side_map.insert(
                towers_key,
                YamlValue::Sequence(vec![
                    YamlValue::Number(0.into());
                    crate::layout::TOWER_COUNT
                ]),
            );
        }
    }

    let state: State = crate::r#match::payload(value).map_err(|e| e.to_string())?;
    let raw_reinforce_pool = match raw_pool_members {
        Some(members) => RawReinforcePool::Members(members),
        None if had_pool_mapping => RawReinforcePool::Delta(state.reinforce_pool.clone()),
        None => RawReinforcePool::Omitted,
    };

    Ok(RawStandaloneState {
        build,
        reinforce,
        max_round,
        map_id,
        seed,
        round,
        body: RawStandaloneBody::Round(Box::new(RawStandaloneRound {
            state,
            raw_reinforce_pool,
            has_random_state,
            side_has_random_state,
            tech_loadout,
            shop: parsed_shop,
            reinforce_chosen,
        })),
    })
}

fn parse_raw_opening_body(
    fields: &mut yaml_serde::Mapping,
    reinforce: Option<bool>,
) -> Result<RawStandaloneOpening, String> {
    let _ = remove_opt(fields, "kind");
    let _ = remove_opt(fields, "round");

    let mut tech_loadout = [None, None];
    for (idx, side_name) in ["blue", "red"].into_iter().enumerate() {
        let side_map = fields
            .get_mut(YamlValue::String(side_name.into()))
            .and_then(YamlValue::as_mapping_mut)
            .ok_or_else(|| format!("round 0 state requires side {side_name} mapping"))?;
        if let Some(loadout) = remove_opt(side_map, "tech_loadout") {
            tech_loadout[idx] = Some(
                crate::names::loadout::deserialize(loadout)
                    .map_err(|e| format!("{side_name} tech_loadout: {e}"))?,
            );
        }
    }

    let wire: OpeningWire = yaml_serde::from_value(YamlValue::Mapping(std::mem::take(fields)))
        .map_err(|e| format!("round 0 state is not readable: {e}"))?;

    if wire.reinforce_pool.is_some() && reinforce == Some(false) {
        return Err("round 0 states reinforce_pool while reinforcements are disabled".into());
    }

    let build_side = |side: OpeningSideWire,
                      loadout: Option<BTreeMap<i32, Vec<i32>>>,
                      name: &str|
     -> Result<StandaloneOpeningSide, String> {
        if side.reactor_core <= 0 {
            return Err(format!(
                "{name} round 0 reactor_core must be > 0, not {}",
                side.reactor_core
            ));
        }
        if let Some(ref shop) = side.shop {
            check_shop(shop, name)?;
        }
        if side.reinforce_chosen == Some(true) {
            return Err(format!("{name} round 0 reinforce_chosen cannot be true"));
        }
        Ok(StandaloneOpeningSide {
            tech_loadout: loadout,
            reactor_core: side.reactor_core,
            seed: side.seed,
            offers: side.offers,
            constructions: side.constructions,
            supply: side.supply,
            officers: side.officers,
            shop: side.shop,
            reinforce_chosen: side.reinforce_chosen,
        })
    };

    let [blue_loadout, red_loadout] = tech_loadout;
    Ok(RawStandaloneOpening {
        reinforce_pool: wire.reinforce_pool,
        blue: build_side(wire.blue, blue_loadout, "blue")?,
        red: build_side(wire.red, red_loadout, "red")?,
    })
}

/// Default seed assigned to a standalone `state` document when `seed` is omitted.
pub const DEFAULT_SEED: i32 = 1;

/// A self-contained `kind: state` document spanning either round 0 (`Opening`)
/// or a deployment round `round >= 1` (`Round`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandaloneState {
    pub build: Option<String>,
    pub reinforce: Option<bool>,
    pub max_round: Option<i32>,
    pub map_id: Option<i32>,
    pub seed: i32,
    pub round: i32,
    pub body: StandaloneBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StandaloneBody {
    Opening(Box<StandaloneOpening>),
    Round(Box<StandaloneRound>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandaloneOpening {
    pub blue: StandaloneOpeningSide,
    pub red: StandaloneOpeningSide,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandaloneOpeningSide {
    pub tech_loadout: Option<BTreeMap<i32, Vec<i32>>>,
    pub reactor_core: i32,
    pub seed: Option<i32>,
    pub offers: Vec<OpeningOffer>,
    pub constructions: Vec<StaticPlacement>,
    /// Post-opening runtime fields present after applying round-0 actions via `act`.
    pub supply: Option<i32>,
    pub officers: Vec<i32>,
    pub shop: Option<Allowances>,
    pub reinforce_chosen: Option<bool>,
}

impl StandaloneOpeningSide {
    /// Whether this side has already chosen its round-0 advance team.
    #[must_use]
    pub fn has_chosen(&self) -> bool {
        self.supply.is_some() || !self.officers.is_empty() || self.shop.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandaloneRound {
    pub state: State,
    pub has_random_state: bool,
    pub side_has_random_state: [bool; 2],
    pub tech_loadout: [Option<BTreeMap<i32, Vec<i32>>>; 2],
    pub explicit_shop: [bool; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningWire {
    #[serde(default, with = "crate::names::card::many_opt")]
    reinforce_pool: Option<Vec<i32>>,
    blue: OpeningSideWire,
    red: OpeningSideWire,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningSideWire {
    reactor_core: i32,
    #[serde(default)]
    seed: Option<i32>,
    offers: Vec<OpeningOffer>,
    constructions: Vec<StaticPlacement>,
    #[serde(default)]
    supply: Option<i32>,
    #[serde(default, with = "crate::names::officer::many")]
    officers: Vec<i32>,
    #[serde(default)]
    shop: Option<Allowances>,
    #[serde(default)]
    reinforce_chosen: Option<bool>,
}

impl StandaloneState {
    /// Whether reinforcements are enabled according to the state header (default `true`).
    #[must_use]
    pub fn effective_reinforce(&self) -> bool {
        self.reinforce.unwrap_or(true)
    }

    /// Declared `build`, defaulting to `rules.build` when omitted.
    #[must_use]
    pub fn effective_build_in_rules<'a>(
        &'a self,
        rules: &'a mechcore_modpack::CompiledRules,
    ) -> &'a str {
        self.build.as_deref().unwrap_or(&rules.build)
    }

    /// Declared `build`, defaulting to `catalog.build` when omitted.
    #[must_use]
    pub fn effective_build_in<'a>(&'a self, catalog: &'a crate::CompiledCatalog) -> &'a str {
        self.effective_build_in_rules(&catalog.static_rules)
    }

    /// Whether either reactor core has reached zero or below.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        match &self.body {
            StandaloneBody::Opening(opening) => {
                opening.blue.reactor_core <= 0 || opening.red.reactor_core <= 0
            }
            StandaloneBody::Round(round) => {
                round.state.blue.reactor_core <= 0 || round.state.red.reactor_core <= 0
            }
        }
    }

    /// Returns the `tech_loadout` map for the requested side (`false` = blue, `true` = red).
    #[must_use]
    pub fn tech_loadout(&self, red: bool) -> Option<&BTreeMap<i32, Vec<i32>>> {
        let idx = usize::from(red);
        match &self.body {
            StandaloneBody::Opening(opening) => [
                opening.blue.tech_loadout.as_ref(),
                opening.red.tech_loadout.as_ref(),
            ][idx],
            StandaloneBody::Round(round) => round.tech_loadout[idx].as_ref(),
        }
    }

    /// Serializes this standalone state into a pure JSON `kind: state` object
    /// using caller-supplied expanded pool members and `is_round_opening` flag
    /// (zero reinforcement or allowance policy inside `document`).
    ///
    /// # Errors
    /// Returns an error if build verification or catalog name serialization fails.
    pub fn to_json_value_with_pool(
        &self,
        format: MatchFormat,
        runtime_fields: bool,
        expanded_pool: Option<Vec<i32>>,
        is_round_opening: bool,
    ) -> Result<JsonValue, String> {
        crate::compiled_catalog::require_current_build(self.build.as_deref())?;
        let mut root = JsonMap::new();
        root.insert("kind".into(), JsonValue::String("state".into()));
        if let Some(build) = &self.build {
            root.insert("build".into(), JsonValue::String(build.clone()));
        }
        if let Some(reinforce) = self.reinforce {
            root.insert("reinforce".into(), JsonValue::Bool(reinforce));
        }
        if let Some(max_round) = self.max_round {
            root.insert("max_round".into(), JsonValue::from(max_round));
        }
        if let Some(map_id) = self.map_id {
            root.insert("map_id".into(), JsonValue::from(map_id));
        }
        root.insert("seed".into(), JsonValue::from(self.seed));
        root.insert("round".into(), JsonValue::from(self.round));

        match &self.body {
            StandaloneBody::Opening(opening) => {
                if let Some(members) = expanded_pool {
                    root.insert("reinforce_pool".into(), serialize_cards(&members)?);
                }
                for (name, side) in [("blue", &opening.blue), ("red", &opening.red)] {
                    root.insert(
                        name.into(),
                        opening_side_to_json(side, format, runtime_fields)?,
                    );
                }
            }
            StandaloneBody::Round(round) => {
                if round.has_random_state {
                    root.insert(
                        "random_state".into(),
                        random_state_to_json(round.state.random_state),
                    );
                }
                if self.effective_reinforce() {
                    match format {
                        MatchFormat::Expanded => {
                            if let Some(members) = expanded_pool {
                                root.insert("reinforce_pool".into(), serialize_cards(&members)?);
                            }
                        }
                        MatchFormat::Compact => {
                            if !round.state.reinforce_pool.is_empty() {
                                root.insert(
                                    "reinforce_pool".into(),
                                    serde_json::to_value(&round.state.reinforce_pool)
                                        .map_err(|e| e.to_string())?,
                                );
                            }
                        }
                    }
                }
                if let Some(offers) = &round.state.reinforce_offers {
                    root.insert(
                        "reinforce_offers".into(),
                        serde_json::to_value(offers).map_err(|e| e.to_string())?,
                    );
                }
                let choice_visibility = if !runtime_fields && is_round_opening {
                    ChoiceVisibility::HideOpening
                } else {
                    ChoiceVisibility::Keep
                };
                for (idx, (name, side)) in [("blue", &round.state.blue), ("red", &round.state.red)]
                    .into_iter()
                    .enumerate()
                {
                    let side_json = round_side_to_json(
                        side,
                        round.tech_loadout[idx].as_ref(),
                        SideJsonOpts {
                            has_random_state: round.side_has_random_state[idx],
                            explicit_shop: round.explicit_shop[idx],
                            runtime_fields,
                            choice_visibility,
                            format,
                            round: self.round,
                            team: u32::try_from(idx).unwrap_or(0),
                        },
                    )?;
                    root.insert(name.into(), side_json);
                }
            }
        }
        Ok(JsonValue::Object(root))
    }
}

fn json_to_yaml(value: &JsonValue) -> Result<YamlValue, String> {
    yaml_serde::to_value(value).map_err(|e| format!("cannot convert JSON state to YAML value: {e}"))
}

fn remove_opt(mapping: &mut yaml_serde::Mapping, key: &str) -> Option<YamlValue> {
    mapping.remove(YamlValue::String(key.into()))
}

fn optional_i32(mapping: &mut yaml_serde::Mapping, name: &str) -> Result<Option<i32>, String> {
    remove_opt(mapping, name)
        .map(|v| yaml_serde::from_value::<Option<i32>>(v).map_err(|e| format!("{name}: {e}")))
        .transpose()
        .map(Option::flatten)
}

fn extract_random_state(mapping: &mut yaml_serde::Mapping, owner: &str) -> Result<bool, String> {
    let key = YamlValue::String("random_state".into());
    if let Some(existing) = mapping.get(&key) {
        let words: [u64; 4] = yaml_serde::from_value(existing.clone())
            .map_err(|e| format!("{owner} random_state: {e}"))?;
        if words == [0; 4] {
            return Err(format!("{owner} random_state must not be all zeros"));
        }
        Ok(true)
    } else {
        mapping.insert(key, YamlValue::Sequence(vec![0.into(); 4]));
        Ok(false)
    }
}

/// Validates that all allowance counters on `shop` are non-negative.
///
/// # Errors
///
/// Returns an error if any shop counter is negative.
pub fn check_shop(shop: &Allowances, side_name: &str) -> Result<(), String> {
    if shop.buys_remaining < 0 || shop.unlocks_remaining < 0 || shop.contraptions_remaining < 0 {
        return Err(format!("{side_name} shop counts must be >= 0"));
    }
    Ok(())
}

/// Validates that `next_index` counters are non-negative and strictly above
/// every existing unit/contraption index on `side`.
///
/// # Errors
///
/// Returns an error if any allocator counter violates monotonicity.
pub fn check_next_index(side: &SideState, side_name: &str) -> Result<(), String> {
    if side.next_index.unit < 0 || side.next_index.contraption < 0 {
        return Err(format!("{side_name} next_index counts must be >= 0"));
    }
    if let Some(max_unit) = side.units.iter().map(|u| u.index).max()
        && side.next_index.unit <= max_unit
    {
        return Err(format!(
            "{side_name} next_index.unit ({}) must be greater than max unit index ({max_unit})",
            side.next_index.unit
        ));
    }
    if let Some(max_contraption) = side.contraptions.iter().map(|c| c.index).max()
        && side.next_index.contraption <= max_contraption
    {
        return Err(format!(
            "{side_name} next_index.contraption ({}) must be greater than max contraption index ({max_contraption})",
            side.next_index.contraption
        ));
    }
    Ok(())
}

/// Serializes card IDs to a JSON array of canonical card names.
///
/// # Errors
///
/// Returns an error if any card ID has no name in the active document scope.
pub fn serialize_cards(ids: &[i32]) -> Result<JsonValue, String> {
    let names = ids
        .iter()
        .map(|&id| crate::names::card::name::<serde_json::Error>(id))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(JsonValue::Array(
        names.into_iter().map(JsonValue::String).collect(),
    ))
}

fn serialize_loadout(
    loadout: &BTreeMap<i32, Vec<i32>>,
    format: MatchFormat,
) -> Result<JsonValue, String> {
    let serializer = serde_json::value::Serializer;
    match format {
        MatchFormat::Compact => crate::names::loadout::serialize_compact(loadout, serializer),
        MatchFormat::Expanded => crate::names::loadout::serialize(loadout, serializer),
    }
    .map_err(|e| e.to_string())
}

/// Formats a 256-bit random stream state into a 4-element JSON integer array.
#[must_use]
pub fn random_state_to_json(words: [u64; 4]) -> JsonValue {
    JsonValue::Array(words.into_iter().map(JsonValue::from).collect())
}

fn opening_side_to_json(
    side: &StandaloneOpeningSide,
    format: MatchFormat,
    runtime_fields: bool,
) -> Result<JsonValue, String> {
    let mut map = JsonMap::new();
    if let Some(loadout) = &side.tech_loadout {
        map.insert("tech_loadout".into(), serialize_loadout(loadout, format)?);
    }
    map.insert("reactor_core".into(), JsonValue::from(side.reactor_core));
    if let Some(supply) = side.supply {
        map.insert("supply".into(), JsonValue::from(supply));
    }
    if let Some(seed) = side.seed {
        map.insert("seed".into(), JsonValue::from(seed));
    }
    if let Some(chosen) = side.reinforce_chosen {
        map.insert("reinforce_chosen".into(), JsonValue::Bool(chosen));
    } else if runtime_fields {
        map.insert("reinforce_chosen".into(), JsonValue::Bool(false));
    }
    if let Some(shop) = &side.shop {
        map.insert(
            "shop".into(),
            serde_json::to_value(shop).map_err(|e| e.to_string())?,
        );
    }
    if !side.officers.is_empty() {
        let mut names = Vec::with_capacity(side.officers.len());
        for &id in &side.officers {
            let name =
                crate::names::officer_name(id).ok_or_else(|| format!("unknown officer ID {id}"))?;
            names.push(JsonValue::String(name));
        }
        map.insert("officers".into(), JsonValue::Array(names));
    }
    map.insert(
        "offers".into(),
        serde_json::to_value(&side.offers).map_err(|e| e.to_string())?,
    );
    map.insert(
        "constructions".into(),
        serde_json::to_value(&side.constructions).map_err(|e| e.to_string())?,
    );
    Ok(JsonValue::Object(map))
}

/// Serializes one side of a round-0 match opening state to JSON.
///
/// # Errors
///
/// Returns an error if `reactor_core` is missing/non-positive or serialization fails.
pub fn match_opening_side_to_json(side: &MatchSide, name: &str) -> Result<JsonValue, String> {
    let reactor_core = side
        .reactor_core
        .filter(|&c| c > 0)
        .ok_or_else(|| format!("{name} round 0 state has no positive reactor_core"))?;
    let mut map = JsonMap::new();
    map.insert("reactor_core".into(), JsonValue::from(reactor_core));
    if let Some(seed) = side.seed {
        map.insert("seed".into(), JsonValue::from(seed));
    }
    map.insert(
        "offers".into(),
        serde_json::to_value(&side.opening.offers).map_err(|e| e.to_string())?,
    );
    map.insert(
        "constructions".into(),
        serde_json::to_value(&side.constructions).map_err(|e| e.to_string())?,
    );
    Ok(JsonValue::Object(map))
}

#[derive(Clone, Copy)]
pub enum ChoiceVisibility {
    HideOpening,
    Keep,
}

#[derive(Clone, Copy)]
pub struct SideJsonOpts {
    pub has_random_state: bool,
    pub explicit_shop: bool,
    pub runtime_fields: bool,
    pub choice_visibility: ChoiceVisibility,
    pub format: MatchFormat,
    pub round: i32,
    pub team: u32,
}

/// Serializes one deployment-round side state to JSON under `opts`.
///
/// # Errors
///
/// Returns an error if serialization or battle-skill expansion fails.
pub fn round_side_to_json(
    side: &SideState,
    tech_loadout: Option<&BTreeMap<i32, Vec<i32>>>,
    opts: SideJsonOpts,
) -> Result<JsonValue, String> {
    let mut serialized = serde_json::to_value(side).map_err(|e| e.to_string())?;
    let obj = serialized
        .as_object_mut()
        .ok_or("serialized SideState must be an object")?;
    if !opts.has_random_state {
        obj.remove("random_state");
    }
    if matches!(opts.choice_visibility, ChoiceVisibility::HideOpening) {
        obj.remove("reinforce_choice");
    }

    let mut ordered = JsonMap::new();
    if let Some(loadout) = tech_loadout {
        ordered.insert(
            "tech_loadout".into(),
            serialize_loadout(loadout, opts.format)?,
        );
    }
    if opts.runtime_fields || opts.explicit_shop {
        ordered.insert(
            "shop".into(),
            serde_json::json!({
                "buys_remaining": side.shop.buys_remaining,
                "unlocks_remaining": side.shop.unlocks_remaining,
                "contraptions_remaining": side.shop.contraptions_remaining,
            }),
        );
    }
    if opts.runtime_fields {
        ordered.insert(
            "reinforce_chosen".into(),
            JsonValue::Bool(side.reinforce_choice.is_some_and(|i| i >= 0)),
        );
    }
    for (k, v) in std::mem::take(obj) {
        ordered.insert(k, v);
    }
    if opts.format == MatchFormat::Expanded {
        crate::board::expand_round_side_json(&mut ordered, side, opts.round, opts.team)?;
    }
    Ok(JsonValue::Object(ordered))
}

#[cfg(test)]
mod structural_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn raw_standalone_preserves_omitted_empty_zero_delta_and_member_carriers_without_policy() {
        let pack = mechcore_modpack::testing::sandbox_pack();
        let rules = pack.compiled_rules();
        let (_, mode) = rules.rules.single_mode().unwrap().unwrap();
        let mode_ids = rules.resolve_single_mode_ids().unwrap().unwrap();
        let refs = Arc::new(
            crate::ModeReferenceTable::from_mode(&rules, mode, &mode_ids)
                .expect("build passive mode refs"),
        );

        // Round 1: omitted seed, omitted max_round, omitted reinforce_pool,
        // blue has explicit zero shop + empty tech_loadout, red omits shop + tech_loadout.
        let omitted_yaml = br"kind: state
round: 1
blue:
  tech_loadout: {}
  shop: {buys_remaining: 0, unlocks_remaining: 0, contraptions_remaining: 0}
  reactor_core: 3000
  supply: 200
  next_index: {unit: 0, contraption: 0}
  units: []
red:
  reactor_core: 3000
  supply: 200
  next_index: {unit: 0, contraption: 0}
  units: []
";
        let raw_omitted = crate::scope_document(&rules, Some(&refs), || {
            assert!(crate::CompiledCatalog::active().is_err());
            parse_raw_standalone_yaml_bytes(omitted_yaml)
        })
        .expect("structural round state parses without policy");
        assert_eq!(raw_omitted.seed, None);
        assert_eq!(raw_omitted.max_round, None);
        let RawStandaloneBody::Round(round_a) = raw_omitted.body else {
            panic!("expected round body");
        };
        assert_eq!(round_a.raw_reinforce_pool, RawReinforcePool::Omitted);
        assert_eq!(round_a.tech_loadout[0], Some(BTreeMap::new()));
        assert_eq!(round_a.tech_loadout[1], None);
        assert_eq!(
            round_a.shop[0],
            Some(Allowances {
                buys_remaining: 0,
                unlocks_remaining: 0,
                contraptions_remaining: 0,
            })
        );
        assert_eq!(round_a.shop[1], None);

        // Round 2 with explicit delta mapping vs expanded member list.
        let delta_yaml = br"kind: state
round: 2
seed: 7
reinforce_pool:
  removed: [tactical_officer]
  added: [range_optic]
blue:
  reactor_core: 3000
  supply: 400
  next_index: {unit: 0, contraption: 0}
  units: []
red:
  reactor_core: 3000
  supply: 400
  next_index: {unit: 0, contraption: 0}
  units: []
";
        let raw_delta = crate::scope_document(&rules, Some(&refs), || {
            parse_raw_standalone_yaml_bytes(delta_yaml)
        })
        .expect("delta carrier parses");
        let RawStandaloneBody::Round(round_delta) = raw_delta.body else {
            panic!("expected round body");
        };
        assert!(matches!(
            round_delta.raw_reinforce_pool,
            RawReinforcePool::Delta(ref d) if d.removed.len() == 1 && d.added.len() == 1
        ));

        let members_yaml = br"kind: state
round: 2
seed: 7
reinforce_pool: [tactical_officer, range_optic]
blue:
  reactor_core: 3000
  supply: 400
  next_index: {unit: 0, contraption: 0}
  units: []
red:
  reactor_core: 3000
  supply: 400
  next_index: {unit: 0, contraption: 0}
  units: []
";
        let raw_members = crate::scope_document(&rules, Some(&refs), || {
            parse_raw_standalone_yaml_bytes(members_yaml)
        })
        .expect("members carrier parses");
        let RawStandaloneBody::Round(round_members) = raw_members.body else {
            panic!("expected round body");
        };
        assert!(matches!(
            round_members.raw_reinforce_pool,
            RawReinforcePool::Members(ref m) if m.len() == 2
        ));
    }
}
