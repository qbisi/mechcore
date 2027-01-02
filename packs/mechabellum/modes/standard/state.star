load("pool_state.star", "integer","sequence","scenario","initial","expand","delta","check_hand")
load("catalog.star", "holdings","identity","members")
load("placement.star","project_area")
load("advance.star","predict","buildings")

def _words(ctx, words, path):
    if len(sequence(words,path)) != 4 or not any(words):
        fail(path, "expected four words, not all zero")
    for word in words:
        integer(ctx, word, path, 0, 18446744073709551615)
    return words

def _names(items, known, path, duplicates = False):
    seen = {}
    for name in sequence(items,path):
        if name not in known or (not duplicates and name in seen):
            fail(path, "unknown or duplicate entry", name)
        seen[name] = True
    return sorted(items)

def _full(ctx):
    result = {}
    for unit, defs in ctx.catalog["index"]["perks"].items():
        names = sorted([name for name,item in defs.items() if item["group"] == "technology"])
        if names:
            result[unit] = names
    return result

def _loadout(ctx, raw, path):
    full = _full(ctx)
    if raw == "full":
        return full
    ctx.fields(raw,ctx.rules["units"],path)
    return {u:_names(items,full.get(u,[]),path+"."+u) for u,items in raw.items() if items != []}

def shop(ctx, board, loadout):
    buys = 2
    for _,_,item in holdings(ctx.catalog, {"perks":board.get("perks",{}),"tech_loadout":loadout}):
        buys += item["data"].get("shop_buy_count",0)
    return {"buys_remaining":buys,"unlocks_remaining":1,"contraptions_remaining":8}

def _panel(ctx, side, board, panel, path):
    seen = {}
    areas = []
    for item in board.get("tactics",[]):
        if ("positions" in item) == ("standing" in item):
            fail(path,"expected standing or positions")
        if "positions" in item:
            rule = ctx.rules["tactics"][item["name"]]
            if project_area(ctx,side,rule["deployment"],item["positions"]) != item["positions"]:
                fail(path,"invalid projected area")
            areas.append(item["name"])
        elif areas:
            fail(path,"standing object after release")
    used = {}
    for slot in sequence(panel,path):
        ctx.fields(slot,["index","name","cooldown","release","target"],path)
        index = integer(ctx, slot["index"],path)
        if index in seen:
            fail(path,"duplicate slot",index)
        seen[index] = True
        rule = ctx.rules["tactics"][slot["name"]]
        cooldown = integer(ctx, slot["cooldown"],path)
        if "target" in slot or "release" in slot:
            if cooldown or ctx.kind == "match_round" or ("target" in slot and "release" in slot):
                fail(path,"invalid use",index)
        if "release" in slot:
            at = integer(ctx, slot["release"],path,0,len(areas)-1)
            if at in used or areas[at] != slot["name"] or not rule.get("deployment",{}).get("positions",0):
                fail(path,"invalid release",at)
            used[at] = True
        if "target" in slot:
            target = slot["target"]
            ctx.fields(target,["unit","construction"],path)
            if len(target) != 1 or rule.get("deployment",{}).get("positions",0) or ("construction" in target and rule["effect"].get("action") != "recovery"):
                fail(path,"invalid target")
            for key, value in target.items():
                integer(ctx, value,path)
                if key=="construction" and rule["effect"].get("action")=="recovery":
                    continue
                if not any([obj["index"] == value for obj in board.get(key+"s",[])]):
                    fail(path,"missing target",value)
    if len(used) != len(areas):
        fail(path,"unreferenced release")
    return panel

def _shared(ctx, raw, inherit):
    s = scenario(ctx)
    default_limit = s.get("max_round",ctx.catalog["opening"]["scenario_defaults"]["max_round"])
    static = ctx.header["shared"] if inherit else raw
    limit = integer(ctx, static.get("max_round",default_limit),"max_round",1)
    enabled = static.get("reinforce",{}).get("enabled",True)
    if type(enabled) != "bool":
        fail("reinforce.enabled must be boolean")
    dynamic = ctx.round != None
    ctx.fields(raw, ([] if inherit else ["max_round"]) + ["reinforce"] + (["random_state"] if dynamic and ctx.round else []),"mode_state")
    r = raw.get("reinforce",{})
    ctx.fields(r, ([] if inherit else ["enabled"]) + (["pool","offers"] if dynamic and enabled else []),"mode_state.reinforce")
    result = {"max_round":limit,"reinforce":{"enabled":enabled}}
    if not dynamic:
        return result
    if ctx.round > limit:
        fail("round exceeds max_round")
    if ctx.round:
        result["random_state"] = _words(ctx, raw["random_state"],"mode_state.random_state")
    if enabled:
        base, rounds, _ = initial(ctx)
        result["reinforce"]["pool"] = expand(ctx,r.get("pool",base),base)
        if ctx.round >= 2:
            check_hand(ctx,r["offers"],ctx.round in rounds)
            result["reinforce"]["offers"] = r["offers"]
        elif "offers" in r:
            fail("premature offers")
    return result

