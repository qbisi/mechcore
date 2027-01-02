//! Static simulator ID spelling for grouped battle activations and equipment.
use crate::compiled_catalog::{active_rules, try_with_active_rules, with_active_rules};
/// The unit a technology belongs to.
#[must_use]
pub fn technology_owner(technology: i32) -> Option<i32> {
    with_active_rules(|rules| rules.technology_owner(technology))
}

pub(crate) trait Kind {
    const WHAT: &'static str;
    fn resolve_name(id: i32) -> Result<Option<String>, String>;
    fn resolve_id(name: &str) -> Result<Option<i32>, String>;
}

macro_rules! static_kind {
    ($kind:ident, $field:ident, $what:literal) => {
        pub(crate) struct $kind;
        impl Kind for $kind {
            const WHAT: &'static str = $what;
            fn resolve_name(id: i32) -> Result<Option<String>, String> {
                try_with_active_rules(|rules| Ok(rules.names.$field.name(id).map(str::to_owned)))
            }
            fn resolve_id(name: &str) -> Result<Option<i32>, String> {
                try_with_active_rules(|rules| Ok(rules.names.$field.id(name)))
            }
        }
    };
}

static_kind!(Equipment, equipment, "equipment item");
pub(crate) fn name_of<K: Kind, E: serde::ser::Error>(id: i32) -> Result<String, E> {
    K::resolve_name(id)
        .map_err(E::custom)?
        .ok_or_else(|| E::custom(format!("{} {id} has no name in this build", K::WHAT)))
}

pub(crate) fn id_of<K: Kind, E: serde::de::Error>(name: &str) -> Result<i32, E> {
    K::resolve_id(name)
        .map_err(E::custom)?
        .ok_or_else(|| E::custom(format!("no {} of this build is named {name}", K::WHAT)))
}

/// A variant's local slug, within its owning unit.
pub(crate) fn variant_name<E: serde::ser::Error>(unit: i32, variant: i32) -> Result<String, E> {
    try_with_active_rules(|rules| {
        rules
            .variant_key(unit, variant)
            .map(str::to_owned)
            .ok_or_else(|| format!("variant {variant} is not one of unit {unit}'s"))
    })
    .map_err(E::custom)
}

/// A variant's ID, from its local slug within its owning unit.
pub(crate) fn variant_id<E: serde::de::Error>(
    unit_name: &str,
    unit: i32,
    name: &str,
) -> Result<i32, E> {
    try_with_active_rules(|rules| {
        rules
            .names
            .variants
            .get(&unit)
            .and_then(|named| named.id(name))
            .ok_or_else(|| format!("{name} is not a variant of unit {unit_name}"))
    })
    .map_err(E::custom)
}

/// A technology's name, within its unit.
pub(crate) fn technology_name<E: serde::ser::Error>(
    unit: i32,
    technology: i32,
) -> Result<String, E> {
    try_with_active_rules(|rules| {
        rules
            .technology_key(unit, technology)
            .map(str::to_owned)
            .ok_or_else(|| format!("technology {technology} is not one of unit {unit}'s"))
    })
    .map_err(E::custom)
}

/// A technology's ID, from its name within its unit.
pub(crate) fn technology_id<E: serde::de::Error>(unit: i32, name: &str) -> Result<i32, E> {
    try_with_active_rules(|rules| {
        rules
            .names
            .technologies
            .get(&unit)
            .and_then(|named| named.id(name))
            .ok_or_else(|| format!("{name} is not a technology of unit {unit}"))
    })
    .map_err(E::custom)
}

pub(crate) mod equipment {
    pub(crate) mod many {
        use crate::names::Equipment;
        use serde::{Deserialize, Deserializer, Serializer};
        pub(crate) fn serialize<S: Serializer>(
            ids: &[i32],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(
                ids.iter()
                    .map(|id| crate::names::name_of::<Equipment, S::Error>(*id))
                    .collect::<Result<Vec<_>, S::Error>>()?,
            )
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<i32>, D::Error> {
            Vec::<String>::deserialize(deserializer)?
                .iter()
                .map(|name| crate::names::id_of::<Equipment, D::Error>(name))
                .collect()
        }
    }
}
pub(crate) mod variants {
    use serde::de::MapAccess;
    use serde::{Deserializer, Serializer};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;

