load("catalog.star","identity","members")
load("pool_state.star","initial","grouped","unit_offer","refund")

def _draw(ctx,shared,n):
    pick, words = ctx.draw(shared["random_state"],n)
    shared["random_state"] = words
    return pick

def _sum(values):
    n = 0
    for v in values:
        n += v
    return n

def _context(ctx,state):
    index = ctx.catalog["index"]
    scores = {}
    seen = {}
    held = {}
    players = []
    for side in ["blue","red"]:
        values = {}
        board = ctx.board[side]
        for u in board.get("units",[]):
            if u.get("recovered",False):
                continue
            name = u["name"]
            seen[name] = True
            price = index["prices"].get(name,{})
            cost = price.get("supply",0)
            scores[name] = scores.get(name,0) + cost
            values[name] = values.get(name,0) + cost + (u.get("level",1)-1)*price.get("upgrade_supply",cost//2)
        for name in state[side]["unlocked_units"]:
            scores[name] = scores.get(name,0) + index["prices"].get(name,{}).get("unlock_supply",0)
        for scope,names in board.get("perks",{}).items():
            for name in names:
                held[("perk",scope,name)] = True
        players.append(values)
    for i,side in enumerate(["blue","red"]):
        values = players[i]
        for unit,loadout in state[side]["tech_loadout"].items():
            names = ctx.board[side].get("perks",{}).get(unit,[])
            purchased = [name for name in loadout if name in names]
            tech = _sum([index["perks"][unit][name]["supply"] + at*ctx.catalog["economy"]["technology_repeat_step"] for at,name in enumerate(purchased)])
            if unit in scores:
                scores[unit] += tech
            if unit in values:
                values[unit] += tech + index["prices"].get(unit,{}).get("unlock_supply",0)
    return seen, held, scores, [(v,_sum(v.values())) for v in players]

def _units(ctx,shared,seen,held,scores):
    rules = ctx.catalog["reinforcements"]
    excluded = {}
    for ref,names in rules["prevented"]:
        if identity(ref) in held:
            excluded.update({name:True for name in names})
    pins = ctx.rules["mode_pins"]["unit_cards"]
    all_cards = [unit_offer(row) for row in rules["active"] if row[3] == ctx.round and row[0] not in excluded]
    cards = sorted([(pins[c["name"]+"@"+str(ctx.round)],c) for c in all_cards if c["unit"] not in seen])
    count = rules["counts"]["unit"]
    remaining = min(count,len(cards))
    offers = []
    for _ in range(count):
        if remaining <= 0 or not cards:
            break
        _,card = cards[_draw(ctx,shared,len(cards))]
        offers.append(card)
        excluded[card["unit"]] = True
        old = len(cards)
        cards = [(i,c) for i,c in cards if c["unit"] != card["unit"]]
        remaining -= 1 + old - len(cards)
    candidates = sorted([(scores.get(c["unit"],0),pins[c["name"]+"@"+str(ctx.round)],c) for c in all_cards if c["unit"] not in excluded])
    for _ in range(count-len(offers)):
        best = [c for score,_,c in candidates if score == candidates[0][0]]
        card = best[_draw(ctx,shared,len(best))]
        offers.append(card)
        candidates = [(s,i,c) for s,i,c in candidates if c["unit"] != card["unit"]]
    return offers

def _admit(absent,seen,players,key):
    if key[1] == "global":
        return True
    if key in absent:
        return key[1] not in seen
    return all([100*v.get(key[1],0) <= 15*total for v,total in players])

def _tier(card):
    price = card["cost"]
    return 3 if price >= 200 else 2 if price >= 100 else 1 if price >= 50 else 0

def _ordinary(ctx,shared,seen,players,previous):
    pool = shared["reinforce"]
    live = {k:True for k in members(pool["pool"])}
    policy = ctx.catalog["pool"]
    absent = members(policy["absent"])
    cards = ctx.catalog["index"]["cards"]
    # Snapshot the original pool in tier order, preserving native ID order
    # within each tier. Replacements never enter this round's traversal.
    snapshot = [[],[],[],[]]
    for card in cards:
        key = identity(card)
        if key in live:
            snapshot[_tier(card)].append(key)
    for tier in snapshot:
        for key in tier:
            if _admit(absent,seen,players,key):
                continue
            live.pop(key)
            options = [identity(c) for c in cards if c.get("scope") == key[1] and _admit(absent,seen,players,identity(c))]
            if options:
                live[options[_draw(ctx,shared,len(options))]] = True
    pool["pool"] = grouped(live.keys())
    block = any([c["type"] == "commander_skill" and _tier(c) == 3 for c in previous])
    windows = {identity(c):(a,b) for c,a,b in policy["windows"]}
    tiers = [[],[],[],[]]
    eligible = {}
    for card in cards:
        key = identity(card)
        if key not in live:
            continue
        level = _tier(card)
        tiers[level].append(card)
        start,end = windows.get(key,(0,0))
        if ctx.round >= start and (not end or ctx.round <= end) and not (block and level == 3 and card["type"] == "commander_skill"):
            eligible[key] = True
    rules = ctx.catalog["reinforcements"]
    weights = list([w for r,w in rules["weights"] if r <= ctx.round][-1])
    taken = [0,0,0,0]
    for i,tier in enumerate(tiers):
        if not any([identity(c) in eligible for c in tier]):
            weights[i] = 0
    offers = []
    for _ in range(rules["counts"]["ordinary"]):
        value = _draw(ctx,shared,_sum(weights))
        for i,w in enumerate(weights):
            if value < w:
                break
            value -= w
        tier = tiers[i]
        choices = [j for j,c in enumerate(tier) if identity(c) in eligible]
        pos = taken[i]
        left = len(choices)-pos
        at = choices[pos + (_draw(ctx,shared,left) if left > 1 else 0)]
        offers.append(tier[at])
        if left > 1:
            tier[pos],tier[at] = tier[at],tier[pos]
        else:
            weights[i] = 0
        taken[i] += 1
    return offers

def deal(ctx,shared,state):
    r = shared["reinforce"]
    previous = r.pop("offers",[])
    if not r["enabled"] or ctx.round < 2:
        return
    seen,held,scores,players = _context(ctx,state)
    unit = ctx.round in initial(ctx)[1]
    offers = _units(ctx,shared,seen,held,scores) if unit else _ordinary(ctx,shared,seen,players,previous)
    r["offers"] = offers + [refund(ctx,unit)]
