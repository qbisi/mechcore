# Standard interpretation of the mode-independent rule catalog.
_GROUPS = {
    "technology": ["technology"],
    "variant": ["variant"],
    "specialist": ["specialist"],
    "officer": ["officer"],
    "blueprint": ["blueprint"],
    "tower_upgrade": ["tower_upgrade"],
    "tower_skill": ["tower_skill"],
}

_NUMERIC = ["unit_supply", "upgrade_supply", "technology_supply", "unlock_supply",
            "core_hp_delta", "first_round_supply", "round_supply", "shop_buy_count",
            "shop_unit_level", "equipment_slots", "granted", "owed"]

def _grant(rules, grant):
    if type(grant) != "dict":
        fail("expected a grant mapping", grant)
    if ("round" in grant) == ("on" in grant):
        fail("expected one grant timing", grant)
    if "round" in grant:
        if type(grant["round"]) != "int" or grant["round"] < 1:
            fail("invalid grant round", grant)
    elif grant["on"] not in ["acquire", "round_start"]:
        fail("invalid grant timing", grant)
    payload = [k for k in grant if k in ["equipment", "random_equipment", "unit", "unlock", "tactic"]]
    if len(payload) != 1:
        fail("expected one grant payload", grant)
    kind = payload[0]
    for key in grant:
        if key in [kind, "on", "round"]:
            continue
        if (key, kind) not in [("count", "equipment"), ("level", "unit")] or type(grant[key]) != "int" or grant[key] < 1:
            fail("invalid grant field", key, grant)
    items = grant[kind] if kind == "random_equipment" else [grant[kind]]
    if type(items) != "list" or not items:
        fail("expected nonempty grant list", grant)
    table = rules["equipments"] if kind in ["equipment", "random_equipment"] else rules["tactics"] if kind == "tactic" else rules["units"]
    for item in items:
        if type(item) != "string" or item not in table:
            fail("unknown grant target", kind, item)
        if kind == "unit" and grant.get("level", 1) > table[item].get("max_level", 9):
            fail("invalid grant level", grant)

def _data(rules, group, data):
    for key, value in data.items():
        if key in _NUMERIC:
            if type(value) != "int":
                fail("expected integer", key, value)
        elif key == "units":
            if type(value) != "list" or not value or not all([u in rules["units"] for u in value]):
                fail("invalid unit restriction", value)
        elif key == "grants":
            if group not in ["officer", "specialist", "blueprint"] or type(value) != "list":
                fail("invalid grants", group)
            for g in value:
                _grant(rules, g)
        elif key == "free_redeploy" and type(value) == "bool":
            pass
        elif key == "duration" and value == "round":
            pass
        elif key == "replaces" and group in ["tower_upgrade", "blueprint"] and type(value) == "string":
            pass
        else:
            fail("unsupported mode_data", key, value)

def _chains(entries):
    successors = {}
    for name, item in entries.items():
        prior = item["data"].get("replaces")
        if prior == None:
            continue
        if prior not in entries or entries[prior]["group"] != item["group"] or prior in successors:
            fail("missing, incompatible or branching predecessor", prior, name)
        successors[prior] = name
    for start in entries:
        if "replaces" in entries[start]["data"]:
            continue
        name = start
        for _ in range(len(entries)):
            entries[name]["root"] = start
            if name not in successors:
                break
            name = successors[name]
    for name, item in entries.items():
        if "root" not in item:
            fail("replacement cycle", name)
        if name in successors:
            item["next"] = successors[name]

def _card(cards, kind, scope, name, raw, price):
    row = {"type": kind, "name": name, "cost": price}
    if scope != "global":
        row["scope"] = scope
    cards.append((raw.get("card_id", 2147483648), kind, scope, name, row))

