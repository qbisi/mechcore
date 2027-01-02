use super::tests::compile;
use serde_json::{Value as Json, json};

const MODE: &str = r#"
def initialize(m):
    t = m.types
    target = t.one_of({"unit":t.index,"area":t.list_of(t.position)})
    args = {"id":t.index,"where":t.position,"turn":t.optional(t.boolean,default=False),"target":t.optional(target)}
    m.action("place",fields=args,apply=place,normalize=t.consecutive_move(unit="id",position="where"))
    args.clear()
    m.action("pay",fields={"cost":t.integer(min=0)},apply=pay)

def place(ctx,args):
    if len(ctx.board) != 6 or ctx.slot not in ctx.board:
        fail("opponent visible")
    return {"player":args}

def pay(ctx,args):
    amount = ctx.board[ctx.slot]["supply"] - args["cost"]
    i,words = ctx.draw(ctx.player["words"],4)
    if amount < 0:
        fail("insufficient supply")
    return {"board":{"supply":amount},"player":{"words":words},"shared":{"cost":args["cost"]}}

def merge_shared(base,left,right):
    return {"cost":left["cost"]+right["cost"]}

def finish_actions(ctx):
    if ctx.board[ctx.slot]["supply"] == 10:
        fail("no purchase")

def decode_state(ctx,data):
    return data

def validate_state(ctx,state):
    if ctx.round != None and 3 in [ctx.board[side]["supply"] for side in ["blue","red"]]:
        fail("invalid balance")

def encode_state(ctx,data):
    return data
"#;

fn doc() -> Json {
    let side = json!({"supply":10,"mode_state":{"words":[1,2,3,4]}});
    json!({"kind":"state","mode":"sandbox","seed":1,"map":"field","round":2,"blue":side,"red":side})
}

#[test]
fn registration_checks_handlers_schemas_defaults_and_normalizer_bindings() {
    for invalid in [
        "m.action('place',fields={},apply=pay)",
        "m.action('other',fields={},apply=finish_actions)",
        "m.action('other',fields={},apply=42)",
        "m.action('other',fields={'type':t.string},apply=pay)",
        "m.action('other',fields={'id':t.optional(t.index,default=None)},apply=pay)",
        "m.action('other',fields={'id':t.optional(t.index,default=-1)},apply=pay)",
        "m.action('other',fields={'id':t.optional(t.boolean,default=1)},apply=pay)",
        "m.action('other',fields={'id':t.one_of({})},apply=pay)",
        "m.action('other',fields={'id':t.list_of(t.optional(t.index))},apply=pay)",
        "m.action('other',fields={},apply=pay,normalize=t.consecutive_move())",
        "m.action('other',fields={'index':t.optional(t.index),'position':t.position},apply=pay,normalize=t.consecutive_move())",
        "m.action('other',fields={'index':t.index,'position':t.string},apply=pay,normalize=t.consecutive_move())",
    ] {
        let source = MODE.replace("    args.clear()", &format!("    {invalid}"));
        assert!(compile(&source).is_err(), "accepted {invalid}");
    }
}

#[test]
fn operands_are_typed_defaulted_and_frozen_for_reflection() {
    let m = compile(MODE).unwrap();
    let registry = m.actions().unwrap();
    assert_eq!(
        registry["place"]["order"],
        json!(["id", "where", "turn", "target"])
    );
    assert_eq!(registry["place"]["normalize"]["position"], "where");
    assert!(registry["place"].get("apply").is_none());
    let mut raw = json!({"type":"place","id":0,"where":{"x":-1,"y":2},"target":{"area":[{"x":1,"y":2},{"x":-3,"y":4}]}});
    let canonical = raw.clone();
    raw["turn"] = json!(false);
    assert_eq!(m.canonical_action(&raw).unwrap(), canonical);
    let start = m.decode_state(doc(), None).unwrap();
    let next = m.apply_action(&start, "red", &canonical).unwrap();
    assert_eq!(next.mode_state()["red"]["turn"], false);
    assert_eq!(next.mode_state()["red"]["target"], raw["target"]);
    assert_eq!(next.mode_state()["blue"], start.mode_state()["blue"]);
    for (field, bad) in [
        ("id", json!(-1)),
        ("id", json!(true)),
        ("turn", json!(0)),
        ("target", json!({})),
        ("target", json!({"unit":1,"area":[]})),
        ("target", json!({"area":[{"x":1,"y":2,"z":3}]})),
        ("where", json!({"x":5})),
        ("type", json!("unregistered")),
        ("unit", json!(0)),
    ] {
        let mut input = raw.clone();
        input[field] = bad;
        assert!(m.canonical_action(&input).is_err(), "{input}");
    }
}

