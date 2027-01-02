//! Exercise standalone Layout simulation and checkpointed mode progression.
use mechcore_engine::perk_battle::PerkBattle;
use mechcore_mode::RoundTransition;
use serde_json::Value;
use std::sync::atomic::AtomicBool;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let battle = PerkBattle::load(&[args.next().ok_or("expected PACK REQUEST")?])?;
    let path = args.next().ok_or("expected REQUEST")?;
    let bytes = std::fs::read(&path)?;
    let request: Value = if std::path::Path::new(&path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        serde_json::from_slice(&bytes)?
    } else {
        yaml_serde::from_slice(&bytes)?
    };
    let cancel = AtomicBool::new(false);
    if request["kind"] == "layout" {
        println!(
            "{}",
            serde_json::to_string(&battle.simulate(request, &cancel)?)?
        );
        return Ok(());
    }
    let mode = battle.mode(request["state"]["mode"].as_str().unwrap_or("standard"))?;
    let header = request
        .get("header")
        .map(|doc| mode.decode_state(doc.clone(), None))
        .transpose()?;
    let mut state = mode.decode_state(request["state"].clone(), header.as_ref())?;
    if let Some(options) = request.get("opening") {
        state = mode.open_round(&state, 1, options)?;
    }
    if let Some(actions) = request.get("actions") {
        state = mode.apply_actions(&state, actions)?;
    }
    let saved = mode.encode_state(&state, None, false)?;
    let restored = mode.decode_state(saved.clone(), None)?;
    let transition = battle.advance(&mode, &state, &cancel)?;
    let mut output = if let Some((layout, report)) = transition.battle {
        assert_eq!(Some(&layout), battle.project(&mode, &restored)?.as_ref());
        let mut output = serde_json::to_value(report)?;
        output["layout"] = layout;
        output
    } else {
        serde_json::json!({"outcome":null})
    };
    let next = transition.next;
    assert_eq!(next, mode.settle_round(&restored, &output["outcome"])?);
    output["deployment"] = saved;
    match next {
        RoundTransition::Opened(s) => output["next"] = mode.encode_state(&s, None, false)?,
        RoundTransition::Finished(result) => output["result"] = result,
    }
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}
