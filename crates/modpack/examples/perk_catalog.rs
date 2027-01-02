//! Compile a supplied pack closure and verify the expanded JSON boundary.
use mechcore_modpack::perks::PerkCatalog;
use std::io::Write;

fn main() -> Result<(), String> {
    let paths: Vec<_> = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect();
    if paths.is_empty() {
        return Err("expected one or more dependency-first pack paths".into());
    }
    let source = PerkCatalog::load_closure(&paths)?;
    let bytes = serde_json::to_vec_pretty(source.expanded()).map_err(|e| e.to_string())?;
    let reloaded = PerkCatalog::reload(serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)?;
    if source != reloaded || source.fingerprint() != reloaded.fingerprint() {
        return Err("catalog changed across JSON reload".into());
    }
    let pack = mechcore_modpack::ModPack::load_closure(&paths)?;
    let compiled = pack.try_compiled_rules()?;
    let rules = compiled.export_json()?;
    let native = pack
        .native_ids
        .as_deref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| e.to_string())?;
    let inline = mechcore_modpack::ModPack::from_json_with_compat(
        None,
        &rules.to_string(),
        native.as_deref(),
    )?;
    if pack.fingerprint != inline.fingerprint
        || rules != inline.try_compiled_rules()?.export_json()?
    {
        return Err("pack changed across expanded JSON reload".into());
    }
    eprintln!(
        "{} perks, {} equipment, catalog {}",
        source.perks().count(),
        source.equipments().count(),
        source.fingerprint()
    );
    std::io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|e| e.to_string())
}
