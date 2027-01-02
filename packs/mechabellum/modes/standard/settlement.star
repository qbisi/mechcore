load("pool_state.star","sequence")

def _units(ctx,board,outcome):
    gains = {}
    for row in sequence(outcome.get("units",[]),"units"):
        ctx.fields(row,["index","exp"],"unit")
        index = ctx.integer(row["index"],"unit.index",0,2147483647)
        if index in gains:
            fail("duplicate experience",index)
        gains[index] = row["exp"]
    units = []
    for u in board.get("units",[]):
        if u.get("recovered",False):
            continue
        if u["index"] in gains:
            thresholds = ctx.rules["units"][u["name"]]["experience"]["upgrade_exp"]
            cap = thresholds[min(u.get("level",1),len(thresholds))-1]
            before = int(u.get("exp","0/0").split("/")[0])
            final = ctx.integer(gains.pop(u["index"]),"unit.exp",before,cap)
            if final > before:
                u = dict(u,exp=str(final)+"/"+str(cap))
        units.append(u)
    if gains:
        fail("unknown formation",gains)
    return units

def _objects(ctx,outcome):
    devices = {}
    tactics = {}
    for group,kind in [("shields","shield"),("interceptors","interceptor"),("missiles","missile"),("oils","oil")]:
        for row in sequence(outcome.get(group,[]),group):
            fields = ["retained"]
            tactic = kind == "oil"
            if tactic:
                fields.append("grid_rows")
            if kind == "shield":
                fields.append("source")
                if row["source"] not in ["battle_skill","contraption"]:
                    fail("invalid shield source")
                tactic = row["source"] == "battle_skill"
            key = "ordinal" if tactic else "index"
            ctx.fields(row,fields+[key],group)
            index = ctx.integer(row[key],key,0,2147483647)
            items = tactics if tactic else devices
            if index in items or type(row.get("retained",True)) != "bool":
                fail("invalid or duplicate result",group,index)
            items[index] = (kind,row)
    return devices,tactics

def _oil(ctx,item,effect,row):
    rows = row.get("grid_rows",{})
    if type(rows) != "dict" or (rows and not row.get("retained",True)):
        fail("invalid oil retention")
    width = item["deployment"]["shape"]["width"] * 2 // 5
    for key,bits in rows.items():
        i = ctx.integer(int(key),"point",0,effect["count"]-1)
        if str(i)!=key or (sequence(bits,"grid_rows") and (len(bits)!=width or not any(bits))):
            fail("invalid oil grid",key)
        for n in bits:
            ctx.integer(n,"mask",0,(1 << width)-1)
    return rows

def _standing(ctx,board,tactics):
    result = []
    for ordinal,entry in enumerate(board.get("tactics",[])):
        name = entry["name"]
        item = ctx.rules["tactics"][name]
        effect = item["effect"]
        if effect["category"] == "shield":
            kind,row = tactics.pop(ordinal,("shield",{}))
            if kind != "shield":
                fail("expected shield",ordinal)
            if row.get("retained",True):
                result.append(entry if "standing" in entry else {"name":name,"standing":{"position":entry["positions"][0]}})
        elif "positions" in entry and effect["category"]=="terrain" and effect["kind"]=="oil" and effect["rounds"]==2 and item["deployment"]["shape"]["type"]=="line":
            kind,row = tactics.pop(ordinal,("oil",{}))
            if kind != "oil":
                fail("expected oil",ordinal)
            rows = _oil(ctx,item,effect,row)
            if row.get("retained",True):
                payload = {"control_points":entry["positions"]}
                if rows:
                    payload["grid_rows"] = rows
                result.append({"name":name,"standing":payload})
    if tactics:
        fail("unknown tactic ordinal",tactics)
    return result

def _survivors(ctx,board,outcome):
    ctx.fields(outcome,["core_damage","units","shields","interceptors","missiles","oils"],"outcome")
    devices,tactics = _objects(ctx,outcome)
    kept = []
    for obj in board.get("contraptions",[]):
        kind,row = devices.pop(obj["index"],(obj["name"],{}))
        if kind != obj["name"]:
            fail("wrong device",obj["index"])
        if row.get("retained",True):
            kept.append(obj)
    if devices:
        fail("unknown device",devices)
    return {"units":_units(ctx,board,outcome),"contraptions":kept,"tactics":_standing(ctx,board,tactics)}

def settle_round(ctx,state):
    sides = ["blue","red"]
    cores = {s:state[s]["reactor_core"] for s in sides}
    conceded = [s for s in sides if state[s].get("conceded",False)]
    winner = None
    patches = {}
    if conceded or ctx.round == 0:
        if ctx.options != None:
            fail("no combat outcome expected")
        if not conceded:
            return {"state":state}
        winner = ["red" if conceded[0]=="blue" else "blue"]
    else:
        ctx.fields(ctx.options,sides,"outcome")
        for side in sides:
            damage = ctx.options[side]
            patches[side] = _survivors(ctx,ctx.board[side],damage)
            cores[side] -= ctx.integer(damage["core_damage"],"outcome."+side+".core_damage",0,2147483647)
        alive = [s for s in sides if cores[s]>0]
        if len(alive)==1:
            winner = alive
        elif not alive or ctx.round >= state["shared"]["max_round"]:
            winner = []
    if winner != None:
        return {"result":{"round":ctx.round,"winner":winner,"blue":{"reactor_core":cores["blue"]},"red":{"reactor_core":cores["red"]}}}
    settled = dict(state)
    for side in sides:
        settled[side] = dict(state[side],reactor_core=cores[side])
    return {"state":settled,"board":patches}
