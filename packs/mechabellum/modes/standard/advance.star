load("pool_state.star", "scenario")

def _pick(ctx, bounds, n):
    bounds.append(n)
    picks, _ = ctx.seeded_indices(ctx.seed, bounds)
    return picks[-1]

def _passes(ctx, known, team, taken):
    tiers = {}
    for unit in team["units"]:
        price = ctx.catalog["index"]["prices"][unit]["supply"]
        tiers.setdefault(price, dict(known.get(price, {})))[unit] = True
    for names in tiers.values():
        if len(names) + 3 - taken < 3:
            return False
    known.update(tiers)
    return True

def predict(ctx):
    opening = ctx.catalog["opening"]
    pins = ctx.rules["mode_pins"]
    teams = sorted([(pins["starters"][team["name"]], team) for team in opening["starters"]])
    specialists = sorted([(ctx.rules["perks"]["global"][name]["card_id"], name) for name in opening["specialists"]])
    bounds = [len(g["names"]) for g in ctx.catalog["index"]["groups"] if len(g["names"]) > 1]
    bounds.append(len(ctx.catalog["reinforcements"]["unit_pools"]))
    result = {}
    for side in ["blue","red"]:
        held = {}
        offers = []
        end = len(teams)
        for i in range(4):
            for _ in range(len(teams)):
                pos = i + _pick(ctx, bounds, end - i)
                team = teams[pos][1]
                if _passes(ctx, held, team, i):
                    teams[i], teams[pos] = teams[pos], teams[i]
                    break
                end -= 1
                teams[end], teams[pos] = teams[pos], teams[end]
            pos = i + _pick(ctx, bounds, len(specialists) - i)
            specialists[i], specialists[pos] = specialists[pos], specialists[i]
            name = specialists[i][1]
            adjust = ctx.catalog["index"]["perks"]["global"][name]["data"].get("core_hp_delta", 0)
            offers.append({"team":team["name"], "specialist":name,"core_modify":team["core_hp_delta"] + adjust})
        result[side] = offers
        teams = sorted(teams[4:])
        specialists = sorted(specialists[4:])
    _, words = ctx.seeded_indices(ctx.seed, bounds)
    return result, words

def buildings(ctx, side):
    defaults = ctx.catalog["opening"]["scenario_defaults"]
    s = scenario(ctx)
    groups = s.get("structure_groups", defaults["structure_groups"])
    picks, _ = ctx.seeded_indices(ctx.seed, [len(groups),1000,1000])
    seat = 0 if side == "blue" else 1
    x,y = s.get("centers",defaults["centers"])[seat]
    sign = -1 if picks[seat+1] < 500 else 1
    group = ctx.catalog["opening"]["structure_groups"][groups[picks[0]]]
    return [{"index":i,"name":b["structure"],"position":{"x":x+sign*b["x"],"y":y+b["y"]}} for i,b in enumerate(group)]
