//! Parameter substitution happens before owner binding and typed effect parsing.
use crate::pack::apply_template_overrides;
use crate::skills::is_valid_skill_slug;
use serde_json::{Map, Value};

type Object = Map<String, Value>;

fn matches_kind(kind: &str, value: &Value) -> bool {
    match kind {
        "integer" => value.is_i64(),
        "seconds" => value.as_f64().is_some_and(|n| n > 0.0),
        "buff" => value.as_str().is_some_and(is_valid_skill_slug),
        _ => false,
    }
}

fn substitute(value: &mut Value, args: &Object) -> Result<(), String> {
    match value {
        Value::Object(obj) if obj.contains_key("param") => {
            let key = obj["param"]
                .as_str()
                .filter(|_| obj.len() == 1)
                .ok_or("invalid param reference")?;
            *value = args
                .get(key)
                .ok_or_else(|| format!("undeclared parameter {key}"))?
                .clone();
        }
        Value::Object(obj) => {
            for item in obj.values_mut() {
                substitute(item, args)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                substitute(item, args)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn validate(templates: &Object) -> Result<(), String> {
    for (name, body) in templates {
        if !is_valid_skill_slug(name) || !body.is_object() || body.get("template").is_some() {
            return Err(format!("invalid or nested perk template {name}"));
        }
        let mut placeholders = Object::new();
        if let Some(params) = body.get("params") {
            for (key, ty) in params
                .as_object()
                .ok_or("expected template params mapping")?
            {
                if !is_valid_skill_slug(key)
                    || !matches!(ty.as_str(), Some("integer" | "buff" | "seconds"))
                {
                    return Err(format!("invalid parameter {name}.{key}: {ty}"));
                }
                placeholders.insert(key.clone(), Value::Null);
            }
        }
        substitute(&mut body.clone(), &placeholders)
            .map_err(|e| format!("template {name}: {e}"))?;
    }
    Ok(())
}

pub(super) fn expand(raw: &mut Value, templates: &Object) -> Result<(), String> {
    let obj = raw.as_object_mut().ok_or("expected perk mapping")?;
    let Some(name) = obj.get("template") else {
        if obj.contains_key("params") {
            return Err("params require a template".into());
        }
        return Ok(());
    };
    let name = name.as_str().ok_or("invalid template name")?;
    let mut body = templates
        .get(name)
        .ok_or_else(|| format!("unknown perk template {name}"))?
        .clone();
    let schema = body
        .as_object_mut()
        .ok_or("invalid template")?
        .remove("params")
        .unwrap_or_default();
    let params = obj
        .remove("params")
        .unwrap_or_else(|| Value::Object(Object::new()));
    let args = params.as_object().ok_or("expected params mapping")?;
    let empty = Object::new();
    let fields = schema.as_object().unwrap_or(&empty);
    for (key, kind) in fields {
        if !args
            .get(key)
            .is_some_and(|v| matches_kind(kind.as_str().unwrap_or_default(), v))
        {
            return Err(format!("missing or invalid {kind} parameter {key}"));
        }
    }
    if let Some(key) = args.keys().find(|k| !fields.contains_key(*k)) {
        return Err(format!("unknown parameter {key}"));
    }
    substitute(&mut body, args)?;
    apply_template_overrides(&mut body, raw.take());
    *raw = body;
    Ok(())
}