def build(rules, groups = _GROUPS):
    by_template = {}
    for group, templates in groups.items():
        for template in templates:
            if template in by_template:
                fail("ambiguous template", template)
            by_template[template] = group
    cards = []
    perks = {}
    for scope, definitions in rules["perks"].items():
        entries = {}
        for name, raw in definitions.items():
            group = by_template.get(raw.get("template"))
            price = raw.get("supply")
            data = raw.get("mode_data", {})
            if group != None:
                _data(rules, group, data)
                if group in ["technology", "variant"]:
                    if scope not in rules["units"]:
                        fail("expected unit scope", scope, name)
                elif group == "tower_upgrade":
                    if rules["structures"].get(scope, {}).get("kind") != "tower":
                        fail("expected tower scope", scope)
                elif scope != "global":
                    fail("expected global scope", name)
            purchase = group in ["technology", "tower_skill", "tower_upgrade", "blueprint"] and price != None
            deal = group in ["officer", "variant"] and price != None
            if deal:
                _card(cards, "perk", scope, name, raw, price)
            entries[name] = {"group": group, "purchase": purchase, "deal": deal, "supply": price, "data": data if group != None else {}}
        _chains(entries)
        perks[scope] = entries
    equipment = {}
    for name, raw in rules["equipments"].items():
        data = raw.get("mode_data", {})
        _data(rules, "equipment", data)
        equipment[name] = data
        if "supply" in raw:
            _card(cards, "equipment", "global", name, raw, raw["supply"])
    for name, raw in rules["tactics"].items():
        if "card" in raw:
            _card(cards, "commander_skill", "global", name, raw, raw["card"]["supply"])
    ordered = [c[4] for c in sorted(cards)]
    variants = {}
    for card in ordered:
        if "scope" in card:
            variants.setdefault(card["scope"], []).append(card["name"])
    pins = rules["variant_groups"]
    order = sorted([(pins.get(unit, 2147483648), unit) for unit in variants])
    return {
        "perks": perks,
        "equipments": equipment,
        "cards": ordered,
        "groups": [{"scope": unit, "names": variants[unit]} for _, unit in order],
        "prices": {name: unit["price"] for name, unit in rules["units"].items() if "price" in unit},
    }

def _identity(ref):
    kind = ref["type"]
    if kind not in ["perk", "equipment", "commander_skill"] or ("scope" in ref and kind != "perk"):
        fail("invalid card type or scope", ref)
    return (kind, ref.get("scope", "global"), ref["name"])

def _members(grouped):
    for key in grouped:
        if key not in ["perks", "equipments", "tactics"]:
            fail("invalid pool category", key)
    keys = []
    for scope, names in grouped.get("perks", {}).items():
        keys.extend([("perk", scope, n) for n in names])
    keys.extend([("equipment", "global", n) for n in grouped.get("equipments", [])])
    keys.extend([("commander_skill", "global", n) for n in grouped.get("tactics", [])])
    return keys

def validate(index, settings, rules):
    candidates = {_identity(card): True for card in index["cards"]}
    for field in ["single_use", "absent"]:
        seen = {}
        for key in _members(settings["pool"][field]):
            if key not in candidates or key in seen:
                fail("invalid or duplicate pool member", key)
            if field == "absent" and (key[0] != "perk" or key[1] == "global"):
                fail("expected unit variant", key)
            seen[key] = True
    seen = {}
    for ref, start, end in settings["pool"]["windows"]:
        key = _identity(ref)
        if key not in candidates or key in seen or type(start) != "int" or type(end) != "int" or start < 0 or end < 0 or (end and end < start):
            fail("invalid or duplicate window", ref)
        seen[key] = True
    seen = {}
    for ref, units in settings["reinforcements"]["prevented"]:
        kind, scope, name = _identity(ref)
        if kind != "perk" or name not in index["perks"].get(scope, {}) or (scope, name) in seen:
            fail("unknown or duplicate prevented perk", ref)
        if not units or not all([u in rules["units"] for u in units]):
            fail("invalid prevented units", ref, units)
        seen[(scope, name)] = True
    for name in settings["opening"]["specialists"]:
        if index["perks"]["global"][name]["group"] != "specialist":
            fail("expected specialist", name)

def _held(catalog, request):
    perks = catalog["index"]["perks"]
    singles = _members(catalog["pool"]["single_use"])
    result = []
    for scope, names in request.get("perks", {}).items():
        roots = {}
        variant = None
        specialist = None
        tech_count = 0
        for name in names:
            item = perks[scope][name]
            group = item["group"]
            if group == "specialist":
                if specialist != None:
                    fail("conflicting specialists", name)
                specialist = name
            if group == "variant":
                if variant != None:
                    fail("conflicting variants", scope, variant, name)
                variant = name
            if group == "technology":
                tech_count += 1
                if "tech_loadout" in request and name not in request["tech_loadout"].get(scope, []):
                    fail("technology outside loadout", scope, name)
            stackable = group == "officer" and ("perk", scope, name) not in singles
            if item["root"] in roots and not stackable:
                fail("duplicate or conflicting holding", scope, name)
            roots[item["root"]] = True
            result.append((scope, name, item))
        if tech_count > _limit(scope):
            fail("technology limit", scope)
    return result

def _limit(scope):
    return 6 if scope in ["war_factory", "abyss", "mountain"] else 4

