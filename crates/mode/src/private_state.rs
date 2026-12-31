//! Standard 1v1 private wire fields. Restoring a snapshot never deals or applies actions.
use super::{StandardMode, reinforcement};
use mechcore_document::r#match::{
    MatchFormat, PoolDelta, RawModeState, State, decode_cards, decode_offers,
};
use mechcore_document::names::card_name;
use serde_json::{Map as JsonMap, Value as Json};
use yaml_serde::{Mapping, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Context {
    Match,
    Snapshot,
}

pub(super) struct PrivateState<'a> {
    mode: &'a StandardMode,
    seed: i32,
    enabled: bool,
}

fn check_empty(fields: &Mapping, path: &str) -> Result<(), String> {
    if let Some(key) = fields.keys().next() {
        return Err(format!(
            "{path}: unknown field `{}`",
            key.as_str().unwrap_or("<non-string>")
        ));
    }
    Ok(())
}

fn take_reinforce(
    mut fields: Mapping,
    path: &str,
    enabled: bool,
) -> Result<Option<Mapping>, String> {
    let value = fields.remove("reinforce");
    check_empty(&fields, path)?;
    let Some(value) = value else { return Ok(None) };
    if !enabled {
        return Err(format!(
            "{path}.reinforce while reinforcements are disabled"
        ));
    }
    let Value::Mapping(inner) = value else {
        return Err(format!("{path}.reinforce must be a mapping"));
    };
    Ok(Some(inner))
}

impl<'a> PrivateState<'a> {
    pub(super) fn new(mode: &'a StandardMode, seed: i32, enabled: bool) -> Self {
        Self {
            mode,
            seed,
            enabled,
        }
    }

    pub(super) fn decode(
        &self,
        raw: RawModeState,
        round: i32,
        context: Context,
        state: Option<&mut State>,
    ) -> Result<(), String> {
        let mut shared =
            take_reinforce(raw.shared.unwrap_or_default(), "mode_state", self.enabled)?
                .unwrap_or_default();
        let pool = shared.remove("pool");
        let offers = shared.remove("offers");
        check_empty(&shared, "mode_state.reinforce")?;
        let delta = self
            .mode
            .scope(|| self.pool(pool, round))
            .map_err(|e| format!("mode_state.reinforce.pool: {e}"))?;
        if round < 2 && offers.is_some() {
            return Err(format!(
                "round {round} cannot hold mode_state.reinforce.offers"
            ));
        }
        let mut choices = [None; 2];
        for ((name, player), choice) in ["blue", "red"]
            .into_iter()
            .zip(raw.players)
            .zip(&mut choices)
        {
            if let Some(mut private) = take_reinforce(player, name, self.enabled)? {
                if context == Context::Match || round == 0 {
                    return Err(format!(
                        "{name}.reinforce is only valid in deployment snapshots"
                    ));
                }
                let value = private
                    .remove("choice")
                    .ok_or_else(|| format!("{name}.reinforce.choice is required"))?;
                check_empty(&private, &format!("{name}.reinforce"))?;
                *choice = Some(
                    yaml_serde::from_value::<i32>(value)
                        .map_err(|e| format!("{name}.reinforce.choice: {e}"))?,
                );
            }
        }
        if let Some(state) = state {
            state.reinforce_pool = delta;
            state.set_reinforce_offers(
                offers
                    .map(|v| self.mode.scope(|| decode_offers(v, round)))
                    .transpose()
                    .map_err(|e| format!("mode_state.reinforce.offers: {e}"))?,
            );
            state.blue.reinforce_choice = choices[0].or(state.blue.reinforce_choice);
            state.red.reinforce_choice = choices[1].or(state.red.reinforce_choice);
            check_choices(state)?;
        }
        Ok(())
    }

    fn pool(&self, value: Option<Value>, round: i32) -> Result<PoolDelta, String> {
        let Some(value) = value else {
            return Ok(PoolDelta::default());
        };
        if value.is_sequence() {
            let delta = reinforcement::compact_pool(self.mode, self.seed, &decode_cards(value)?)?;
            if round == 0 && !delta.is_empty() {
                return Err("round 0 pool disagrees with the match seed's initial pool".into());
            }
            return Ok(delta);
        }
        if round == 0 || !value.is_mapping() {
            return Err("expected expanded members or a deployment delta".into());
        }
        let delta = yaml_serde::from_value(value).map_err(|e| e.to_string())?;
        reinforcement::expand_pool(self.mode, self.seed, &delta)?;
        Ok(delta)
    }

    pub(super) fn shared(
        &self,
        state: Option<&State>,
        format: MatchFormat,
    ) -> Result<Option<Value>, String> {
        let mut data = Mapping::new();
        let empty = PoolDelta::default();
        let delta = state.map_or(&empty, |s| &s.reinforce_pool);
        let offers = state.and_then(|s| s.reinforce_offers.as_ref());
        if !self.enabled {
            if offers.is_some() || !delta.is_empty() {
                return Err("reinforcements are disabled".into());
            }
            return Ok(None);
        }
        if format == MatchFormat::Expanded {
            let members = reinforcement::expand_pool(self.mode, self.seed, delta)?;
            let names = self.mode.scope(|| {
                members
                    .into_iter()
                    .map(|id| card_name(id).map(Value::String))
                    .collect::<Result<Vec<_>, _>>()
            })?;
            data.insert("pool".into(), Value::Sequence(names));
        } else if !delta.is_empty() {
            data.insert(
                "pool".into(),
                self.mode
                    .scope(|| yaml_serde::to_value(delta))
                    .map_err(|e| e.to_string())?,
            );
        }
        if let Some(offers) = offers {
            data.insert(
                "offers".into(),
                self.mode
                    .scope(|| yaml_serde::to_value(offers))
                    .map_err(|e| e.to_string())?,
            );
        }
        if data.is_empty() {
            return Ok(None);
        }
        let mut shared = Mapping::new();
        shared.insert("reinforce".into(), Value::Mapping(data));
        Ok(Some(Value::Mapping(shared)))
    }

    pub(super) fn write_shared(
        &self,
        root: &mut JsonMap<String, Json>,
        state: Option<&State>,
        format: MatchFormat,
    ) -> Result<(), String> {
        if let Some(value) = self.shared(state, format)? {
            root.insert(
                "mode_state".into(),
                serde_json::to_value(value).map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }
}

pub(super) fn check_choices(state: &State) -> Result<(), String> {
    for (name, side) in [("blue", &state.blue), ("red", &state.red)] {
        if let Some(index) = side.reinforce_choice
            && !state.reinforce_offers.as_ref().is_some_and(|offers| {
                index == mechcore_document::r#match::Offers::UNANSWERED
                    || offers.choice(index).is_some()
            })
        {
            return Err(format!(
                "{name}.reinforce.choice disagrees with the round's offers"
            ));
        }
    }
    Ok(())
}
