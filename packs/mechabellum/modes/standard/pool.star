_SINGLE_USE = [
    "advanced_shield_device",
    "advanced_missile_device",
    "quick_teleport",
    "equipment_expansion",
    "mining_outpost",
    "advanced_power_system",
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
    "dominion_core",
]

_ABSENT = [
    "fortress.improved",
    "marksman.elite",
    "melting_point.improved",
    "rhino.elite",
    "wasp.improved",
    "wasp.elite",
    "mustang.elite",
    "steel_ball.improved",
    "steel_ball.elite",
    "overlord.improved",
    "stormcaller.elite",
    "sledgehammer.extended_range",
    "sledgehammer.improved",
    "sledgehammer.elite",
    "hacker.fortified",
    "hacker.elite",
    "arclight.elite",
    "phoenix.improved",
    "phoenix.elite",
    "war_factory.extended_range",
    "war_factory.improved",
    "wraith.improved",
    "scorpion.improved",
    "sabertooth.improved",
    "sandworm.improved",
    "tarantula.improved",
    "tarantula.elite",
    "farseer.mass_produced",
    "farseer.fortified",
    "raiden.assault",
    "hound.strike",
    "void_eye.improved",
]

# Inclusive bounds. Zero means no upper bound.
_WINDOWS = {
    "super_supply_enhancement": (0, 8),
    "mining_outpost": (0, 6),
    "supply_enhancement": (0, 5),
    "marksman.extended_range": (0, 4),
    "marksman.smart": (0, 4),
    "marksman.subsidized": (0, 5),
    "marksman.elite": (5, 0),
    "wasp.elite": (4, 0),
    "mustang.subsidized": (0, 5),
    "steel_ball.subsidized": (0, 5),
    "crawler.subsidized": (0, 5),
    "crawler.elite": (4, 0),
    "stormcaller.subsidized": (0, 5),
    "arclight.subsidized": (0, 5),
    "arclight.smart": (0, 4),
    "arclight.extended_range": (0, 4),
    "arclight.elite": (4, 0),
    "underground_threat": (3, 0),
    "rhino_assault": (3, 0),
    "wasp_swarm": (3, 0),
    "laser_sights": (3, 0),
    "heavy_armor": (3, 0),
    "improved_firepower_control_system": (3, 0),
}

def initialize(catalog):
    for card in _SINGLE_USE:
        catalog.override_repeatable(card, False)
    for card in _ABSENT:
        if not catalog.contains(card) or catalog.category(card) != "variant":
            fail("expected a unit variant", card)
    for card, (start, end) in _WINDOWS.items():
        if not catalog.contains(card) or start < 0 or end < 0 or (end and start > end):
            fail("invalid round window", card)

def _admitted(catalog, players, card):
    if catalog.category(card) != "variant":
        return True
    unit = catalog.owner(card)
    if card in _ABSENT:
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
        start, end = _WINDOWS.get(card, (0, 0))
        if round < start or (end and round > end):
            continue
        if block and catalog.category(card) == "tactic" and catalog.level(card) == 4:
            continue
        result.append(card)
    return result

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
