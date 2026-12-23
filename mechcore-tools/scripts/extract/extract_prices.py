#!/usr/bin/env python3
"""Extract the prices a supply ledger needs (`economy.json` et al.).

    python3 scripts/extract/extract_prices.py [--build BUILD]

Everything is read through `scripts/build_data.py`, the build's typed export:

* `ConfigDataContainer`: `cardDatas` (a unit's purchase and unlock price, its
  member count and the technologies it may research), `mechExpDatas` (the
  supply and experience a level costs), the officers, the openings, the unit
  reinforcement cards, the blueprints, the energy tower skills and the maps.
* `TechnologyGroupData`: every technology's `supply`, the price of one.
* `CommanderSkillGroupData` and `EquipmentGroupData`: the commander skill and
  equipment cards a reinforcement can deal, their prices and, for a skill, its
  two cooldowns.
* `ContraptionGroupData`: what releasing each contraption costs.
* `Config`: the step a technology's price rises by per technology already
  researched, and the rates a surviving unit's score is cut by.

It writes `unit_techs`, `unit_prices`, `unit_experience`, `reactor_damage`,
`commander_skills`, `reinforce_items`, `unit_reinforcements`, `advance_teams`,
`officers` and `economy` into the active extract staging directory.
"""
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
import catalog_metadata  # noqa: E402

# `limitedScene` lists the modes an item can be offered in, and every card a
# ranked replay records carries this one.
STANDARD_SCENE = 1
# `ReinforceItemScope` of a card the reinforcement pool can deal. A blueprint's
# own skill and an opening's own officer carry other values, and no item
# carrying one was dealt in any recorded match.
DEALT_SCOPE = 1
# `ReinforceItemScope` of an officer a side can pick as its opening.
OPENING_SCOPE = 2
# The map `docs/spec/document/layout.md` treats as the 1v1 reference, whose research centre
# offers what every versus map offers.
STANDARD_MAP = 1001
OUT = catalog_metadata.extract_dir()
UNIT_TECHS = OUT / "unit_techs.json"
REINFORCE = OUT / "reinforce_items.json"
OFFICERS = OUT / "officers.json"
UNIT_REINFORCEMENTS = OUT / "unit_reinforcements.json"
ADVANCE_TEAMS = OUT / "advance_teams.json"
ECONOMY = OUT / "economy.json"
UNIT_PRICES = OUT / "unit_prices.json"
UNIT_EXPERIENCE = OUT / "unit_experience.json"
REACTOR_DAMAGE = OUT / "reactor_damage.json"
COMMANDER_SKILLS = OUT / "commander_skills.json"


def group_rows(name):
    """Every row of every list of a level0 group object, by id."""
    rows = {}
    for table in build_data.level0(name).values():
        if isinstance(table, list):
            for row in table:
                rows.setdefault(row["id"], row)
    return rows


def config_numbers(structure):
    """The match-wide supply numbers.

    `upgradeTechnologyCostIncreaseDelta` is `Config`'s. What declining an
    ordinary reinforcement pays is the standard map's `giveUpSupply`, which
    build 2.0 moved onto `MatchSetting` from `Config.noReinforcementSupply`.
    """
    config = build_data.level0("Config")
    if config["reinforceItemCount"] != 4:
        raise SystemExit(f"Config deals {config['reinforceItemCount']} offers a round, not four")
    standard = next(row for row in structure["matchSettings"] if row["id"] == STANDARD_MAP)
    return {
        "upgrade_technology_cost_increase_delta": config["upgradeTechnologyCostIncreaseDelta"],
        "reinforce_item_count": config["reinforceItemCount"],
        "no_reinforcement_supply": standard["giveUpSupply"],
    }


def contraption_prices():
    """What releasing each contraption costs, by `ContraptionData` id."""
    rows = group_rows("ContraptionGroupData")
    return {identifier: (rows[identifier].get("name"), rows[identifier]["supply"])
            for identifier in sorted(catalog_metadata.CONTRAPTION_SPECS)}


