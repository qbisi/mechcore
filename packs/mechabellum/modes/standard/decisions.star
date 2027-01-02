load("placement.star","position","device","project_area")
load("catalog.star","query","identity","members")
load("pool_state.star","grouped","scenario")
load("grants.star","apply_grants","place")

def register_actions(mode):
    t = mode.types
    target = t.one_of({"area":t.list_of(t.position),"unit":t.index,"construction":t.index})
    mode.action("choose_advance_team",fields={"index":t.index,"name":t.string,"specialist":t.string},apply=advance)
    mode.action("release_commander_skill",fields={"index":t.index,"name":t.string,"target":target},apply=release)
    mode.action("concede",fields={},apply=concede)
    mode.action("buy_unit", fields={"name":t.string,"position":t.optional(t.position),"rotated":t.optional(t.boolean,default=False)},apply=buy)
    mode.action("move_unit", fields={"index":t.index,"position":t.position,"rotated":t.optional(t.boolean,default=False)},apply=move,normalize=t.consecutive_move())
    mode.action("release_contraption", fields={"name":t.string,"position":t.position},apply=contraption)
    mode.action("use_equipment", fields={"index":t.index,"name":t.string}, apply=wear)
    mode.action("unlock_unit", fields={"name":t.string}, apply=unlock)
    mode.action("upgrade_unit", fields={"index":t.index}, apply=upgrade)
    mode.action("purchase_perk", fields = {
        "name":t.string, "scope":t.optional(t.string, default="global"),
    }, apply = purchase)
    mode.action("choose_reinforce_item", fields = {
        "index":t.index, "name":t.string, "scope":t.optional(t.string),
    }, apply = choose)

def _pending(player):
    return player.get("reinforce",{}).get("choice") == -1

def finish_actions(ctx):
    if ctx.player.get("conceded",False):
        return {"stop":True}
    if ctx.round == 0 and "advance_choice" not in ctx.player:
        fail("expected advance team selection")
    if _pending(ctx.player):
        fail("unanswered reinforcement")

def _draft(ctx):
    if ctx.player.get("conceded",False):
        fail("decision after concession")
    if ctx.round < 1:
        fail("deployment not open")
    board = ctx.board[ctx.slot]
    p = dict(ctx.player)
    for key in ["unlocked_units","equipments","tactics"]:
        p[key] = list(p[key])
    p["shop"] = dict(p["shop"])
    patch = {"supply":board["supply"],"perks":dict(board.get("perks",{}))}
    return patch,p

def _pay(patch,cost):
    if patch["supply"] < cost:
        fail("insufficient supply",cost)
    patch["supply"] -= cost

def _grant(ctx,patch,p,grants):
    if any(["unit" in g for g in grants]):
        _formations(ctx,patch)
    apply_grants(ctx,ctx.slot,patch,p,grants)

def _formations(ctx,patch):
    board = ctx.board[ctx.slot]
    patch["units"] = list(board.get("units",[]))
    patch["next_index"] = dict(board["next_index"])

def _hold(ctx,patch,p,scope,name,replaces,grants):
    perks = patch["perks"]
    owned = list(perks.get(scope,[]))
    defs = ctx.catalog["index"]["perks"][scope]
    delta = defs[name]["data"].get("shop_buy_count",0)
    if replaces != None:
        owned.remove(replaces)
        delta -= defs[replaces]["data"].get("shop_buy_count",0)
    perks[scope] = sorted(owned + [name])
    p["shop"]["buys_remaining"] = max(0,p["shop"]["buys_remaining"] + delta)
    _grant(ctx,patch,p,grants)