def _player(ctx, side, raw, shared, inherit, normalized):
    path = side + ".mode_state"
    board = ctx.board[side]
    keys = [] if inherit else ["tech_loadout"]
    if ctx.round != None:
        keys += ["reactor_core"]
        if ctx.kind=="standalone":
            keys += ["conceded"] if ctx.round else ["conceded","advance_choice"]
        keys += ["seed","offers"] if not ctx.round else ["random_state","unlocked_units","equipments","shop","tactics"]
    offers = shared["reinforce"].get("offers",[])
    if offers and (normalized or ctx.kind == "standalone"):
        keys += ["reinforce"]
    ctx.fields(raw,keys,path)
    loadout = ctx.header[side]["tech_loadout"] if inherit else _loadout(ctx,raw.get("tech_loadout","full"),path+".tech_loadout")
    p = {"tech_loadout":loadout}
    if ctx.round == None:
        return p
    if ctx.round:
        ctx.integer(board["supply"],side+".supply",0,2147483647)
        ctx.fields(board["next_index"],["unit","contraption"],side+".next_index")
        for key in ["unit","contraption"]:
            integer(ctx,board["next_index"][key],side+".next_index."+key)
        for scope,names in board.get("perks",{}).items():
            sequence(names,side+".perks."+scope)
            if scope != "global" and scope not in ctx.rules["units"]:
                slot = side
                world = ctx.rules["maps"][scenario(ctx)["map"]]
                if not any([obj["type"] == scope and obj["slot"] == slot for obj in world["structures"].values()]):
                    fail(side,"absent tower",scope)
        for u in board.get("units",[]):
            if u["name"] not in ctx.rules["units"]:
                fail(side,"unknown unit",u["name"])
            _names(u.get("equipments",[]),ctx.rules["equipments"],side+".units.equipments",True)
    elif board.get("perks") or board.get("units") or board.get("tactics") or board.get("contraptions") or board.get("supply",0):
        fail(side,"unexpected round zero deployment")
    if "conceded" in raw:
        if raw["conceded"] != True:
            fail("invalid concession")
        p["conceded"] = True
    if "advance_choice" in raw:
        p["advance_choice"] = integer(ctx,raw["advance_choice"],path+".advance_choice",0,3)
    p["reactor_core"] = integer(ctx, raw["reactor_core"],path+".reactor_core",1)
    if not ctx.round:
        p["seed"] = integer(ctx, raw["seed"],path+".seed",1)
        p["offers"] = raw["offers"]
        return p
    p["random_state"] = _words(ctx, raw["random_state"],path+".random_state")
    p["unlocked_units"] = _names(raw.get("unlocked_units",[]),ctx.catalog["index"]["prices"],path+".unlocked_units")
    for name in p["unlocked_units"]:
        if not ctx.rules["units"][name]["deployable"]:
            fail(path+".unlocked_units","non-deployable unit",name)
    p["equipments"] = _names(raw.get("equipments",[]),ctx.rules["equipments"],path+".equipments",True)
    p["tactics"] = _panel(ctx,side,board,raw.get("tactics",[]),path+".tactics")
    cap = shop(ctx,board,loadout)
    remaining = raw.get("shop",{})
    ctx.fields(remaining,cap,path+".shop")
    p["shop"] = {k:integer(ctx, remaining.get(k,v),path+".shop."+k,0,v) for k,v in cap.items()}
    if offers:
        choice = raw.get("reinforce",{})
        ctx.fields(choice,["choice"],path+".reinforce")
        p["reinforce"] = {"choice":integer(ctx, choice.get("choice",-1),path+".reinforce.choice",-1,len(offers)-1)}
        if ctx.kind == "match_round" and p["reinforce"]["choice"] != -1:
            fail("match_round cannot contain a choice")
    return p