def reinforce_items(group):
    """Every card of a group object: a commander skill or an equipment a reinforcement can deal."""
    rows = {}
    for row in group_rows(group).values():
        if "scope" not in row or not 100_000 <= row["id"] < 100_000_000:
            continue
        rows[row["id"]] = {
            "id": row["id"], "name": row.get("name"), "supply": row["supply"], "scope": row["scope"],
            "level": row["level"], "scenes": row.get("limitedScene") or [],
            # What wearing an equipment adds to its side's income each round,
            # and takes off the price of upgrading its formation.
            "round_supply": row.get("roundSupply", 0),
            "upgrade_supply": row.get("upgradeSupplyChangeValue", 0),
        }
    return rows


def commander_skill_cooldowns():
    """Every commander skill's two cooldowns, in rounds.

    `initialCoolDown` is where a slot starts when the skill joins the panel,
    and `releaseInterval` is where it goes once the skill is spent.
    """
    return {
        row["id"]: {"id": row["id"], "name": row.get("name"),
                    "initial_cooldown": row["initialCoolDown"], "cooldown": row["releaseInterval"]}
        for row in group_rows("CommanderSkillGroupData").values()
        if 100_000 <= row["id"] < 100_000_000 and build_data.in_standard(row)
    }


def named_entry(row, **fields):
    entry = {"id": row["id"]}
    if row.get("name"):
        entry["name"] = row["name"]
    entry.update(fields)
    return entry


def write_commander_skills(structure):
    standard = standard_commander_skills(structure)
    rows = {identifier: row for identifier, row in commander_skill_cooldowns().items()
            if identifier in standard}
    catalog_metadata.write_staging(COMMANDER_SKILLS, {
        "schema": "mechcore.commander_skills",
        "skills": [
            named_entry(row, initial_cooldown=row["initial_cooldown"], cooldown=row["cooldown"])
            for row in sorted(rows.values(), key=lambda row: row["id"])
        ],
    })
    print(f"commander skills: {len(rows)}")


def technology_prices(identifiers):
    rows = group_rows("TechnologyGroupData")
    return {identifier: rows[identifier]["supply"] for identifier in identifiers if identifier in rows}


def unit_names():
    """The public type name of each deployable unit ID, from catalog_metadata."""
    return {uid: name for uid, (name, _) in catalog_metadata.UNIT_SPECS.items()}


GRANTS = (
    ("commander_skills", "commanderSkillIds"),
    ("equipment", "equipmentIds"),
)

MODIFIERS = (
    ("unit_supply", "supplyChangeValue"),
    ("shop_unit_level", "shopUnitLevel"),
    ("shop_buy_count", "shopBuyCount"),
    ("unlock_supply", "unlockSupplyChangeValue"),
    ("technology_supply", "technologySupply"),
    ("upgrade_supply", "upgradeSupplyChangeValue"),
    ("round_supply", "roundSupply"),
    ("first_round_supply", "firstRoundSupply"),
    ("granted_supply", "addSupply"),
    ("equipment_slots", "equipmentCountChangeValue"),
)


# The multiplier of each level's experience over the first level's, in
# `docs/rules/unit_experience.md`. They are fitted rather than read: each is a
# value every standard row admits once rounded half up.
EXPERIENCE_FACTORS = ("1", "2.25321", "3.5618", "4.49028", "5.21046", "5.79888",
                      "6.29639", "6.72735")


def write_unit_experience(names, levels):
    """Writes each unit's experience per level, and checks the formula on it.

    The table is read verbatim. The formula is only checked, so a row that
    breaks it is still written as the build has it, and named here.
    """
    config = build_data.level0("Config")
    assist_rate = config["assistKillExpRate"]["m_rawValue"]
    assist_range = config["assistExpRange"]
    from decimal import Decimal, ROUND_HALF_UP

    factors = [Decimal(factor) for factor in EXPERIENCE_FACTORS]
    breaking = []
    units = []
    for unit_id in sorted(names):
        row = levels.get(unit_id)
        if row is None:
            continue
        table = [row[f"upgradeLv{level}"] for level in range(2, 10)]
        predicted = [int((table[0] * factor).quantize(Decimal(1), ROUND_HALF_UP))
                     for factor in factors]
        if predicted != table:
            breaking.append(names[unit_id])
        units.append({
            "type": names[unit_id],
            "unit_id": unit_id,
            "upgrade_exp": table,
            "loot_exp": [row[f"lootExpLv{level}"] for level in range(1, 10)],
        })
    catalog_metadata.write_staging(UNIT_EXPERIENCE, {
        "schema": "mechcore.unit_experience",
        "assist_kill_exp_rate": assist_rate,
        "assist_exp_range": assist_range,
        "units": units,
    })
    print(f"units whose experience breaks the formula: {breaking}")


