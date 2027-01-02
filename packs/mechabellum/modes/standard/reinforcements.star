load("unit_cards.star", "ACTIVE_UNIT_CARDS", "RETIRED_UNIT_CARDS")

COUNTS = {
    "ordinary": 4,
    "unit": 4,
}

# Ordered [round, refund_supply] pairs.
UNIT_DECLINE_SUPPLY = [
    [2, 50],
    [3, 100],
    [4, 150],
    [5, 150],
    [6, 250],
    [7, 350],
    [8, 400],
    [9, 500],
    [10, 600],
    [11, 700],
    [12, 800],
    [13, 900],
]

UNIT_POOLS = [
    ("pool_1", [2, 5, 8, 11]),
    ("pool_2", [2, 5, 8, 12]),
    ("pool_3", [2, 5, 8, 13]),
    ("pool_4", [2, 5, 9, 11]),
    ("pool_5", [2, 5, 9, 12]),
    ("pool_6", [2, 5, 9, 13]),
    ("pool_7", [2, 5, 10, 12]),
    ("pool_8", [2, 5, 10, 13]),
    ("pool_9", [2, 6, 8, 11]),
    ("pool_10", [2, 6, 8, 12]),
    ("pool_11", [2, 6, 8, 13]),
    ("pool_12", [2, 6, 9, 11]),
    ("pool_13", [2, 6, 9, 12]),
    ("pool_14", [2, 6, 9, 13]),
    ("pool_15", [2, 6, 10, 12]),
    ("pool_16", [2, 6, 10, 13]),
    ("pool_17", [2, 7, 9, 11]),
    ("pool_18", [2, 7, 9, 12]),
    ("pool_19", [2, 7, 9, 13]),
    ("pool_20", [2, 7, 10, 12]),
    ("pool_21", [2, 7, 10, 13]),
    ("pool_22", [3, 5, 8, 11]),
    ("pool_23", [3, 5, 8, 12]),
    ("pool_24", [3, 5, 8, 13]),
    ("pool_25", [3, 5, 9, 11]),
    ("pool_26", [3, 5, 9, 12]),
    ("pool_27", [3, 5, 9, 13]),
    ("pool_28", [3, 5, 10, 12]),
    ("pool_29", [3, 5, 10, 13]),
    ("pool_30", [3, 6, 8, 11]),
    ("pool_31", [3, 6, 8, 12]),
    ("pool_32", [3, 6, 8, 13]),
    ("pool_33", [3, 6, 9, 11]),
    ("pool_34", [3, 6, 9, 12]),
    ("pool_35", [3, 6, 9, 13]),
    ("pool_36", [3, 6, 10, 12]),
    ("pool_37", [3, 6, 10, 13]),
    ("pool_38", [3, 7, 9, 11]),
    ("pool_39", [3, 7, 9, 12]),
    ("pool_40", [3, 7, 9, 13]),
    ("pool_41", [3, 7, 10, 12]),
    ("pool_42", [3, 7, 10, 13]),
    ("pool_43", [4, 6, 8, 11]),
    ("pool_44", [4, 6, 8, 12]),
    ("pool_45", [4, 6, 8, 13]),
    ("pool_46", [4, 6, 9, 11]),
    ("pool_47", [4, 6, 9, 12]),
    ("pool_48", [4, 6, 9, 13]),
    ("pool_49", [4, 6, 10, 12]),
    ("pool_50", [4, 6, 10, 13]),
    ("pool_51", [4, 7, 9, 11]),
    ("pool_52", [4, 7, 9, 12]),
    ("pool_53", [4, 7, 9, 13]),
    ("pool_54", [4, 7, 10, 12]),
    ("pool_55", [4, 7, 10, 13]),
]

# Ordered [from_round, tier_weights] pairs.
WEIGHTS = [
    [2, [70, 30, 0, 0]],
    [3, [30, 40, 30, 0]],
    [4, [25, 25, 25, 25]],
]

