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

def configure(mode):
    mode.opening.set_default_scenario("training_base")
    mode.opening.set_scenario_defaults(
        slots = ["south", "north"],
        structure_groups = ["group_71"],
        centers = [(0, -160), (0, -160)],
        core_hp = [4500],
        max_round = 40,
    )
    mode.opening.add_scenario("forest_eye", map = "forest_eye")
    mode.opening.add_scenario("forest_eye_tournament", map = "forest_eye", max_round = 13)
    mode.opening.add_scenario("railway_town_day", map = "railway_town")
    mode.opening.add_scenario("railway_town_dusk", map = "railway_town")
    mode.opening.add_scenario("railway_town_night", map = "railway_town")
    mode.opening.add_scenario("training_base", map = "training_base")
    mode.opening.add_structure_group("group_71", [("defensive_wall", 140, 105)])
    for (u1, u2, delta) in STARTERS:
        mode.opening.add_starter(u1 + "-" + u2, [u1, u1, u1, u2, u2], core_hp_delta = delta)
    for spec in SPECIALISTS:
        mode.opening.add_specialist(spec)
