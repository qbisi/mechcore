use super::{Json, Stream, json};
use crate::script::catalog::tests::compile;
use std::hash::{DefaultHasher, Hash, Hasher};

const MODE: &str = r#"
def initialize(mode):
    mode.register("settings", {"credits": 25})

def decode_state(ctx, raw):
    if ctx.kind != "match_round":
        return raw
    ctx.fields(raw["shared"], ["words"], "mode_state")
    return {"shared":{"words":raw["shared"]["words"], "cap":ctx.header["shared"]["cap"]},
            "blue":raw["blue"], "red":raw["red"]}

def validate_state(ctx,state):
    ctx.integer(state["shared"]["cap"], "mode_state.cap", 1, 10)
    if ctx.round != None and not any(state["shared"]["words"]):
        fail("empty stream")

def encode_state(ctx,state):
    if ctx.kind == "match_round":
        return {"shared":{"words":state["shared"]["words"]}, "blue":state["blue"],"red":state["red"]}
    return state

def open_round(ctx,state):
    pick,words = ctx.draw(state["shared"]["words"], 23)
    again,initial = ctx.seeded_indices(ctx.seed,[3,7])
    if ctx.options == "abort":
        fail("after draw")
    if ctx.options == "mutate":
        state["shared"]["words"][0] = 1
    if ctx.options == "empty":
        words = [0,0,0,0]
    if ctx.options == "bad":
        return {"state":state,"blue":{},"green":{}}
    if ctx.options == "blocked":
        ctx.land("blue",[0,0,10,10],[[5,5,10,10]],10,10)
    x,y = ctx.land("blue",[0,0,20,10],[[5,5,10,10]],10,10)
    new = {"shared":{"words":words,"cap":state["shared"]["cap"]},
           "blue":{"item":pick,"position":[x,y],"picks":again,"initial":initial},"red":state["red"]}
    return {"state":new,"blue":{"supply":ctx.catalog["settings"]["credits"]},"red":ctx.options if type(ctx.options)=="dict" else {}}
"#;

