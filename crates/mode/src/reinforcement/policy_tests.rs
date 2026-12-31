use super::test_support::{BaselinePack, MAP_ID, card_spec};
use super::{Context, Dealer, StandardMode, Stream, opening};
use std::sync::Arc;

fn policy(refresh: &str, eligible: &str) -> Arc<StandardMode> {
    let mut bp = BaselinePack::new()
        .ordinary_count(1)
        .add_specialist_card("one", 3010, 0, card_spec(true))
        .add_variant_card("trooper", "first", 3101, 1, 0, card_spec(false))
        .add_variant_card("trooper", "second", 3102, 1, 0, card_spec(false));
    let entry = format!(
        r#"
def initialize(catalog):
    pass

def refresh(catalog, pool, players, rng, round):
    {refresh}

def eligible_cards(catalog, cards, round, previous):
    return {eligible}

def on_choose(catalog, pool, card):
    pool.remove(card)
    fail("do not publish")
"#
    );
    bp.rules
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .scripts
        .insert("mode.star".into(), entry);
    bp.build()
}

fn dealer(mode: &StandardMode) -> Dealer<'_> {
    let opening = opening::predict(mode, 18, MAP_ID).unwrap();
    Dealer::new(mode, &opening).unwrap()
}

#[test]
fn snapshot_is_stable_and_rng_uses_native_rejection_sampling() {
    let mode = policy(
        r#"before = pool.cards()
    if not pool.remove("one") or pool.remove("one") or pool.contains("one"):
        fail("remove")
    if before != pool.cards() or not pool.add("one") or pool.add("one"):
        fail("snapshot")
    if [rng.index(1), rng.index(3), rng.index(100)] != [0, 2, 89]:
        fail("unexpected draws")"#,
        "cards[::-1]",
    );
    let mut d = dealer(&mode);
    d.stream = Stream::seeded(18);
    let members = d.members();
    assert_eq!(d.refresh(3, &Context::default()).unwrap(), members);
    assert_eq!(d.log, [(0, 3010), (1, 3010)]);
    assert_eq!(d.stream.draws(), 4);
}

#[test]
fn invalid_commands_and_eligibility_roll_back_stream_members_and_log() {
    let mutate = "rng.index(1)\n    pool.remove('one')";
    for (refresh, eligible) in [
        ("rng.index(0)", "cards"),
        ("rng.index(2147483648)", "cards"),
        ("pool.add('missing')", "cards"),
        (
            "pool.add('trooper.first')\n    pool.add('trooper.second')",
            "cards",
        ),
        ("players[0].has_unit('missing')", "cards"),
        (mutate, "['one']"),
        (mutate, "['missing']"),
        (mutate, "cards + cards"),
        (mutate, "[False]"),
        (mutate, "None"),
        (mutate, "[]"),
    ] {
        let mode = policy(refresh, eligible);
        let mut d = dealer(&mode);
        let before = (d.stream, d.members());
        assert!(
            d.ordinary(3, &Context::default()).is_err(),
            "{refresh} / {eligible}"
        );
        assert_eq!(before, (d.stream, d.members()));
        assert_eq!(d.log, [] as [(i32, i32); 0]);
        assert!(d.choose(3010).is_err());
        assert_eq!(d.log, [] as [(i32, i32); 0]);
        assert_eq!(before, (d.stream, d.members()));
    }
}
