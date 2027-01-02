//! Exercise mode persistence and compare continuation after every checkpoint.
use anyhow::{Context, Result, ensure};
use mechcore_mode::{ModeCatalog, RoundTransition};
use mechcore_modpack::perks::PerkCatalog;
use serde_json::{Value, json};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let pack = args.next().context("expected PACK MODE REQUEST")?;
    let slug = args.next().context("expected MODE")?;
    let path = args.next().context("expected YAML or JSON REQUEST")?;
    let bytes = std::fs::read(&path)?;
    let request: Value = if std::path::Path::new(&path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        serde_json::from_slice(&bytes)?
    } else {
        yaml_serde::from_slice(&bytes)?
    };
    let (rules, bindings) = PerkCatalog::load_bound(&[pack]).map_err(anyhow::Error::msg)?;
    let mode = ModeCatalog::compile(&rules, &bindings, &slug)?;
    let request = if let Some(create) = request.get("create") {
        let seed = i32::try_from(create["seed"].as_i64().context("expected seed")?)?;
        let (header, opening) = mode.create_match(
            seed,
            create["map"].as_str(),
            create.get("options").unwrap_or(&json!({})),
        )?;
        json!({"header":mode.encode_state(&header,None,false)?,"state":mode.encode_state(&opening,Some(&header),false)?})
    } else {
        request
    };
    let header = request
        .get("header")
        .map(|doc| mode.decode_state(doc.clone(), None))
        .transpose()?;
    let mut live = mode.decode_state(request["state"].clone(), header.as_ref())?;
    let mut result = json!({});
    if let Some(h) = &header {
        result["header"] = mode.encode_state(h, None, false)?;
    }
    for (key, expanded) in [("compact", false), ("expanded", true)] {
        result[key] = mode.encode_state(&live, header.as_ref(), expanded)?;
    }
    result["standalone"] = mode.encode_state(&live, None, true)?;
    let mut saved = result["standalone"].clone();
    let mut outputs = Vec::new();
    if let Some(steps) = request.get("openings") {
        for step in steps.as_array().context("expected openings list")? {
            let restored =
                mode.decode_state(serde_json::from_slice(&serde_json::to_vec(&saved)?)?, None)?;
            ensure!(live == restored, "restore mismatch");
            let r = i32::try_from(step["round"].as_i64().context("expected opening round")?)?;
            live = mode.open_round(&live, r, &step["options"])?;
            ensure!(
                live == mode.open_round(&restored, r, &step["options"])?,
                "continuation mismatch"
            );
            saved = mode.encode_state(&live, None, false)?;
            outputs.push(mode.encode_state(&live, None, true)?);
        }
    }
    result["openings"] = json!(outputs);
    if let Some(actions) = request.get("actions") {
        result["registry"] = mode.actions()?;
        let restored = mode.decode_state(saved, None)?;
        let after = mode.apply_actions(&live, actions)?;
        result["normalized"] = mode.normalize_actions(&live, actions)?;
        ensure!(
            after == mode.apply_actions(&restored, actions)?,
            "restored deployment mismatch"
        );
        result["deployment"] = mode.encode_state(&after, None, false)?;
        result["deployed_expanded"] = mode.encode_state(&after, None, true)?;
        live = after;
    }
    if let Some(outcome) = request.get("outcome") {
        let saved = mode.encode_state(&live, None, false)?;
        let restored = mode.decode_state(saved, None)?;
        let next = mode.settle_round(&live, outcome)?;
        ensure!(
            next == mode.settle_round(&restored, outcome)?,
            "restored settlement mismatch"
        );
        match next {
            RoundTransition::Opened(next) => {
                result["next"] = mode.encode_state(&next, None, true)?;
            }
            RoundTransition::Finished(end) => result["result"] = end,
        }
    }
    serde_json::to_writer_pretty(std::io::stdout().lock(), &result)?;
    println!();
    Ok(())
}
