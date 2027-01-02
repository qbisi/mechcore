DEFAULT_SCENARIO = "training_base"

SCENARIO_DEFAULTS = {
    "structure_groups": ["group_71"],
    "centers": [[0, -160], [0, -160]],
    "core_hp": [4500],
    "max_round": 40,
}

SCENARIOS = [
    {"name": "forest_eye", "map": "forest_eye"},
    {"name": "railway_town", "map": "railway_town"},
    {"name": "training_base", "map": "training_base"},
]

STRUCTURE_GROUPS = {
    "group_71": [
        {"structure": "defensive_wall", "x": 140, "y": 105},
    ],
}

STARTERS = [
    ("arclight", "sabertooth", -300),
    ("arclight", "sledgehammer", -200),
    ("arclight", "steel_ball", 300),
    ("crawler", "fire_badger", -100),
    ("crawler", "mustang", 500),
    ("crawler", "sabertooth", -400),
    ("crawler", "sledgehammer", -300),
    ("crawler", "steel_ball", 200),
    ("crawler", "tarantula", -300),
    ("fang", "fire_badger", 100),
    ("fang", "sabertooth", 200),
    ("fang", "sledgehammer", 100),
    ("fang", "steel_ball", 700),
    ("fang", "tarantula", 100),
    ("hound", "mustang", 400),
    ("hound", "sabertooth", -300),
    ("hound", "sledgehammer", 100),
    ("hound", "steel_ball", 100),
    ("marksman", "fire_badger", 100),
    ("marksman", "sledgehammer", -200),
    ("marksman", "tarantula", 300),
    ("void_eye", "fire_badger", -100),
    ("void_eye", "mustang", 500),
    ("void_eye", "sledgehammer", 300),
    ("void_eye", "tarantula", -100),
    ("vortex", "fire_badger", 100),
    ("vortex", "mustang", 400),
    ("vortex", "sledgehammer", 500),
    ("vortex", "tarantula", 500),
]

SPECIALISTS = [
    "aerial_specialist",
    "basic_equipment_specialist",
    "cost_control_specialist",
    "elite_specialist",
    "fire_badger_specialist",
    "fortified_specialist",
    "giant_specialist",
    "marksman_specialist",
    "missile_specialist",
    "quick_supply_specialist",
    "rhino_specialist",
    "sabertooth_specialist",
    "speed_specialist",
    "supply_specialist",
    "training_specialist",
    "typhoon_specialist",
]

def configure(rules, index):
    scenario_names = {}
    for scenario in SCENARIOS:
        name = scenario["name"]
        if name in scenario_names:
            fail("duplicate scenario", name)
        if scenario["map"] not in rules["maps"]:
            fail("unknown scenario map", name, scenario["map"])
        slots = rules["maps"][scenario["map"]]["slots"]
        if sorted(slots.keys()) != ["blue","red"] or slots["blue"]["facing"] != "north" or slots["red"]["facing"] != "south":
            fail("invalid Standard slots", name)
        for slot in slots.values():
            if len([r for r in slot["regions"] if rules["maps"][scenario["map"]]["regions"][r]["type"]=="main"]) != 1:
                fail("expected one main region",name)
        scenario_names[name] = True
    if DEFAULT_SCENARIO not in scenario_names:
        fail("unknown default scenario", DEFAULT_SCENARIO)

    for group, placements in STRUCTURE_GROUPS.items():
        for entry in placements:
            kind = rules["structures"].get(entry["structure"], {}).get("kind")
            if kind != "fortification":
                fail("expected fortification in structure group", group, entry["structure"])
    for group in SCENARIO_DEFAULTS["structure_groups"]:
        if group not in STRUCTURE_GROUPS:
            fail("unknown default structure group", group)

    starters = []
    seen_starters = {}
    for (u1, u2, delta) in STARTERS:
        if u1 not in rules["units"] or u2 not in rules["units"]:
            fail("unknown starter unit", u1, u2)
        slug = u1 + "-" + u2
        if slug in seen_starters:
            fail("duplicate starter", slug)
        seen_starters[slug] = True
        starters.append({
            "name": slug,
            "units": [u1, u1, u1, u2, u2],
            "core_hp_delta": delta,
        })

    seen_specs = {}
    for name in SPECIALISTS:
        if name in seen_specs:
            fail("duplicate specialist", name)
        if index["perks"]["global"].get(name, {}).get("group") != "specialist":
            fail("not a specialist", name)
        seen_specs[name] = True

    return {
        "default_scenario": DEFAULT_SCENARIO,
        "scenario_defaults": SCENARIO_DEFAULTS,
        "scenarios": SCENARIOS,
        "structure_groups": STRUCTURE_GROUPS,
        "starters": starters,
        "specialists": SPECIALISTS,
    }