PREVENTED = [
    [{"type": "perk", "scope": "farseer", "name": "mass_produced"}, ["farseer"]],
    [{"type": "perk", "name": "fire_badger_specialist"}, ["fire_badger"]],
    [{"type": "perk", "scope": "fortress", "name": "improved"}, ["fortress"]],
    [{"type": "perk", "scope": "fortress", "name": "mass_produced"}, ["fortress"]],
    [{"type": "perk", "scope": "melting_point", "name": "improved"}, ["melting_point"]],
    [{"type": "perk", "scope": "melting_point", "name": "mass_produced"}, ["melting_point"]],
    [{"type": "perk", "scope": "overlord", "name": "improved"}, ["overlord"]],
    [{"type": "perk", "scope": "overlord", "name": "mass_produced"}, ["overlord"]],
    [{"type": "perk", "scope": "phoenix", "name": "improved"}, ["phoenix"]],
    [{"type": "perk", "scope": "phoenix", "name": "mass_produced"}, ["phoenix"]],
    [{"type": "perk", "scope": "rhino", "name": "mass_produced"}, ["rhino"]],
    [{"type": "perk", "scope": "sabertooth", "name": "improved"}, ["sabertooth"]],
    [{"type": "perk", "scope": "sabertooth", "name": "mass_produced"}, ["sabertooth"]],
    [{"type": "perk", "name": "sabertooth_specialist"}, ["sabertooth"]],
    [{"type": "perk", "scope": "sandworm", "name": "improved"}, ["sandworm"]],
    [{"type": "perk", "scope": "sandworm", "name": "mass_produced"}, ["sandworm"]],
    [{"type": "perk", "scope": "scorpion", "name": "improved"}, ["scorpion"]],
    [{"type": "perk", "scope": "scorpion", "name": "mass_produced"}, ["scorpion"]],
    [{"type": "perk", "scope": "sledgehammer", "name": "improved"}, ["sledgehammer"]],
    [{"type": "perk", "scope": "sledgehammer", "name": "mass_produced"}, ["sledgehammer"]],
    [{"type": "perk", "scope": "steel_ball", "name": "improved"}, ["steel_ball"]],
    [{"type": "perk", "scope": "tarantula", "name": "improved"}, ["tarantula"]],
    [{"type": "perk", "name": "typhoon_specialist"}, ["typhoon"]],
    [{"type": "perk", "scope": "void_eye", "name": "improved"}, ["void_eye"]],
    [{"type": "perk", "scope": "war_factory", "name": "improved"}, ["war_factory"]],
    [{"type": "perk", "scope": "wasp", "name": "improved"}, ["wasp"]],
    [{"type": "perk", "scope": "wasp", "name": "mass_produced"}, ["wasp"]],
    [{"type": "perk", "scope": "wraith", "name": "improved"}, ["wraith"]],
    [{"type": "perk", "scope": "wraith", "name": "mass_produced"}, ["wraith"]],
]

def _check_unit_cards(rules, cards):
    for (unit, squads, level, from_round, supply) in cards:
        if unit not in rules["units"]:
            fail("unknown unit card target", unit)
        max_level = rules["units"][unit].get("max_level", 9)
        if squads < 1 or level < 1 or level > max_level or from_round < 2 or supply < 0:
            fail("invalid unit card", unit, squads, level, from_round, supply)

def configure(rules, index):
    _check_unit_cards(rules, ACTIVE_UNIT_CARDS)
    _check_unit_cards(rules, RETIRED_UNIT_CARDS)
    return {
        "counts": COUNTS,
        "active": ACTIVE_UNIT_CARDS,
        "retired": RETIRED_UNIT_CARDS,
        "unit_pools": UNIT_POOLS,
        "weights": WEIGHTS,
        "refunds": UNIT_DECLINE_SUPPLY,
        "prevented": PREVENTED,
    }