def write_reactor_damage(names, levels):
    """Writes every unit's score per level, and the rates that cut it.

    Every row of `mechExpDatas` is written, named or not: a fight can hold a
    unit no shop sells, such as one a skill summons, and its score counts as
    any other's.
    """
    config = build_data.level0("Config")
    units = []
    for unit_id in sorted(levels):
        row = levels[unit_id]
        entry = {}
        if unit_id in names:
            entry["type"] = names[unit_id]
        entry["unit_id"] = unit_id
        entry["score"] = [row[f"scoreLv{level}"] for level in range(1, 10)]
        units.append(entry)
    catalog_metadata.write_staging(REACTOR_DAMAGE, {
        "schema": "mechcore.reactor_damage",
        "support_unit_score_rate": config["supportUnitScoreRate"]["m_rawValue"],
        "rebirth_unit_score_rate": config["rebirthUnitScoreRate"]["m_rawValue"],
        "team_changed_unit_score_rate": config["teamChangedUnitScoreRate"]["m_rawValue"],
        "units": units,
    })


def write_unit_reinforcements(structure, by_level):
    """The cards that hand a side units, and what they hand it.

    `unitID` names one unit per squad, and no card in this build mixes two, so
    a row states the unit, how many squads of it, and the level they arrive at.
    """
    cards = []
    for row in sorted(structure["unitReinforceDatas"], key=lambda row: row["id"]):
        scenes = row.get("limitedScene") or []
        if scenes and STANDARD_SCENE not in scenes:
            continue
        squads = row["unitID"]
        if len(set(squads)) != 1:
            raise SystemExit(f"card {row['id']} hands out more than one kind of unit")
        supply = row.get("supply", 0)
        cards.append(named_entry(
            row,
            supply=by_level.get(row.get("level"), 0) if supply < 0 else supply,
            unit=squads[0],
            squads=len(squads),
            level=row["extraUnitLevel"],
            from_round=row["activeRound"],
        ))
    catalog_metadata.write_staging(UNIT_REINFORCEMENTS, {
        "schema": "mechcore.unit_reinforcements",
        "cards": cards,
    })
    print(f"unit reinforcement cards: {len(cards)}")


def in_standard_scene(row):
    """A row no `limitedScene` keeps out of a standard match."""
    scenes = row.get("limitedScene") or []
    return not scenes or STANDARD_SCENE in scenes


def standard_blueprints(structure):
    """The blueprints a standard match can reach, by ID.

    The reference map's research centre offers each row that needs no
    research, and a chain's second level is reached by activating its first.
    """
    catalogue = {row["id"]: row for row in structure["blueprints"]}
    standard = next(row["blueprints"] for row in structure["matchSettings"]
                    if row["id"] == STANDARD_MAP)
    offered = {identifier for identifier in standard
               if not catalogue[identifier].get("researchTime")}
    offered |= {catalogue[identifier]["nextID"] for identifier in list(offered)
                if catalogue[identifier].get("nextID")}
    return sorted((catalogue[identifier] for identifier in offered), key=lambda row: row["id"])


def standard_officers(structure):
    """The officers a side of a standard 1v1 can hold.

    A card the reinforcement pool deals, an opening's specialist, the officer a
    chain blueprint produces, and the supply a unit round pays for a declined
    offer. No other officer reaches a standard side, so no table carries one.
    """
    held = {row["id"] for row in structure["officerDatas"]
            if in_standard_scene(row) and row.get("scope") in (DEALT_SCOPE, OPENING_SCOPE)}
    held |= {row.get("mapID", 0) for row in standard_blueprints(structure)
             if row.get("bpType") == 1}
    held |= {supply for row in structure["unitReinforceRoundPool"] if in_standard_scene(row)
             for supply in row["supplyReinforceID"]}
    return held