#[test]
fn two_seats_merge_only_after_valid_steps_and_sequence_end() {
    let m = compile(MODE).unwrap();
    let start = m.decode_state(doc(), None).unwrap();
    let actions = json!({"kind":"action","round":2,"blue":[{"type":"pay","cost":4}],"red":[{"type":"pay","cost":5}]});
    let after = m.apply_actions(&start, &actions).unwrap();
    assert_eq!(after.mode_state()["shared"]["cost"], 9);
    assert_eq!(after.board()["blue"]["supply"], 6);
    assert_eq!(after.board()["red"]["supply"], 5);
    for (bad, reason) in [
        (json!([]), "red sequence end"),
        (json!([{"type":"pay","cost":7}]), "invalid balance"),
        (
            json!([{"type":"pay","cost":2},{"type":"pay","cost":99}]),
            "red[1]",
        ),
        (
            json!([{"type":"place","id":0,"where":{"x":0,"y":1},"target":{"area":[{"x":0,"y":false}]}}]),
            "red[0].target.area[0].y",
        ),
    ] {
        let mut input = actions.clone();
        input["red"] = bad;
        let error = m.apply_actions(&start, &input).unwrap_err();
        assert!(format!("{error:#}").contains(reason), "{error:#}");
        assert_eq!(m.encode_state(&start, None, true).unwrap(), doc());
        assert_eq!(m.apply_actions(&start, &actions).unwrap(), after);
    }
}

#[test]
fn invalid_writes_and_foreign_actions_are_refused() {
    for output in [
        "{'red':{}}",
        "{'board':{'mode_state':{}}}",
        "{'player':1}",
        "{'board':{'next_index':{}}}",
        "ctx.player.update({'n':1})",
    ] {
        let mode = compile(&MODE.replace("{\"player\":args}", output)).unwrap();
        let start = mode.decode_state(doc(), None).unwrap();
        let action = json!({"type":"place","id":0,"where":{"x":0,"y":1}});
        assert!(mode.apply_action(&start, "blue", &action).is_err());
    }
    let empty = compile("def initialize(m):\n    pass\n").unwrap();
    assert!(
        empty
            .canonical_action(&json!({"type":"pay","cost":0}))
            .is_err()
    );
}

#[test]
fn consecutive_moves_require_valid_and_equivalent_replay() {
    let script = r#"
def initialize(m):
    t=m.types
    m.action("jump",fields={"key":t.index,"to":t.position},apply=jump,normalize=t.consecutive_move(unit="key",position="to"))
def movement_region(ctx,position):
    return "east" if position["x"]>=0 else "west"
def jump(ctx,args):
    x=args["to"]["x"]
    old=ctx.board[ctx.slot]["units"][0]
    if x==99 or abs(x-old["position"]["x"])>10:
        fail("illegal jump")
    return {"board":{"units":[dict(old,position=args["to"])]}}
def decode_state(ctx,raw):
    return raw
def validate_state(ctx,state):
    pass
"#;
    let mut start = doc();
    start["blue"]["units"] = json!([{"index":0,"name":"bot","position":{"x":0,"y":0}}]);
    start["blue"]["next_index"] = json!({"unit":1,"contraption":0});
    let run = |src: &str, coords: &[i32]| -> anyhow::Result<Json> {
        let mode = compile(src)?;
        let snapshot = mode.decode_state(start.clone(), None)?;
        let steps: Vec<_> = coords
            .iter()
            .map(|x| json!({"type":"jump","key":0,"to":{"x":x,"y":0}}))
            .collect();
        let result = mode.normalize_actions(
            &snapshot,
            &json!({"kind":"action","round":2,"blue":steps,"red":[]}),
        )?;
        Ok(json!(
            result["blue"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a["to"]["x"].clone())
                .collect::<Vec<_>>()
        ))
    };
    assert_eq!(run(script, &[4, 0]).unwrap(), json!([0]));
    assert_eq!(
        run(script, &[2, 4, -1, -2, -3]).unwrap(),
        json!([4, -1, -3])
    );
    assert_eq!(run(script, &[7, 14]).unwrap(), json!([7, 14]));
    assert!(run(script, &[99, 4]).is_err());
    let paid = script.replace(
        r#"return {"board":{"units""#,
        r#"return {"board":{"supply":ctx.board[ctx.slot]["supply"]-1,"units""#,
    );
    assert_eq!(run(&paid, &[2, 4]).unwrap(), json!([2, 4]));
}

