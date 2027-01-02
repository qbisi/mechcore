load("advance.star","predict")
load("catalog.star","query")
load("dealer.star","deal")
load("pool_state.star","integer","scenario")
load("state.star","shop")

def _rect(obj, footprint):
    p = obj["position"]
    w,d = footprint["width"],footprint["depth"]
    if obj.get("rotated", False):
        w,d = d,w
    return [p["x"],p["y"],w,d]

def _place(ctx,side,patch,name,level,source):
    rules = ctx.rules
    board = ctx.board[side]
    world = rules["maps"][scenario(ctx)["map"]]
    red = side == "red"
    slot = side
    main = [world["regions"][name] for name in world["slots"][slot]["regions"] if world["regions"][name]["type"]=="main"][0]
    w,h = main["width"],main["height"]
    bounds = [-main["x"]-w,-main["y"]-h,w,h] if red else [main["x"],main["y"],w,h]
    taken = []
    for s in world["structures"].values():
        if s["slot"] == slot:
            f = rules["structures"][s["type"]]["footprint"]
            sign = -1 if red else 1
            taken.append([sign*s["x"],sign*s["y"],f["width"],f["depth"]])
    for key,table in [("constructions","structures"),("contraptions","contraptions")]:
        for obj in board.get(key,[]):
            footprint = rules[table][obj["name"]].get("footprint")
            if footprint:
                taken.append(_rect(obj,footprint))
    for unit in patch["units"]:
        if unit.get("recovered",False):
            continue
        taken.append(_rect(unit,rules["units"][unit["name"]]["formation"]["footprint"]))
    size = rules["units"][name]["formation"]["footprint"]
    x,y = ctx.land(slot,bounds,taken,size["width"],size["depth"])
    index = patch["next_index"]["unit"]
    price = ctx.catalog["index"]["prices"].get(name,{}).get("supply",0)
    patch["units"].append({"index":index,"name":name,"level":level,"source":source,"value":price,"position":{"x":x,"y":y}})
    patch["next_index"]["unit"] += 1

def apply_grants(ctx,side,patch,p,grants):
    for grant in grants:
        if "unlock" in grant:
            if grant["unlock"] not in p["unlocked_units"]:
                p["unlocked_units"].append(grant["unlock"])
        elif "unit" in grant:
            _place(ctx,side,patch,grant["unit"],grant.get("level",1),"delivered")
        elif "equipment" in grant:
            p["equipments"].extend([grant["equipment"]]*grant.get("count",1))
        elif "random_equipment" in grant:
            items = grant["random_equipment"]
            at,words = ctx.draw(p["random_state"],len(items))
            p["random_state"] = words
            p["equipments"].append(items[at])
        elif "tactic" in grant:
            name = grant["tactic"]
            index = max([-1]+[t["index"] for t in p["tactics"]])+1
            cooldown = ctx.rules["tactics"][name]["cooldown"]["initial"]
            p["tactics"].append({"index":index,"name":name,"cooldown":cooldown})
        else:
            fail("unknown grant",grant)
    p["unlocked_units"] = sorted(p["unlocked_units"])
    p["equipments"] = sorted(p["equipments"])

def _start(ctx,side,p,patch):
    if "advance_choice" in p:
        if ctx.options and side in ctx.options:
            fail("duplicate advance choice")
        choice = p.pop("advance_choice")
        chosen = p["offers"][choice]
        selection = {"index":choice,"name":chosen["team"],"specialist":chosen["specialist"]}
    else:
        selection = ctx.options[side]
    ctx.fields(selection,["index","name","specialist"],side)
    offer = p.pop("offers")[integer(ctx, selection["index"],side+".index",0,3)]
    if selection["name"] != offer["team"] or selection["specialist"] != offer["specialist"]:
        fail("team identity mismatch",side)
    p["reactor_core"] += offer["core_modify"]
    p["random_state"] = ctx.seeded(p.pop("seed"))
    patch["perks"] = {"global":[offer["specialist"]]}
    team = [team for team in ctx.catalog["opening"]["starters"] if team["name"] == offer["team"]][0]
    for unit in team["units"]:
        if unit not in p["unlocked_units"]:
            p["unlocked_units"].append(unit)
        _place(ctx,side,patch,unit,1,"joined")
    grants = query(ctx.catalog,{"op":"acquire","name":offer["specialist"]})["grants"]
    apply_grants(ctx,side,patch,p,grants)

def _player(ctx,side,old):
    p = dict(old)
    p.pop("reinforce",None)
    p["unlocked_units"] = list(old.get("unlocked_units",[]))
    p["equipments"] = list(old.get("equipments",[]))
    p["tactics"] = []
    for slot in old.get("tactics",[]):
        name = slot["name"]
        used = "release" in slot or "target" in slot
        cooldown = ctx.rules["tactics"][name]["cooldown"]["spent"] if used else max(0,slot["cooldown"]-1)
        p["tactics"].append({"index":slot["index"],"name":name,"cooldown":cooldown})
    board = ctx.board[side]
    patch = {"perks":{},"units":[],"tactics":[t for t in board.get("tactics",[]) if "standing" in t],
             "next_index":dict(board["next_index"]) if ctx.round > 1 else {"unit":0,"contraption":0}}
    worn = []
    for u in board.get("units",[]):
        if u.get("recovered",False):
            continue
        worn.extend(u.get("equipments",[]))
        patch["units"].append({k:v for k,v in u.items() if k not in ["source","recordPosition","recordRotated","travelling"]})
    if ctx.round == 1:
        _start(ctx,side,p,patch)
    perks = patch["perks"] if ctx.round == 1 else board.get("perks",{})
    due = query(ctx.catalog, {"op":"opening","round":ctx.round,"perks":perks,
        "tech_loadout":p["tech_loadout"],"surviving_equipments":worn})
    patch["supply"] = board.get("supply",0) + due["income"]
    index = ctx.catalog["index"]["perks"]
    patch["perks"] = {}
    for scope,names in perks.items():
        kept = [name for name in names if index[scope][name]["data"].get("duration") != "round"]
        if kept:
            patch["perks"][scope] = kept
    apply_grants(ctx,side,patch,p,due["grants"])
    p["shop"] = shop(ctx,patch,p["tech_loadout"])
    return p,patch

def open_round(ctx,state):
    shared = dict(state["shared"])
    shared["reinforce"] = dict(shared["reinforce"])
    if ctx.round > shared["max_round"] or any([state[s].get("conceded",False) for s in ["blue","red"]]):
        fail("match already ended")
    if ctx.round == 1:
        ctx.fields(ctx.options if ctx.options != None else {},["blue","red"],"opening")
        _,words = predict(ctx)
        shared["random_state"] = words
    elif ctx.options != None and ctx.options != {}:
        fail("unexpected opening options")
    deal(ctx,shared,state)
    result = {"state":{"shared":shared}}
    for side in ["blue","red"]:
        if state[side].get("reinforce",{}).get("choice") == -1:
            fail("unanswered reinforcement",side)
        p,patch = _player(ctx,side,state[side])
        if "offers" in shared["reinforce"]:
            p["reinforce"] = {"choice":-1}
        result["state"][side] = p
        result[side] = patch
    return result

place = _place