def standard_commander_skills(structure):
    """The commander skills a side of a standard 1v1 can hold.

    A card the reinforcement pool deals, the skill a blueprint on the
    reference map puts on the panel, and one a standard officer hands out.
    No other skill reaches a standard side, so no table carries one.
    """
    held = {row["id"] for row in reinforce_items("CommanderSkillGroupData").values()
            if (not row["scenes"] or STANDARD_SCENE in row["scenes"])
            and row["scope"] == DEALT_SCOPE}
    held |= {row.get("mapID", 0) for row in standard_blueprints(structure)
             if row.get("bpType") != 1}
    officers = standard_officers(structure)
    held |= {skill for row in structure["officerDatas"] if row["id"] in officers
             for skill in row.get("commanderSkillIds") or []}
    return held


def standard_equipment(structure):
    """Equipment a standard 1v1 can deal or one of its officers can grant."""
    held = {row["id"] for row in group_rows("EquipmentGroupData").values()
            if in_standard_scene(row) and row.get("scope") == DEALT_SCOPE
            and not row.get("isTestData")}
    officers = standard_officers(structure)
    held |= {equipment for row in structure["officerDatas"] if row["id"] in officers
             for equipment in row.get("equipmentIds") or []}
    return held


def write_advance_teams(structure):
    """What a side can pick in round 0, and what picking it does.

    Two kinds share the choice: a team of units, and a specialist officer. Both
    move the reactor core, which is the price of the stronger openings.
    """
    entries = []
    teams = specialists = 0
    for row in sorted(structure["advanceTeamDatas"], key=lambda row: row["id"]):
        scenes = row.get("limitedScene") or []
        if scenes and STANDARD_SCENE not in scenes:
            continue
        teams += 1
        extra = {"reactor_core": row["reactorCore"]} if row.get("reactorCore") else {}
        entries.append(named_entry(row, kind="units", units=list(row["units"]), **extra))
    for row in sorted(structure["officerDatas"], key=lambda row: row["id"]):
        if row.get("scope") != OPENING_SCOPE:
            continue
        scenes = row.get("limitedScene") or []
        if scenes and STANDARD_SCENE not in scenes:
            continue
        specialists += 1
        extra = {"reactor_core": row["reactorCore"]} if row.get("reactorCore") else {}
        entries.append(named_entry(row, kind="officer", **extra))
    catalog_metadata.write_staging(ADVANCE_TEAMS, {
        "schema": "mechcore.advance_teams",
        "teams": entries,
    })
    print(f"openings: {teams} teams and {specialists} specialists")


def write_officers(structure):
    """The officers that change what a side pays or earns."""
    officers = []
    standard = standard_officers(structure)
    for row in sorted(structure["officerDatas"], key=lambda row: row["id"]):
        if row["id"] not in standard:
            continue
        # A bounty the fight pays for a giant would make supply depend on the
        # fight, and `docs/spec/document/match.md` predicts it without one.
        assert not row.get("destroyHugeMechSupply"), row["id"]
        present = [(name, row[field]) for name, field in MODIFIERS if row.get(field)]
        granted = [(name, row[field]) for name, field in GRANTS if row.get(field)]
        opening = row.get("extraUnitLevel") and row.get("unitID")
        if not present and not granted and not opening:
            continue
        entry = {"id": row["id"], "name": row.get("name") or ""}
        for name, value in present:
            entry[name] = value
        for name, value in granted:
            entry[name] = list(value)
        # `randomEquipment` hands out one of the items per round, drawn from
        # the side's own stream, rather than all of them. No standard officer
        # draws its commander skill or its squad.
        assert not row.get("randomCommanderSkill") and not row.get("randomExtraUnit"), row["id"]
        if row.get("randomEquipment"):
            entry["random_equipment"] = True
        # An officer that hands something out names the round it does so, and
        # the round is absolute rather than counted from its arrival. Marksman
        # Specialist reads "Get 1 Rank 3 Marksman squad(s) for free on round
        # 2" and carries `activeRound: 2`, while Rhino Specialist waits until 4. Only an
        # officer with something to hand out states one.
        if (granted or opening) and row.get("activeRound"):
            entry["active_round"] = row["activeRound"]
        if opening:
            # `unitUnlockRound` is a second round, when the unit joins the shop.
            # Every specialist in this build unlocks in round 1 and hands its
            # squad out later.
            entry["opening_unit"] = {
                "unit": row["unitID"][0],
                "level": row["extraUnitLevel"],
                "unlock_round": row.get("unitUnlockRound", 0),
            }
        scope = row.get("unitID") or []
        if scope and any(name in ("unit_supply", "unlock_supply", "upgrade_supply",
                                  "shop_unit_level", "technology_supply")
                         for name, _ in present):
            entry["units"] = list(scope)
        officers.append(entry)
    catalog_metadata.write_staging(OFFICERS, {
        "schema": "mechcore.officers",
        "officers": officers,
    })
    print(f"officers that change a price or an income: {len(officers)}")