def _quote(catalog, request, held):
    scope = request.get("scope", "global")
    name = request["name"]
    item = catalog["index"]["perks"][scope][name]
    if not item["purchase"]:
        fail("not purchasable", scope, name)
    current = None
    tech_count = 0
    discount = 0
    for owner, key, active in held:
        data = active["data"]
        if owner == scope:
            if active["root"] == item["root"]:
                current = key
            if active["group"] == "technology":
                tech_count += 1
        if owner in ["global", scope] and scope in data.get("units", [scope]):
            discount += data.get("technology_supply", 0)
    if item["data"].get("replaces") != current:
        fail("not an immediate successor", scope, name, current)
    cost = item["supply"]
    if item["group"] == "technology":
        if scope not in request.get("formations", []) or name not in request.get("tech_loadout", {}).get(scope, []):
            fail("missing formation or loadout", scope, name)
        if tech_count >= _limit(scope):
            fail("technology limit", scope)
        cost = max(0, cost + catalog["economy"]["technology_repeat_step"] * tech_count + discount)
    if item["group"] == "tower_upgrade" and scope not in request.get("towers", []):
        fail("missing tower", scope)
    return {"cost": cost, "replaces": current, "granted": item["data"].get("granted", 0),
            "grants": [g for g in item["data"].get("grants", []) if g.get("on") == "acquire"]}

def _modifiers(catalog, request, held):
    unit = request["unit"]
    price = catalog["index"]["prices"][unit]
    equip = catalog["index"]["equipments"]
    active = []
    raised = 0
    level = 1
    for scope, _, item in held:
        data = item["data"]
        if scope not in ["global", unit] or unit not in data.get("units", [unit]):
            continue
        active.append(data)
        if item["group"] == "tower_skill":
            raised += data.get("shop_unit_level", 0)
        else:
            level = max(level, data.get("shop_unit_level", 1))
    level += raised
    active.extend([equip[name] for name in request.get("equipments", [])])
    costs = {"upgrade_supply": 0, "unit_supply": 0, "unlock_supply": 0}
    for data in active:
        for field in costs.keys():
            costs[field] += data.get(field, 0)
    upgrade = price.get("upgrade_supply", price["supply"] // 2)
    return {
        "free_redeploy": any([m.get("free_redeploy", False) for m in active]),
        "level": level,
        "base":max(0,price["supply"] + costs["unit_supply"]),
        "buy": max(0, price["supply"] + (level - 1) * upgrade + costs["unit_supply"]),
        "unlock": max(0, price.get("unlock_supply", 0) + costs["unlock_supply"]),
        "upgrade": max(0, upgrade + costs["upgrade_supply"]),
    }

def _opening(catalog, request, held):
    rnd = request["round"]
    if type(rnd) != "int" or rnd < 1:
        fail("invalid opening round", rnd)
    schedule = catalog["economy"]["round_supply"]
    supply = min(schedule["max"], schedule["first"] + (rnd - 1) * schedule["increase"])
    core_delta = 0
    grants = []
    for _, _, item in held:
        data = item["data"]
        if data.get("duration") == "round":
            supply -= data.get("owed", 0)
            continue
        supply += data.get("round_supply", 0)
        if rnd == 1:
            supply += data.get("first_round_supply", 0)
            core_delta += data.get("core_hp_delta", 0)
        due = [g for g in data.get("grants", []) if g.get("round") == rnd or g.get("on") == "round_start"]
        grants.extend([g for g in due if "unlock" in g])
        grants.extend([g for g in due if "unit" not in g and "unlock" not in g])
        grants.extend([g for g in due if "unit" in g])
    for name in request.get("surviving_equipments", []):
        supply += catalog["index"]["equipments"][name].get("round_supply", 0)
    return {"income": supply, "initial_core_delta": core_delta, "grants": grants}

def query(catalog, request):
    index = catalog["index"]
    scope = request.get("scope", "global")
    op = request.get("op", "perk")
    if op == "acquire":
        name = request["name"]
        item = index["perks"][scope][name]
        if item["group"] not in ["officer", "variant", "specialist"]:
            fail("expected reinforcement perk or specialist", scope, name)
        owned = dict(request.get("perks", {}))
        owned[scope] = owned.get(scope, []) + [name]
        _held(catalog, {"perks": owned})
        return {"grants": [g for g in item["data"].get("grants", []) if g.get("on") == "acquire"]}
    if op == "quote":
        return _quote(catalog, request, _held(catalog, request))
    if op == "modifiers":
        return _modifiers(catalog, request, _held(catalog, request))
    if op == "opening":
        return _opening(catalog, request, _held(catalog, request))
    if op == "card":
        key = _identity(request)
        for card in index["cards"]:
            if _identity(card) == key:
                return card
        fail("not an ordinary card", key)
    if op != "perk":
        fail("unknown query", op)
    return index["perks"][scope][request["name"]]

identity = _identity
members = _members
holdings = _held
