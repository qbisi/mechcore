//! Persistent skill locals. Names and dimensions are resolved once per binding.
use super::{BehaviorParamType, BehaviorParamValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalType {
    Integer,
    Timer,
    Boolean,
    Rate,
    Meters,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arithmetic {
    #[serde(rename = "+")]
    Add,
    #[serde(rename = "-")]
    Sub,
    #[serde(rename = "*")]
    Mul,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Expr {
    Integer(i32),
    Boolean(bool),
    Seconds {
        seconds: f64,
    },
    Rate {
        rate: f64,
    },
    Meters {
        meters: f64,
    },
    Param {
        param: String,
    },
    Local {
        local: String,
    },
    Next {
        next: String,
    },
    Steps {
        steps: Box<Self>,
    },
    Binary {
        op: Arithmetic,
        left: Box<Self>,
        right: Box<Self>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Constant(i64),
    Slot(usize),
    Next(usize),
    Steps(Box<Self>),
    Binary(Arithmetic, LocalType, Box<Self>, Box<Self>),
}
pub(super) fn check_defaults(
    who: &str,
    params: &BTreeMap<String, BehaviorParamType>,
    defaults: &BTreeMap<String, BehaviorParamValue>,
) -> Result<(), String> {
    for (name, v) in defaults {
        let ty = params
            .get(name)
            .ok_or_else(|| format!("{who}: unknown default {name}"))?;
        v.validate_for_type(who, name, *ty)?;
    }
    Ok(())
}