#[test]
fn area_geometry_rejects_invalid_points_before_placement() {
    let source = MODE.replace(
        r#"return {"player":args}"#,
        r#"
    shape={"type":"line","length":40,"width":10}
    spec={"positions":2,"map_rule":"contained","shape":shape}
    points=ctx.area(spec,args["target"]["area"],[-50,-50,50,50],[])
    return {"player":{"points":points}}"#,
    );
    let mode = compile(&source).unwrap();
    let start = mode.decode_state(doc(), None).unwrap();
    let mut action = json!({"type":"place","id":0,"where":{"x":0,"y":0},"target":{"area":[{"x":0,"y":0},{"x":1,"y":0}]}});
    let after = mode.apply_action(&start, "blue", &action).unwrap();
    assert_eq!(after.mode_state()["blue"]["points"][1]["x"], 40);
    for bad in [
        json!([]),
        json!([{"x":30,"y":0},{"x":40,"y":0}]),
        json!([{"x":0,"y":0},{"x":i32::MAX,"y":0}]),
    ] {
        action["target"]["area"] = bad;
        assert!(mode.apply_action(&start, "blue", &action).is_err());
    }
}

#[test]
fn settlement_is_exclusive_and_never_reopens_terminal_results() {
    let src = MODE.replace(
        r#"    if ctx.board[ctx.slot]["supply"] == 10:"#,
        "    if False:",
    );
    let src = format!(
        "{src}\n{}",
        r#"
def battle_map(ctx,state):
    return "field" if ctx.round == 2 else None
def settle_round(ctx,state):
    if ctx.options=="resume":
        return {"state":state}
    return ctx.options
def open_round(ctx,state):
    return {"state":state,"blue":{},"red":{}}
"#
    );
    let mode = compile(&src).unwrap();
    let start = mode.decode_state(doc(), None).unwrap();
    assert_eq!(mode.battle_map(&start).unwrap().as_deref(), Some("field"));
    let result = json!({"winner":[],"round":2});
    let end = mode
        .settle_round(&start, &json!({"result":result}))
        .unwrap();
    assert_eq!(end, crate::RoundTransition::Finished(result.clone()));
    let crate::RoundTransition::Opened(next) = mode.settle_round(&start, &json!("resume")).unwrap()
    else {
        panic!("expected opening")
    };
    assert_eq!(next.board()["round"], 3);
    assert_eq!(mode.battle_map(&next).unwrap(), None);
    let patch = json!({"state":start.mode_state(),"board":{"blue":{"supply":7},"red":{}}});
    let crate::RoundTransition::Opened(changed) = mode.settle_round(&start, &patch).unwrap() else {
        panic!("expected opening")
    };
    assert_eq!(changed.board()["blue"]["supply"], 7);
    assert_ne!(start.board()["blue"]["supply"], 7);
    for bad in [
        json!({"result":result,"state":{}}),
        json!({"result":{"round":2,"winner":"red"}}),
        json!({"result":{"round":2,"winner":["red","blue"]}}),
        json!({"result":{"round":2,"winner":["red","red"]}}),
        json!({"result":{"round":2,"winner":["green"]}}),
        json!({"state":start.mode_state(),"board":{"blue":{}}}),
        json!({"state":start.mode_state(),"board":{"blue":{"mode_state":{}},"red":{}}}),
        json!({"result":{"round":1,"winner":["red"]}}),
        json!({"state":{}}),
    ] {
        assert!(mode.settle_round(&start, &bad).is_err());
    }
}

#[test]
fn deployment_rejects_recycled_or_skipped_ids() {
    let src = MODE.replace(
        r#"return {"player":args}"#,
        r#"
    new={"index":args["id"],"name":"bot","position":args["where"]}
    return {"board":{"units":[new],"next_index":{"unit":args["id"]+1,"contraption":0}}}"#,
    );
    let mode = compile(&src).unwrap();
    let mut doc = doc();
    doc["blue"]["next_index"] = json!({"unit":1,"contraption":0});
    let start = mode.decode_state(doc, None).unwrap();
    for id in [0, 1, 2] {
        let raw = json!({"type":"place","id":id,"where":{"x":1,"y":2}});
        assert_eq!(mode.apply_action(&start, "blue", &raw).is_ok(), id == 1);
    }
}