def _normalize(ctx, raw, inherit, normalized):
    integer(ctx, ctx.seed,"seed",1)
    shared = _shared(ctx,raw["shared"],inherit)
    result = {"shared":shared}
    for side in ["blue","red"]:
        result[side] = _player(ctx,side,raw[side],shared,inherit,normalized)
    return result

def decode_state(ctx, raw):
    return _normalize(ctx,raw,ctx.kind == "match_round",False)

def _check_choices(ctx,state):
    r = state["shared"]["reinforce"]
    if "offers" not in r:
        return
    pool = members(r["pool"])
    singles = members(ctx.catalog["pool"]["single_use"])
    taken = [state[side]["reinforce"]["choice"] for side in ["blue","red"]]
    for at,card in enumerate(r["offers"]):
        if card["type"] in ["unit","supply"]:
            continue
        key = identity(card)
        removed = at in taken and ("scope" in card or key in singles)
        if (key in pool) == removed:
            fail("offer inconsistent with pool and choices",at,key)

def _check_worn(ctx,side):
    board = ctx.board[side]
    slots = 1
    for _,_,item in holdings(ctx.catalog,board):
        slots += item["data"].get("equipment_slots",0)
    for u in board.get("units",[]):
        worn = u.get("equipments",[])
        if len(worn)>slots or (worn and u.get("recovered",False)):
            fail(side,"invalid equipment slots",u["index"])
        unit = ctx.rules["units"][u["name"]]
        if worn and not unit.get("wears_equipment",True):
            fail(side,"cannot wear equipment",u["name"])
        for name in worn:
            f = ctx.rules["equipments"][name].get("filter",{})
            attack = "melee" if unit.get("main_weapon",{}).get("melee",False) else "ranged"
            for key in ["size","domain"]:
                if key in f and f[key] != unit[key]:
                    fail(side,"equipment filter",key,name)
            if f.get("attack_kind",attack) != attack or (f.get("units",[]) and u["name"] not in f["units"]):
                fail(side,"equipment filter",name)

def validate_state(ctx, state):
    if state["blue"].get("conceded") and state["red"].get("conceded"):
        fail("simultaneous concessions")
    if _normalize(ctx,state,False,True) != state:
        fail("noncanonical state")
    if ctx.round:
        _check_choices(ctx,state)
        for side in ["blue","red"]:
            _check_worn(ctx,side)
    if ctx.round == 0:
        offers, _ = predict(ctx)
        opening = ctx.catalog["opening"]
        cores = scenario(ctx).get("core_hp",opening["scenario_defaults"]["core_hp"])
        for i,side in enumerate(["blue","red"]):
            if state[side]["offers"] != offers[side]:
                fail(side,"incorrect opening offers",offers[side])
            if state[side]["reactor_core"] != cores[i % len(cores)] or ctx.board[side].get("constructions",[]) != buildings(ctx,side):
                fail(side,"incorrect opening core or buildings",buildings(ctx,side))

def encode_state(ctx,state):
    shared = dict(state["shared"])
    r = dict(shared["reinforce"])
    segment = ctx.kind == "match_round"
    if segment:
        shared.pop("max_round")
        r.pop("enabled")
    if not ctx.expanded:
        if r.get("enabled",False):
            r.pop("enabled")
        if "pool" in r:
            diff = delta(r.pop("pool"),initial(ctx)[0])
            if diff:
                r["pool"] = diff
    shared.pop("reinforce")
    if r:
        shared["reinforce"] = r
    out = {"shared":shared}
    for side in ["blue","red"]:
        p = dict(state[side])
        if segment:
            p.pop("tech_loadout")
            p.pop("reinforce",None)
        elif not ctx.expanded and p["tech_loadout"] == _full(ctx):
            p["tech_loadout"] = "full"
        if not ctx.expanded:
            if p.get("reinforce",{}).get("choice") == -1:
                p.pop("reinforce")
            for key in ["equipments","tactics","unlocked_units"]:
                if p.get(key) == []:
                    p.pop(key)
            if "shop" in p and p["shop"] == shop(ctx,ctx.board[side],state[side]["tech_loadout"]):
                p.pop("shop")
        out[side] = p
    return out