def write_economy(structure, contraptions, config):
    """What the towers, the blueprints and the energy tower charge."""
    blueprints = []
    for row in standard_blueprints(structure):
        grants = "grants_officer" if row.get("bpType") == 1 else "grants_skill"
        blueprints.append(named_entry(row, supply=row.get("supply", 0), **{grants: row.get("mapID", 0)}))
    tower_strengthen = [
        {"level": row["level"], "supply": row.get("supply", 0)}
        for row in sorted(structure["towerStrengthenDatas"], key=lambda row: row["level"])
        if build_data.in_standard(row)
    ]
    energy_tower_skills = []
    for row in sorted(structure["energyTowerSkillDatas"], key=lambda row: row["id"]):
        level = row.get("shopUnitLevelChangeValue", 0)
        extra = {"shop_unit_level": level} if level else {}
        energy_tower_skills.append(named_entry(
            row,
            supply=row.get("supply", 0),
            granted=row.get("supplyChangeValue", 0),
            **extra,
            owed=-row.get("nextRoundSupplyChangeValue", 0),
        ))
    contraption_rows = []
    for identifier, (name, supply) in sorted(contraptions.items()):
        type_name, _ = catalog_metadata.CONTRAPTION_SPECS[identifier]
        contraption_rows.append({"type": type_name, "id": identifier, "name": name, "supply": supply})
    constructions = []
    seen = set()
    for row in sorted(structure["constructionDatas"], key=lambda row: row["id"]):
        spec = catalog_metadata.CONSTRUCTION_SPECS.get(row["id"])
        if spec is None or spec[0] in seen:
            continue
        name = spec[0]
        seen.add(name)
        constructions.append({"type": name, "id": row["id"], "recovers": row.get("sellSupply", 0)})
    standard_supply = next(row for row in structure["matchSettings"]
                           if row["id"] == STANDARD_MAP)
    versus = [row for row in structure["matchSettings"]
              if 1000 <= row["id"] < 3000 and row["id"] not in (1051, 2051)
              and row["serverSubType"] not in build_data.EXPEDITION_SCENES]
    fields = ("firstRoundSupply", "roundSupplyIncreaseValue", "maxRoundSupply")
    for row in versus:
        if any(row[field] != standard_supply[field] for field in fields):
            raise SystemExit(f"map {row['id']} pays out differently: {row.get('name')}")
    catalog_metadata.write_staging(ECONOMY, {
        "schema": "mechcore.economy",
        "blueprints": blueprints,
        "tower_strengthen": tower_strengthen,
        "energy_tower_skills": energy_tower_skills,
        "technology_repeat_step": config["upgrade_technology_cost_increase_delta"],
        "reinforce_decline": config["no_reinforcement_supply"],
        "contraptions": contraption_rows,
        "constructions": constructions,
        "round_supply": {
            "first": standard_supply["firstRoundSupply"],
            "increase": standard_supply["roundSupplyIncreaseValue"],
            "max": standard_supply["maxRoundSupply"],
        },
        "reinforce_levels": [
            {"level": row["level"], "supply": row.get("price", 0)}
            for row in sorted(structure["reinforceItemPrices"], key=lambda row: row["level"])
        ],
    })


