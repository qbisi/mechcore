//! Frozen action descriptions and strict, state-independent operand decoding.
use super::{ModeCatalog, Script};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use starlark::environment::Module;
use starlark::values::{Value, structs::AllocStruct};
use std::collections::BTreeMap;

type Fields = BTreeMap<String, Field>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Field {
    String,
    Boolean,
    Integer {
        #[serde(skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
    },
    Record {
        fields: Fields,
    },
    List {
        item: Box<Field>,
    },
    OneOf {
        fields: Fields,
    },
    Optional {
        item: Box<Field>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default: Option<Json>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Normalize {
    ConsecutiveMove { unit: String, position: String },
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Action {
    fields: Fields,
    order: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    normalize: Option<Normalize>,
}

pub(super) fn library() -> Result<Script> {
    Script::compile(
        "action_types",
        &BTreeMap::from([("mode.star".into(), include_str!("action_types.star").into())]),
    )
}

pub(super) fn types<'v>(module: &Module<'v>, lib: &Script) -> Result<Value<'v>> {
    let mut items = Vec::new();
    for key in [
        "string",
        "boolean",
        "integer",
        "index",
        "position",
        "record",
        "list_of",
        "one_of",
        "optional",
        "consecutive_move",
    ] {
        items.push((key, module.frozen_heap().alloc(lib.0.get(key)?).to_value()));
    }
    Ok(module.heap().alloc(AllocStruct(items)))
}

fn check_fields(fields: &Fields, path: &str, optional: bool) -> Result<()> {
    for (name, field) in fields {
        ensure!(
            mechcore_modpack::skills::is_valid_skill_slug(name),
            "{path}: invalid field {name:?}"
        );
        field.check(&format!("{path}.{name}"), optional)?;
    }
    Ok(())
}

impl Field {
    fn check(&self, path: &str, optional: bool) -> Result<()> {
        match self {
            Self::Optional { item, default } => {
                ensure!(optional, "{path}: optional requires a record field");
                item.check(path, false)?;
                if let Some(value) = default {
                    item.convert(value, path, false)?;
                }
            }
            Self::List { item } => item.check(path, false)?,
            Self::Record { fields } => check_fields(fields, path, true)?,
            Self::OneOf { fields } => {
                ensure!(!fields.is_empty(), "{path}: one_of needs alternatives");
                check_fields(fields, path, false)?;
            }
            _ => (),
        }
        Ok(())
    }

    fn convert(&self, value: &Json, path: &str, compact: bool) -> Result<Json> {
        match self {
            Self::String if value.is_string() => Ok(value.clone()),
            Self::Boolean if value.is_boolean() => Ok(value.clone()),
            Self::Integer { min }
                if value.as_i64().is_some_and(|n| min.is_none_or(|lo| n >= lo)) =>
            {
                Ok(value.clone())
            }
            Self::List { item } => {
                let list = value
                    .as_array()
                    .with_context(|| format!("{path}: expected list"))?;
                Ok(Json::Array(
                    list.iter()
                        .enumerate()
                        .map(|(i, v)| item.convert(v, &format!("{path}[{i}]"), compact))
                        .collect::<Result<_>>()?,
                ))
            }
            Self::Record { fields } => record(fields, value, path, compact),
            Self::OneOf { fields } => {
                let map = value
                    .as_object()
                    .filter(|m| m.len() == 1)
                    .with_context(|| format!("{path}: expected exactly one alternative"))?;
                let (name, v) = map.iter().next().context("empty alternative")?;
                let sub = format!("{path}.{name}");
                let def = fields
                    .get(name)
                    .with_context(|| format!("{sub}: unknown alternative"))?;
                Ok(json!({(name):def.convert(v,&sub,compact)?}))
            }
            _ => bail!("{path}: invalid value for {self:?}"),
        }
    }
}

fn record(fields: &Fields, value: &Json, path: &str, compact: bool) -> Result<Json> {
    let map = value
        .as_object()
        .with_context(|| format!("{path}: expected mapping"))?;
    for key in map.keys() {
        ensure!(fields.contains_key(key), "{path}.{key}: unexpected operand");
    }
    let mut out = json!({});
    for (name, field) in fields {
        let sub = format!("{path}.{name}");
        let raw = map.get(name);
        if let Field::Optional { item, default } = field {
            if let Some(v) = raw.or(default.as_ref()) {
                let converted = item.convert(v, &sub, compact)?;
                if compact
                    && let Some(d) = default
                    && converted == item.convert(d, &sub, true)?
                {
                    continue;
                }
                out[name] = converted;
            }
        } else {
            out[name] = field.convert(
                raw.with_context(|| format!("{sub}: missing operand"))?,
                &sub,
                compact,
            )?;
        }
    }
    Ok(out)
}

impl Action {
    pub(super) fn movement(&self) -> Option<(&str, &str)> {
        let Normalize::ConsecutiveMove { unit, position } = self.normalize.as_ref()?;
        Some((unit, position))
    }

    pub(super) fn compile(
        fields: Json,
        order: Vec<String>,
        normalize: Json,
        name: &str,
    ) -> Result<Self> {
        let fields: Fields = serde_json::from_value(fields)?;
        ensure!(!fields.contains_key("type"), "reserved action field type");
        check_fields(&fields, name, true)?;
        let normalize: Option<Normalize> = serde_json::from_value(normalize)?;
        if let Some(Normalize::ConsecutiveMove { unit, position }) = &normalize {
            let expected: Field = serde_json::from_value(
                json!({"kind":"record","fields":{"x":{"kind":"integer"},"y":{"kind":"integer"}}}),
            )?;
            ensure!(
                fields.get(unit) == Some(&Field::Integer { min: Some(0) })
                    && fields.get(position) == Some(&expected),
                "{name}: consecutive_move needs required index and position"
            );
        }
        Ok(Self {
            fields,
            order,
            normalize,
        })
    }
}

impl ModeCatalog {
    /// Reflect declarations in this mode without exposing executable values.
    /// # Errors
    /// Fails if the declarations cannot be serialized.
    pub fn actions(&self) -> Result<Json> {
        Ok(serde_json::to_value(&self.actions)?)
    }

    pub(super) fn operands<'a>(
        &self,
        raw: &'a Json,
        path: &str,
        compact: bool,
    ) -> Result<(&'a str, Json)> {
        let name = raw["type"]
            .as_str()
            .with_context(|| format!("{path}.type: expected action name"))?;
        let def = self
            .actions
            .get(name)
            .with_context(|| format!("{path}.type: unknown action {name}"))?;
        let mut args = raw.clone();
        args.as_object_mut()
            .context("expected action mapping")?
            .remove("type");
        Ok((name, record(&def.fields, &args, path, compact)?))
    }

    /// Validate one action and omit declared defaults without running the handler.
    /// # Errors
    /// Rejects unknown actions and invalid operands.
    pub fn canonical_action(&self, raw: &Json) -> Result<Json> {
        let (name, mut result) = self.operands(raw, "action", true)?;
        result["type"] = json!(name);
        Ok(result)
    }
}