#[test]
fn stop_skips_only_unrequested_empty_submissions_on_replay() {
    let source = MODE.replace(
        "def finish_actions(ctx):",
        r#"def finish_actions(ctx):
    if ctx.board[ctx.slot]["supply"] == 9:
        return {"stop":True}"#,
    ) + r#"
def battle_map(ctx,state):
    return None

def settle_round(ctx,state):
    return {"result":{"round":ctx.round,"winner":["red"]}}
"#;
    let mode = compile(&source).unwrap();
    let start = mode.decode_state(doc(), None).unwrap();
    let stop = json!([{"type":"pay","cost":1}]);
    let mut actions = json!({"kind":"action","round":2,"blue":stop,"red":[]});
    let (submitted, ended) = mode.submit_slot(&start, "blue", &stop).unwrap();
    assert!(ended);
    assert!(mode.submit_slot(&start, "red", &json!([])).is_err());
    assert!(mode.submit_slot(&start, "green", &stop).is_err());
    assert_eq!(mode.apply_actions(&start, &actions).unwrap(), submitted);
    assert_eq!(mode.normalize_actions(&start, &actions).unwrap(), actions);
    assert_eq!(mode.battle_map(&submitted).unwrap(), None);
    mode.settle_round(&submitted, &Json::Null).unwrap();
    for bad in [stop.clone(), Json::Null, json!({})] {
        actions["red"] = bad;
        assert!(mode.apply_actions(&start, &actions).is_err());
    }
    actions["red"] = stop.clone();
    actions["blue"] = json!([{"type":"pay","cost":2}]);
    assert!(mode.apply_actions(&start, &actions).is_ok());
    for invalid in ["True", "{}", "{'stop':False}", "{'stop':True,'extra':1}"] {
        let bad = compile(&source.replace(r#"{"stop":True}"#, invalid)).unwrap();
        assert!(bad.submit_slot(&start, "blue", &stop).is_err());
    }
}

#[test]
fn creation_binds_the_selected_map_and_checks_the_opening() {
    let src = format!(
        "{MODE}\n{}",
        r#"
def create_match(ctx, options):
    ctx.fields(options,["map"],"options")
    return {"map":options.get("map","field"),"blue":{},"red":{}}
def initial_state(ctx,state):
    return {"kind":"state","round":0,"blue":{"supply":5},"red":{"supply":5}}
"#
    );
    let mode = compile(&src).unwrap();
    let (header, opening) = mode.create_match(17, None, &json!({})).unwrap();
    assert_eq!(header.board()["map"], "field");
    assert_eq!(opening.board()["seed"], 17);
    assert!(mode.create_match(17, Some("field"), &json!({})).is_ok());
    assert!(mode.create_match(17, Some("other"), &json!({})).is_err());
    assert!(mode.create_match(17, None, &json!({"extra":1})).is_err());
    assert!(mode.create_match(0, None, &json!({})).is_err());
    let wrong = compile(&src.replace("\"round\":0", "\"round\":1")).unwrap();
    assert!(wrong.create_match(17, None, &json!({})).is_err());
}

#[test]
fn stream_replays_each_checkpoint_and_requires_list_winners() {
    let mode = compile(MODE).unwrap();
    let mut state = doc();
    for k in ["seed", "map", "mode"] {
        state.as_object_mut().unwrap().remove(k);
    }
    let header = json!({"kind":"match","mode":"sandbox","map":"field","seed":1,"blue":{},"red":{}});
    let actions = json!({"kind":"action","round":2,"blue":[{"type":"pay","cost":2}],"red":[{"type":"pay","cost":1}]});
    let prefix = format!("{header}\n---\n{state}");
    let deployed = format!("{prefix}\n---\n{actions}");
    let completed = format!("{deployed}\n---\nkind: result\nround: 2\nwinner: [blue]");
    for text in [&prefix, &deployed, &completed] {
        let game = mode.read_match(text.as_bytes()).unwrap();
        for expanded in [false, true] {
            let yaml = mode.write_match(&game, expanded).unwrap();
            let restored = mode.read_match(yaml.as_bytes()).unwrap();
            assert_eq!(restored.rounds[0].deployed, game.rounds[0].deployed);
            assert_eq!(restored.result, game.result);
        }
    }
    for invalid in ["blue", "null", "[blue, blue]", "[green]"] {
        assert!(
            mode.read_match(completed.replace("[blue]", invalid).as_bytes())
                .is_err()
        );
    }
    for bad in [
        format!("{prefix}\n---\n{state}"),
        format!("{deployed}\n---\n{actions}"),
        format!("{completed}\n---\n{state}"),
    ] {
        assert!(mode.read_match(bad.as_bytes()).is_err());
    }
}
