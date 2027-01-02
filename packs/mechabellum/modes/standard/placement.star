load("pool_state.star","scenario")

def world(ctx):
    return ctx.rules["maps"][scenario(ctx)["map"]]

def _bounds(ctx,region):
    x,y = region["x"],region["y"]
    right,top = x+region["width"],y+region["height"]
    return [-right,-top,-x,-y] if ctx.slot=="red" else [x,y,right,top]

def _inside(bounds,pos,w,d):
    x,y = pos["x"],pos["y"]
    return bounds[0]+w <= x and x <= bounds[2]-w and bounds[1]+d <= y and y <= bounds[3]-d

def region(ctx,pos):
    m = world(ctx)
    seat = ctx.slot
    for key in m["slots"][seat]["regions"]:
        if _inside(_bounds(ctx,m["regions"][key]),pos,0,0):
            return key
    fail("outside deployment territory",pos)

def _size(f,flip=False):
    return (f["depth"]//2,f["width"]//2) if flip else (f["width"]//2,f["depth"]//2)

def _free(pos,w,d,other,size):
    if abs(pos["x"]-other["x"]) < w+size[0] and abs(pos["y"]-other["y"]) < d+size[1]:
        fail("occupied deployment position",pos)

def _fits(ctx,pos,key,f,flip,skip):
    m = world(ctx)
    board = ctx.board[ctx.slot]
    w,d = _size(f,flip)
    if (pos["x"]-w)%10 or (pos["y"]-d)%10 or not _inside(_bounds(ctx,m["regions"][key]),pos,w,d):
        fail("off grid or outside region",pos)
    flank = m["regions"][key]["type"]=="flank"
    if flank and ctx.round < 2:
        fail("flank closed")
    for u in board.get("units",[]):
        if u["index"]==skip or u.get("recovered",False) or region(ctx,u["position"])!=key:
            continue
        size = _size(ctx.rules["units"][u["name"]]["formation"]["footprint"],u.get("rotated",False)!=flank)
        _free(pos,w,d,u["position"],size)
    for category,defs in [("constructions","structures"),("contraptions","contraptions")]:
        for obj in board.get(category,[]):
            footprint = ctx.rules[defs][obj["name"]].get("footprint")
            if footprint and region(ctx,obj["position"])==key:
                _free(pos,w,d,obj["position"],_size(footprint))
    if not flank:
        sign = -1 if ctx.slot == "red" else 1
        for s in m["structures"].values():
            if s["slot"] == ctx.slot:
                _free(pos,w,d,{"x":sign*s["x"],"y":sign*s["y"]},_size(ctx.rules["structures"][s["type"]]["footprint"]))

def position(ctx,u,pos,rotated):
    key = region(ctx,pos)
    flank = world(ctx)["regions"][key]["type"]=="flank"
    size = ctx.rules["units"][u["name"]]["formation"]["footprint"]
    _fits(ctx,pos,key,size,rotated!=flank,u["index"])
    if "position" not in u or region(ctx,u["position"])!=key:
        if flank:
            u["travelling"] = True
        else:
            u.pop("travelling",None)
    if u.get("source","legacy") == "legacy":
        for key,original,current in [("recordPosition",u["position"],pos),("recordRotated",u.get("rotated",False),rotated)]:
            value = u.pop(key,original)
            if value != current:
                u[key] = value
    u["position"] = pos
    if rotated:
        u["rotated"] = True
    else:
        u.pop("rotated",None)

def device(ctx,spec,pos):
    key = region(ctx,pos)
    entry = world(ctx)["regions"][key]
    if "footprint" in spec:
        _fits(ctx,pos,key,spec["footprint"],False,None)
    else:
        r = spec.get("radius",0)
        if entry["type"]!="main" or not _inside(_bounds(ctx,entry),pos,r,r):
            fail("device outside main region")

def project_area(ctx,side,deployment,points):
    m = world(ctx)
    regions = m["regions"].values()
    bounds = [min([r["x"] for r in regions]),min([r["y"] for r in regions]),
              max([r["x"]+r["width"] for r in regions]),max([r["y"]+r["height"] for r in regions])]
    slot = side
    sign = 1 if side=="blue" else -1
    if sign == -1:
        bounds = [-bounds[2],-bounds[3],-bounds[0],-bounds[1]]
    enemies = [[sign*s["x"],sign*s["y"]] for s in m["structures"].values() if s["slot"]!=slot]
    return ctx.area(deployment,points,bounds,enemies)