def main():
    build_data.arguments(__doc__)
    structure = build_data.container()
    cards = {row["id"]: row for row in structure["cardDatas"]}
    levels = {row["id"]: row for row in structure["mechExpDatas"]}
    names = unit_names()

    wanted = sorted({tech for unit in names if unit in cards for tech in cards[unit]["technologies"]})
    prices = technology_prices(wanted)
    missing = [tech for tech in wanted if tech not in prices]
    print(f"technologies the named units may research: {len(wanted)}, priced: {len(prices)}")
    if missing:
        raise SystemExit(f"technologies with no row: {missing}")

    techs, economy = [], []
    for unit_id in sorted(names):
        card = cards.get(unit_id)
        if card is None:
            continue
        techs.append({
            "type": names[unit_id],
            "unit_id": unit_id,
            "technologies": [{"id": tech, "supply": prices[tech]} for tech in sorted(card["technologies"])],
        })
        price_entry = {
            "type": names[unit_id],
            "unit_id": unit_id,
            "supply": card["baseMoney"],
            "members": card["mechCount"],
        }
        if card["unlockPrice"]:
            price_entry["unlock_supply"] = card["unlockPrice"]
        # `CardData.canAddEquipment`, which `CardElement.CanAddEquipment` reads
        # before any slot: a card that clears it wears nothing.
        if not card["canAddEquipment"]:
            price_entry["wears_equipment"] = False
        price_entry["upgrade_supply"] = levels[unit_id]["upgradeSupplyLv2"]
        economy.append(price_entry)

    # A card with no price of its own is sold at its level's price.
    by_level = {row["level"]: row.get("price", 0)
                for row in structure["reinforceItemPrices"]}
    items = reinforce_items("CommanderSkillGroupData")
    equipment = reinforce_items("EquipmentGroupData")
    equipment_ids = set(equipment)
    items.update(equipment)
    for row in items.values():
        if row["supply"] < 0:
            row["supply"] = by_level.get(row["level"], 0)
    # An empty `limitedScene` restricts nothing, which is how Field Recovery
    # and its weaker twin are listed. `scope` says whether the reinforcement
    # pool can offer the card at all: a skill a blueprint researches, or an
    # officer that belongs to an opening, carries another value and is never
    # dealt.
    offered = {row["id"]: row for row in items.values()
               if (not row["scenes"] or STANDARD_SCENE in row["scenes"])
               and row["scope"] == DEALT_SCOPE}
    print(f"cards in the two groups: {len(items)}, offered in standard play: {len(offered)}")
    for identifier in offered:
        offered[identifier]["kind"] = (
            "equipment" if identifier in equipment_ids else "commander_skill"
        )
    for row in structure["officerDatas"]:
        scenes = row.get("limitedScene") or []
        if scenes and STANDARD_SCENE not in scenes:
            continue
        if row.get("scope") != DEALT_SCOPE:
            continue
        supply = row.get("supply", 0)
        offered.setdefault(row["id"], {
            "id": row["id"],
            "name": row.get("name"),
            "supply": by_level.get(row.get("level"), 0) if supply < 0 else supply,
            "kind": "officer",
        })
    reinforce_rows = []
    for row in sorted(offered.values(), key=lambda row: row["id"]):
        # An equipment may change an amount rather than a stat: what it adds to
        # a side's income each round, or takes off its formation's upgrades.
        extra = {
            name: row[name]
            for name in ("round_supply", "upgrade_supply")
            if row.get(name)
        }
        reinforce_rows.append(named_entry(row, kind=row["kind"], supply=row["supply"], **extra))
    OUT.mkdir(parents=True, exist_ok=True)
    catalog_metadata.write_staging(REINFORCE, {
        "schema": "mechcore.reinforce_items",
        "items": reinforce_rows,
    })
    print(f"cards a standard match can offer: {len(offered)}")

    write_commander_skills(structure)
    write_unit_reinforcements(structure, by_level)
    write_advance_teams(structure)
    write_officers(structure)
    write_economy(structure, contraption_prices(), config_numbers(structure))

    catalog_metadata.write_staging(UNIT_TECHS, {"schema": "mechcore.unit_techs", "units": techs})
    catalog_metadata.write_staging(UNIT_PRICES, {"schema": "mechcore.unit_prices", "units": economy})
    sold = {row["id"] for row in structure["cardDatas"]}
    # Spawned-only units (spider_mine, larva) come from catalog_metadata.
    made = dict(catalog_metadata.SPAWNED_UNIT_NAMES)
    write_unit_experience({unit: name for unit, name in {**names, **made}.items() if unit in sold},
                          levels)
    write_reactor_damage(names, levels)
    for path in (UNIT_TECHS, UNIT_PRICES, UNIT_EXPERIENCE, REACTOR_DAMAGE, COMMANDER_SKILLS,
                 REINFORCE, UNIT_REINFORCEMENTS, ADVANCE_TEAMS, OFFICERS, ECONOMY):
        print(f"wrote {path}")


if __name__ == "__main__":
    main()