    pub(crate) fn serialize<S: Serializer>(ids: &[i32], serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let rules = super::active_rules().map_err(S::Error::custom)?;
        let mut grouped: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for &id in ids {
            let unit = rules
                .variant_owner(id)
                .ok_or_else(|| S::Error::custom(format!("variant {id} belongs to no unit")))?;
            grouped.entry(unit).or_default().push(id);
        }
        let mut rows = Vec::with_capacity(grouped.len());
        for (unit, mut variants) in grouped {
            let unit_name = rules
                .unit_type_from_id(unit)
                .map(|(name, _)| name.to_owned())
                .ok_or_else(|| {
                    S::Error::custom(format!("unit ID {unit} has no type name in this build"))
                })?;
            variants.sort_unstable();
            let named = variants
                .iter()
                .map(|variant| super::variant_name::<S::Error>(unit, *variant))
                .collect::<Result<Vec<_>, _>>()?;
            rows.push((unit_name, named));
        }
        serializer.collect_map(rows)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<i32>, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Vec<i32>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a {unit: [variant, ...]} mapping")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                use serde::de::Error;
                let mut seen_units = BTreeSet::new();
                let mut ids = Vec::new();
                while let Some((unit_name, variants)) =
                    access.next_entry::<String, Vec<String>>()?
                {
                    let unit = crate::catalog::unit_id_from_type(&unit_name).ok_or_else(|| {
                        M::Error::custom(format!("{unit_name} is not a unit type of this build"))
                    })?;
                    if !seen_units.insert(unit) {
                        return Err(M::Error::custom(format!(
                            "duplicate unit key {unit_name} in variants"
                        )));
                    }
                    let mut seen_variants = BTreeSet::new();
                    for slug in &variants {
                        let id = super::variant_id::<M::Error>(&unit_name, unit, slug)?;
                        if !seen_variants.insert(id) {
                            return Err(M::Error::custom(format!(
                                "duplicate variant {unit_name}.{slug} in variants"
                            )));
                        }
                        ids.push(id);
                    }
                }
                ids.sort_unstable();
                Ok(ids)
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// Technologies grouped by the unit they belong to, `{fang: [name, ...]}`:
/// units in ID order, a unit's technologies in ID order. Stored flat, as IDs.
pub(crate) mod technologies {
    use serde::{Deserializer, Serializer};
    use std::collections::BTreeMap;

    pub(crate) fn serialize<S: Serializer>(ids: &[i32], serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut grouped: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for id in ids {
            let unit = super::technology_owner(*id)
                .ok_or_else(|| S::Error::custom(format!("technology {id} belongs to no unit")))?;
            grouped.entry(unit).or_default().push(*id);
        }
        super::loadout::serialize(&grouped, serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<i32>, D::Error> {
        let grouped = super::loadout::deserialize(deserializer)?;
        let mut ids: Vec<i32> = grouped.into_values().flatten().collect();
        ids.sort_unstable();
        Ok(ids)
    }
}
pub mod loadout {
    use serde::de::MapAccess;
    use serde::{Deserializer, Serializer};
    use std::borrow::Borrow;
    use std::collections::BTreeMap;
    use std::fmt;

    /// Writes a loadout by name (`{unit: [tech, ...]}`).
    ///
    /// # Errors
    ///
    /// Returns an error when a unit or a technology has no name in this build.
    pub fn serialize<S, M>(map: &M, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        M: Borrow<BTreeMap<i32, Vec<i32>>>,
    {
        use serde::ser::Error;
        let rules = super::active_rules().map_err(S::Error::custom)?;
        let mut rows = Vec::new();
        for (unit, technologies) in map.borrow() {
            let name = rules
                .unit_type_from_id(*unit)
                .map(|(name, _)| name.to_owned())
                .ok_or_else(|| {
                    S::Error::custom(format!("unit ID {unit} has no type name in this build"))
                })?;
            let mut sorted = technologies.clone();
            sorted.sort_unstable();
            let named = sorted
                .iter()
                .map(|technology| super::technology_name::<S::Error>(*unit, *technology))
                .collect::<Result<Vec<_>, _>>()?;
            rows.push((name, named));
        }
        serializer.collect_map(rows)
    }

    /// Reads a loadout written either as `"full"` or as `{unit: [tech, ...]}`.
    ///
    /// # Errors
    ///
    /// Returns an error when a string other than `"full"` or an unknown unit/technology name is given.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<i32, Vec<i32>>, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = BTreeMap<i32, Vec<i32>>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("\"full\" or a {unit: [tech, ...]} mapping")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value == "full" {
                    super::try_with_active_rules(|rules| Ok(rules.unit_technologies()))
                        .map_err(E::custom)
                } else {
                    Err(E::custom(format!(
                        "tech_loadout must be \"full\" or a {{unit: [tech, ...]}} mapping, got {value:?}"
                    )))
                }
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                use serde::de::Error;
                let mut map = BTreeMap::new();
                while let Some((name, technologies)) = access.next_entry::<String, Vec<String>>()? {
                    let unit = crate::catalog::unit_id_from_type(&name).ok_or_else(|| {
                        M::Error::custom(format!("{name} is not a unit type of this build"))
                    })?;
                    let mut ids = technologies
                        .iter()
                        .map(|technology| super::technology_id::<M::Error>(unit, technology))
                        .collect::<Result<Vec<_>, _>>()?;
                    ids.sort_unstable();
                    map.insert(unit, ids);
                }
                Ok(map)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}