def purchase(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    scope,name = args["scope"],args["name"]
    slot = ctx.slot
    world = ctx.rules["maps"][scenario(ctx)["map"]]
    board = ctx.board[ctx.slot]
    quote = query(ctx.catalog,{
        "op":"quote","scope":scope,"name":name,"perks":patch["perks"],
        "tech_loadout":p["tech_loadout"],
        "formations":[u["name"] for u in board.get("units",[]) if not u.get("recovered",False)],
        "towers":[obj["type"] for obj in world["structures"].values() if obj["slot"]==slot],
    })
    _pay(patch,quote["cost"])
    patch["supply"] += quote["granted"]
    _hold(ctx,patch,p,scope,name,quote["replaces"],quote["grants"])
    return {"board":patch,"player":p}

def _pool_change(shared,keys):
    out = dict(shared)
    r = dict(shared["reinforce"])
    r["pool"] = grouped(keys)
    out["reinforce"] = r
    return out

def merge_shared(base,blue,red):
    # Each side starts with the same hand. The union of removals is idempotent.
    left = members(blue["reinforce"]["pool"])
    right = members(red["reinforce"]["pool"])
    return _pool_change(base,[key for key in left if key in right])

def choose(ctx,args):
    patch,p = _draft(ctx)
    if not _pending(p):
        fail("no pending reinforcement")
    r = ctx.shared["reinforce"]
    at = args["index"]
    if at >= len(r["offers"]):
        fail("invalid offer index",at)
    offer = r["offers"][at]
    kind,name = offer["type"],offer["name"]
    scope = offer.get("scope","global")
    if args["name"] != name or args.get("scope","global") != scope or (kind != "perk" and "scope" in args):
        fail("offer identity mismatch",at)
    _pay(patch,offer["cost"])
    p["reinforce"] = {"choice":at}
    result = {"board":patch,"player":p}
    if kind == "supply":
        return result
    if kind == "unit":
        unit = offer["unit"]
        _grant(ctx,patch,p,[{"unlock":unit}])
        _formations(ctx,patch)
        for _ in range(offer["squads"]):
            place(ctx,ctx.slot,patch,unit,offer["level"],"joined")
        return result
    key = identity(offer)
    once = scope != "global" or key in members(ctx.catalog["pool"]["single_use"])
    pool = members(r["pool"])
    if once:
        result["shared"] = _pool_change(ctx.shared,[k for k in pool if k != key])
    elif key not in pool:
        fail("card not in active pool",key)
    if kind == "perk":
        acquired = query(ctx.catalog,{"op":"acquire","scope":scope,"name":name,"perks":patch["perks"]})
        _hold(ctx,patch,p,scope,name,None,acquired["grants"])
    elif kind == "equipment":
        _grant(ctx,patch,p,[{"equipment":name}])
    elif kind == "commander_skill":
        _grant(ctx,patch,p,[{"tactic":name}])
    else:
        fail("unknown offer kind",kind)
    return result

def _unit(ctx,patch,index):
    _formations(ctx,patch)
    for i,u in enumerate(patch["units"]):
        if u["index"] == index and not u.get("recovered",False):
            copy = dict(u)
            patch["units"][i] = copy
            return copy
    fail("missing active unit",index)

def wear(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    name = args["name"]
    if name not in p["equipments"]:
        fail("missing equipment",name)
    unit = _unit(ctx,patch,args["index"])
    p["equipments"].remove(name)
    unit["equipments"] = unit.get("equipments",[]) + [name]
    return {"board":patch,"player":p}

def _prices(ctx,patch,name,worn=[]):
    return query(ctx.catalog,{"op":"modifiers","unit":name,"perks":patch["perks"],"equipments":worn})

def unlock(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    name = args["name"]
    if name in p["unlocked_units"] or p["shop"]["unlocks_remaining"] < 1:
        fail("cannot unlock",name)
    _pay(patch,_prices(ctx,patch,name)["unlock"])
    p["shop"]["unlocks_remaining"] -= 1
    _grant(ctx,patch,p,[{"unlock":name}])
    return {"board":patch,"player":p}

def upgrade(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    u = _unit(ctx,patch,args["index"])
    name = u["name"]
    rule = ctx.rules["units"][name]
    level = u.get("level",1)
    if level >= rule.get("max_level",9):
        fail("max level")
    maximum = str(rule["experience"]["upgrade_exp"][level-1])
    if u.get("exp") != maximum + "/" + maximum:
        fail("experience not full")
    _pay(patch,_prices(ctx,patch,name,u.get("equipments",[]))["upgrade"])
    u["level"] = level + 1
    u.pop("exp")
    return {"board":patch,"player":p}

def buy(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    name = args["name"]
    if name not in p["unlocked_units"] or p["shop"]["buys_remaining"] < 1:
        fail("unit locked or shop exhausted",name)
    price = _prices(ctx,patch,name)
    level = price["level"]
    if level > ctx.rules["units"][name].get("max_level",9):
        fail("invalid starting level")
    _pay(patch,price["buy"])
    p["shop"]["buys_remaining"] -= 1
    _formations(ctx,patch)
    if "position" in args:
        u = {"name":name,"value":price["base"],"level":level,"index":patch["next_index"]["unit"],"source":"joined"}
        position(ctx,u,args["position"],args["rotated"])
        patch["units"].append(u)
        patch["next_index"]["unit"] += 1
    else:
        if args["rotated"]:
            fail("default placement cannot rotate")
        place(ctx,ctx.slot,patch,name,level,"joined")
        patch["units"][-1]["value"] = price["base"]
    return {"board":patch,"player":p}

def move(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    u = _unit(ctx,patch,args["index"])
    if u.get("source","legacy") == "legacy":
        allowed = _prices(ctx,patch,u["name"],u.get("equipments",[]))["free_redeploy"]
        if not allowed and not any([s.get("target",{}).get("unit")==args["index"] and ctx.rules["tactics"][s["name"]]["effect"].get("action")=="redeploy" for s in p["tactics"]]):
            fail("formation cannot move")
    position(ctx,u,args["position"],args["rotated"])
    return {"board":{"units":patch["units"]}}

def contraption(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    spec = ctx.rules["contraptions"][args["name"]]
    device(ctx,spec,args["position"])
    if p["shop"]["contraptions_remaining"] < 1:
        fail("no devices remaining")
    _pay(patch,spec["supply"])
    p["shop"]["contraptions_remaining"] -= 1
    board = ctx.board[ctx.slot]
    alloc = dict(board["next_index"])
    item = {"index":alloc["contraption"],"name":args["name"],"position":args["position"]}
    alloc["contraption"] += 1
    patch["next_index"] = alloc
    patch["contraptions"] = board.get("contraptions",[]) + [item]
    return {"board":patch,"player":p}

def advance(ctx,args):
    if ctx.round != 0 or ctx.player.get("conceded",False) or "advance_choice" in ctx.player:
        fail("no pending advance choice")
    at = args["index"]
    offer = ctx.player["offers"][at]
    if args["name"] != offer["team"] or args["specialist"] != offer["specialist"]:
        fail("team identity mismatch")
    return {"player":dict(ctx.player,advance_choice=at)}

def concede(ctx,args):
    if ctx.player.get("conceded",False):
        fail("already conceded")
    return {"player":dict(ctx.player,conceded=True)}

def _object(ctx,patch,p,kind,target):
    if "construction" in target:
        if kind != "recovery":
            fail("invalid construction target")
        items = ctx.board[ctx.slot].get("constructions",[])
        item = [v for v in items if v["index"]==target["construction"]][0]
        patch["supply"] += ctx.rules["structures"][item["name"]]["recovers"]
        patch["constructions"] = [v for v in items if v["index"]!=item["index"]]
        return
    u = _unit(ctx,patch,target["unit"])
    name,level = u["name"],u.get("level",1)
    rule = ctx.rules["units"][name]
    if kind=="recovery":
        refund = _prices(ctx,patch,name)["upgrade"] if name in ctx.catalog["index"]["prices"] else 0
        patch["supply"] += u.get("value",0)+(level-1)*refund
        p["equipments"] = sorted(p["equipments"]+u.get("equipments",[]))
        for key in list(u.keys()):
            if key not in ["index","name","level","value","source"]:
                u.pop(key)
        u["recovered"] = True
    elif kind=="training":
        if level>=rule.get("max_level",9):
            fail("max level")
        n = str(rule["experience"]["upgrade_exp"][level-1])
        full = n+"/"+n
        if u.get("exp")==full:
            fail("experience already full")
        u["exp"] = full
    elif kind!="redeploy":
        fail("unknown deployment action")

def release(ctx,args):
    finish_actions(ctx)
    patch,p = _draft(ctx)
    slots = [dict(s) for s in p["tactics"]]
    p["tactics"] = slots
    slot = [s for s in slots if s["index"]==args["index"]][0]
    if args["name"]!=slot["name"] or slot["cooldown"]!=0 or "target" in slot:
        fail("wrong skill, cooling or already used")
    spec = ctx.rules["tactics"][slot["name"]]
    target = args["target"]
    if "area" not in target:
        _object(ctx,patch,p,spec["effect"]["action"],target)
        slot["target"] = target
    else:
        points = project_area(ctx,ctx.slot,spec["deployment"],target["area"])
        entries = ctx.board[ctx.slot].get("tactics",[])
        standing = [t for t in entries if "standing" in t]
        areas = [t for t in entries if "positions" in t]
        if "release" in slot:
            at = slot.pop("release")
            areas.pop(at)
            for other in slots:
                if other.get("release",-1)>at:
                    other["release"] -= 1
        slot["release"] = len(areas)
        patch["tactics"] = standing + areas + [{"name":slot["name"],"positions":points}]
    return {"board":patch,"player":p}
