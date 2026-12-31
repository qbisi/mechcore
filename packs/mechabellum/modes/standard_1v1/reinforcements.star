load("unit_cards.star", "ACTIVE_UNIT_CARDS", "RETIRED_UNIT_CARDS")

UNIT_DECLINE_SUPPLY = {
    2: 50,
    3: 100,
    4: 150,
    5: 150,
    6: 250,
    7: 350,
    8: 400,
    9: 500,
    10: 600,
    11: 700,
    12: 800,
    13: 900,
}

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

WEIGHTS = {
    2: [70, 30, 0, 0],
    3: [30, 40, 30, 0],
    4: [25, 25, 25, 25],
}

PREVENTED = [
    ("farseer.mass_produced", ["farseer"]),
    ("fire_badger_specialist", ["fire_badger"]),
    ("fortress.improved", ["fortress"]),
    ("fortress.mass_produced", ["fortress"]),
    ("melting_point.improved", ["melting_point"]),
    ("melting_point.mass_produced", ["melting_point"]),
    ("overlord.improved", ["overlord"]),
    ("overlord.mass_produced", ["overlord"]),
    ("phoenix.improved", ["phoenix"]),
    ("phoenix.mass_produced", ["phoenix"]),
    ("rhino.mass_produced", ["rhino"]),
    ("sabertooth.improved", ["sabertooth"]),
    ("sabertooth.mass_produced", ["sabertooth"]),
    ("sabertooth_specialist", ["sabertooth"]),
    ("sandworm.improved", ["sandworm"]),
    ("sandworm.mass_produced", ["sandworm"]),
    ("scorpion.improved", ["scorpion"]),
    ("scorpion.mass_produced", ["scorpion"]),
    ("sledgehammer.improved", ["sledgehammer"]),
    ("sledgehammer.mass_produced", ["sledgehammer"]),
    ("steel_ball.improved", ["steel_ball"]),
    ("tarantula.improved", ["tarantula"]),
    ("typhoon_specialist", ["typhoon"]),
    ("void_eye.improved", ["void_eye"]),
    ("war_factory.improved", ["war_factory"]),
    ("wasp.improved", ["wasp"]),
    ("wasp.mass_produced", ["wasp"]),
    ("wraith.improved", ["wraith"]),
    ("wraith.mass_produced", ["wraith"]),
]

def configure(mode):
    mode.reinforcements.set_counts(ordinary = 4, unit = 4)
    for (unit, squads, level, from_round, supply) in ACTIVE_UNIT_CARDS:
        mode.reinforcements.add_unit_card(unit, squads, level, from_round, supply)
    for (unit, squads, level, from_round, supply) in RETIRED_UNIT_CARDS:
        mode.reinforcements.add_unit_card(unit, squads, level, from_round, supply, retired = True)
    for (rnd, supply) in UNIT_DECLINE_SUPPLY.items():
        mode.reinforcements.set_unit_decline_supply(rnd, supply)
    for (slug, rounds) in UNIT_POOLS:
        mode.reinforcements.add_unit_pool(slug, rounds)
    for (rnd, row) in WEIGHTS.items():
        mode.reinforcements.set_weights(rnd, row)
    for (card, units) in PREVENTED:
        mode.reinforcements.add_prevented(card, units)
