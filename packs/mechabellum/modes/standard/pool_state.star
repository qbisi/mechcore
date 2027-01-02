load("catalog.star", "members", "identity")

def sequence(items, path):
    if type(items) != "list":
        fail(path, "expected list")
    return items

def integer(ctx, n, path, lo = 0, hi = 2147483647):
    if hi <= 2147483647:
        return ctx.integer(n,path,lo,hi)
    if type(n) != "int" or n < lo or n > hi:
        fail(path, "invalid integer", n)
    return n

def scenario(ctx):
    for s in ctx.catalog["opening"]["scenarios"]:
        if s["map"] == ctx.map:
            return s
    fail("unknown map", ctx.map)

def grouped(keys):
    pool = {}
    for kind, scope, name in sorted(keys):
        if kind == "perk":
            pool.setdefault("perks", {}).setdefault(scope, []).append(name)
        else:
            pool.setdefault("equipments" if kind == "equipment" else "tactics", []).append(name)
    return pool

def initial(ctx):
    index = ctx.catalog["index"]
    pins = ctx.rules["mode_pins"]["unit_round_pools"]
    pools = sorted([(pins[name], rounds) for name, rounds in ctx.catalog["reinforcements"]["unit_pools"]])
    groups = index["groups"]
    bounds = [len(g["names"]) for g in groups if len(g["names"]) > 1]
    picks, words = ctx.seeded_indices(ctx.seed, bounds + [len(pools)])
    keys = [identity(c) for c in index["cards"] if "scope" not in c]
    at = 0
    for g in groups:
        names = g["names"]
        pick = 0
        if len(names) > 1:
            pick = picks[at]
            at += 1
        keys.append(("perk", g["scope"], names[pick]))
    return grouped(keys), pools[picks[-1]][1], words

def _keys(ctx, pool):
    ctx.fields(pool, ["equipments","perks","tactics"], "reinforce.pool")
    for key in ["equipments","tactics"]:
        sequence(pool.get(key, []), "reinforce.pool." + key)
    for scope, names in pool.get("perks", {}).items():
        if scope not in ctx.catalog["index"]["perks"]:
            fail("unknown pool scope", scope)
        sequence(names, "reinforce.pool.perks." + scope)
    known = {identity(c): True for c in ctx.catalog["index"]["cards"]}
    result = {}
    for key in members(pool):
        if key in result or key not in known:
            fail("duplicate or unknown pool card", key)
        result[key] = True
    return result

def expand(ctx, raw, base):
    if "added" in raw or "removed" in raw:
        ctx.fields(raw, ["added","removed"], "reinforce.pool")
        keys = _keys(ctx, base)
        additions = _keys(ctx, raw.get("added", {}))
        for key in _keys(ctx, raw.get("removed", {})):
            if key in additions or key not in keys:
                fail("invalid pool removal", key)
            keys.pop(key)
        for key in additions:
            if key in keys:
                fail("redundant pool addition", key)
            keys[key] = True
    else:
        keys = _keys(ctx, raw)
    result = grouped(keys.keys())
    for scope, names in result.get("perks", {}).items():
        if scope != "global" and len(names) > 1:
            fail("conflicting pool variants", scope)
    if ctx.round == 0 and result != base:
        fail("unexpected initial pool")
    return result

def delta(pool, base):
    keys = members(pool)
    initial_keys = members(base)
    diff = {}
    for k, left, right in [("added", keys, initial_keys), ("removed", initial_keys, keys)]:
        change = grouped([key for key in left if key not in right])
        if change:
            diff[k] = change
    return diff

def unit_offer(row):
    unit, squads, level, rnd, cost = row
    return {"type":"unit", "name":"{}_{}x_lv{}".format(unit,squads,level),
            "unit":unit,"level":level,"squads":squads,"cost":cost}

def refund(ctx, unit):
    amount = dict(ctx.catalog["reinforcements"]["refunds"])[ctx.round] if unit else ctx.catalog["economy"]["reinforce_decline"]
    return {"type":"supply","name":"refund_" + str(amount),"cost":-amount}

def check_hand(ctx, offers, unit):
    config = ctx.catalog["reinforcements"]
    count = config["counts"]["unit" if unit else "ordinary"]
    if len(sequence(offers, "reinforce.offers")) != count + 1 or offers[-1] != refund(ctx, unit):
        fail("invalid hand or refund")
    known = [unit_offer(row) for row in config["active"] if row[3] == ctx.round] if unit else ctx.catalog["index"]["cards"]
    seen = {}
    for card in offers[:-1]:
        if card not in known:
            fail("invalid offer", card)
        key = card["unit"] if unit else identity(card)
        if key in seen:
            fail("duplicate offer", key)
        seen[key] = True
