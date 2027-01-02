SINGLE_USE = {
    "perks": {
        "global": [
            "advanced_shield_device",
            "advanced_missile_device",
            "quick_teleport",
            "equipment_expansion",
            "mining_outpost",
            "advanced_power_system",
        ],
    },
    "equipments": [
        "dominion_core",
    ],
    "tactics": [
        "incendiary_bomb",
        "electromagnetic_impact",
        "electromagnetic_blast",
        "orbital_bombardment",
        "nuke",
        "lightning_storm",
        "ion_blast",
        "orbital_javelin",
        "acid_blast",
        "redeployment",
    ],
}

ABSENT = {
    "perks": {
        "fortress": ["improved"],
        "marksman": ["elite"],
        "melting_point": ["improved"],
        "rhino": ["elite"],
        "wasp": ["improved", "elite"],
        "mustang": ["elite"],
        "steel_ball": ["improved", "elite"],
        "overlord": ["improved"],
        "stormcaller": ["elite"],
        "sledgehammer": ["extended_range", "improved", "elite"],
        "hacker": ["fortified", "elite"],
        "arclight": ["elite"],
        "phoenix": ["improved", "elite"],
        "war_factory": ["extended_range", "improved"],
        "wraith": ["improved"],
        "scorpion": ["improved"],
        "sabertooth": ["improved"],
        "sandworm": ["improved"],
        "tarantula": ["improved", "elite"],
        "farseer": ["mass_produced", "fortified"],
        "raiden": ["assault"],
        "hound": ["strike"],
        "void_eye": ["improved"],
    },
}

# Inclusive bounds: [card_ref, start_round, end_round]. Zero means unbounded.
WINDOWS = [
    [{"type": "perk", "name": "super_supply_enhancement"}, 0, 8],
    [{"type": "perk", "name": "mining_outpost"}, 0, 6],
    [{"type": "perk", "name": "supply_enhancement"}, 0, 5],
    [{"type": "perk", "scope": "marksman", "name": "extended_range"}, 0, 4],
    [{"type": "perk", "scope": "marksman", "name": "smart"}, 0, 4],
    [{"type": "perk", "scope": "marksman", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "marksman", "name": "elite"}, 5, 0],
    [{"type": "perk", "scope": "wasp", "name": "elite"}, 4, 0],
    [{"type": "perk", "scope": "mustang", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "steel_ball", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "crawler", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "crawler", "name": "elite"}, 4, 0],
    [{"type": "perk", "scope": "stormcaller", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "arclight", "name": "subsidized"}, 0, 5],
    [{"type": "perk", "scope": "arclight", "name": "smart"}, 0, 4],
    [{"type": "perk", "scope": "arclight", "name": "extended_range"}, 0, 4],
    [{"type": "perk", "scope": "arclight", "name": "elite"}, 4, 0],
    [{"type": "commander_skill", "name": "underground_threat"}, 3, 0],
    [{"type": "commander_skill", "name": "rhino_assault"}, 3, 0],
    [{"type": "commander_skill", "name": "wasp_swarm"}, 3, 0],
    [{"type": "equipment", "name": "laser_sights"}, 3, 0],
    [{"type": "equipment", "name": "heavy_armor"}, 3, 0],
    [{"type": "equipment", "name": "improved_firepower_control_system"}, 3, 0],
]

def configure(rules, index):
    return {
        "single_use": SINGLE_USE,
        "absent": ABSENT,
        "windows": WINDOWS,
    }

# Reference dynamic pool callbacks preserved from the baseline for Slice C migration.
_WINDOW_LOOKUP = {
    (ref["type"], ref.get("scope", "global"), ref["name"]): (start, end)
    for ref, start, end in WINDOWS
}

def _admitted(catalog, players, card):
    if catalog.category(card) != "variant":
        return True
    unit = catalog.owner(card)
    if card.name in ABSENT["perks"].get(unit, []):
        return not any([p.has_unit(unit) for p in players])
    # Each player's share must independently stay at or below 15%.
    return all([100 * p.investment(unit) <= 15 * p.total_investment() for p in players])

def refresh(catalog, pool, players, rng, round):
    for card in pool.cards():
        if _admitted(catalog, players, card):
            continue
        pool.remove(card)
        candidates = [c for c in catalog.group(card) if _admitted(catalog, players, c)]
        if candidates:
            pool.add(candidates[rng.index(len(candidates))])

def eligible_cards(catalog, cards, round, previous):
    block = ("tactic", 4) in previous
    result = []
    for card in cards:
        start, end = _WINDOW_LOOKUP.get((card.type, card.scope, card.name), (0, 0))
        if round < start or (end and round > end):
            continue
        if block and catalog.category(card) == "tactic" and catalog.level(card) == 4:
            continue
        result.append(card)
    return result

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