fn snapshot() -> Json {
    json!({"kind":"state","round":3,"mode":"sandbox","map":"field","seed":4,
        "mode_state":{"cap":5,"words":[u64::MAX,2,3,4]},"blue":{"mode_state":{"spent":0}},"red":{}})
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn explicit_inheritance_preserves_standalone_and_segment_identity() {
    let mode = compile(MODE).unwrap();
    let header = mode
        .decode_state(
            json!({"kind":"match","mode":"sandbox","map":"field","seed":4,
        "mode_state":{"cap":5},"blue":{"name":"display"},"red":{}}),
            None,
        )
        .unwrap();
    let mut segment:Json=yaml_serde::from_str("kind: state\nround: 3\nmode_state: {words: [18446744073709551615, 2, 3, 4]}\nblue: {mode_state: {spent: 0}}\nred: {}").unwrap();
    let state = mode.decode_state(segment.clone(), Some(&header)).unwrap();
    let independent = mode.decode_state(snapshot(), None).unwrap();
    assert_eq!(state, independent);
    assert_eq!(hash(&state), hash(&independent));
    for expanded in [true, false] {
        assert_eq!(
            mode.encode_state(&state, Some(&header), expanded).unwrap(),
            segment
        );
        assert_eq!(
            mode.encode_state(&state, None, expanded).unwrap(),
            snapshot()
        );
    }
    segment["mode_state"]["cap"] = json!(5);
    let error = mode.decode_state(segment, Some(&header)).unwrap_err();
    assert!(format!("{error:#}").contains("mode_state.cap"));
}

#[test]
fn resumed_opening_matches_direct_stream_and_grid_search() {
    let mode = compile(MODE).unwrap();
    let original = mode.decode_state(snapshot(), None).unwrap();
    let mut rng = Stream::from_state([u64::MAX, 2, 3, 4]).unwrap();
    let index = rng.pick(0, 23);
    let next = mode.open_round(&original, 4, &Json::Null).unwrap();
    let mut seeded = Stream::seeded(4);
    assert_eq!(
        next.mode_state()["blue"]["picks"],
        json!([seeded.pick(0, 3), seeded.pick(0, 7)])
    );
    assert_eq!(next.mode_state()["blue"]["initial"], json!(seeded.state()));
    assert_eq!(next.mode_state()["blue"]["item"], index);
    assert_eq!(next.mode_state()["blue"]["position"], json!([15, 5]));
    assert_eq!(next.mode_state()["shared"]["words"], json!(rng.state()));
    assert_eq!(next.board()["blue"]["supply"], 25);
    let doc = mode.encode_state(&next, None, false).unwrap();
    let restored = mode.decode_state(doc, None).unwrap();
    assert_eq!(
        mode.open_round(&next, 5, &Json::Null).unwrap(),
        mode.open_round(&restored, 5, &Json::Null).unwrap()
    );
    assert!(mode.open_round(&next, 4, &Json::Null).is_err());
}

#[test]
fn rejected_openings_publish_neither_draws_nor_partial_changes() {
    let mode = compile(MODE).unwrap();
    let state = mode.decode_state(snapshot(), None).unwrap();
    let expected = mode.open_round(&state, 4, &Json::Null).unwrap();
    for option in [
        json!("abort"),
        json!("mutate"),
        json!("empty"),
        json!("bad"),
        json!("blocked"),
        json!({"mode_state":{}}),
        json!({"supply":false}),
        json!({"next_index":{"unit":-1,"contraption":1}}),
    ] {
        assert!(mode.open_round(&state, 4, &option).is_err(), "{option}");
        assert_eq!(mode.open_round(&state, 4, &Json::Null).unwrap(), expected);
    }
    let mut zero = snapshot();
    zero["mode_state"]["words"] = json!([0, 0, 0, 0]);
    assert!(mode.decode_state(zero, None).is_err());
    for words in [json!([1, 2, 3]), json!([-1, 2, 3, 4])] {
        let mut doc = snapshot();
        doc["mode_state"]["words"] = words;
        let malformed = mode.decode_state(doc, None).unwrap();
        assert!(mode.open_round(&malformed, 4, &Json::Null).is_err());
    }
}

#[test]
fn read_only_hooks_cannot_draw_or_discard_state() {
    for expr in [
        "ctx.draw(state['shared']['words'], 2)",
        "ctx.land(\"blue\",[0,0,10,10],[],10,10)",
        "state['red'].update({'x':1})",
    ] {
        let source = MODE.replace(
            "    return state\n",
            &format!("    {expr}\n    return state\n"),
        );
        let mode = compile(&source).unwrap();
        let state = mode.decode_state(snapshot(), None).unwrap();
        assert!(mode.encode_state(&state, None, false).is_err());
    }
    let mode =
        compile(&MODE.replace("    return state\n", "    return dict(state, blue={})\n")).unwrap();
    let state = mode.decode_state(snapshot(), None).unwrap();
    assert!(
        mode.encode_state(&state, None, true)
            .unwrap_err()
            .to_string()
            .contains("lossy")
    );
}

#[test]
fn recovered_formations_keep_only_identity_and_investment() {
    let mode = compile(MODE).unwrap();
    let mut doc = snapshot();
    let tombstone =
        json!({"index":0,"name":"u","value":10,"level":2,"source":"joined","recovered":true});
    doc["blue"]["next_index"] = json!({"unit":1,"contraption":0});
    doc["blue"]["units"] = json!([tombstone]);
    let snapshot = mode.decode_state(doc.clone(), None).unwrap();
    assert_eq!(snapshot.board()["blue"]["units"][0], tombstone);
    for (field, value) in [
        ("position", json!({"x":0,"y":1})),
        ("exp", json!("1/2")),
        ("rotated", json!(false)),
        ("equipments", json!([])),
        ("travelling", json!(false)),
        ("recordPosition", Json::Null),
        ("recordRotated", json!(false)),
        ("extra", json!(1)),
        ("recovered", json!("true")),
    ] {
        let mut invalid = doc.clone();
        invalid["blue"]["units"][0][field] = value;
        assert!(mode.decode_state(invalid, None).is_err(), "{field}");
    }
}

#[test]
fn malformed_envelopes_fail_before_publication() {
    let mode = compile(MODE).unwrap();
    for (key, value) in [
        ("round", json!(-1)),
        ("map", json!("")),
        ("map", json!(1)),
        ("map_id", json!(1)),
        ("slots", json!({})),
        ("green", json!({})),
        ("blue", Json::Null),
        ("blue", json!({"structures":[]})),
        (
            "red",
            json!({"next_index":{"unit":1},"units":[{"index":0,"perks":[]}]}),
        ),
        (
            "red",
            json!({"next_index":{"unit":1},"units":[{"index":1}]}),
        ),
        ("blue", json!({"constructions":[{"index":0},{"index":0}]})),
        ("mode_state", json!({"cap":true,"words":[1,2,3,4]})),
        ("mode_state", json!([])),
        ("mode", json!("other")),
        ("seed", json!(0)),
        ("kind", json!("match")),
    ] {
        let mut doc = snapshot();
        doc[key] = value;
        assert!(mode.decode_state(doc, None).is_err(), "{key}");
    }
}
