load("advance.star",_predict="predict",_buildings="buildings")
load("pool_state.star", _scenario="scenario")
load("settlement.star",_settle="settle_round")
load("placement.star", _region="region")
load("decisions.star", _register_actions="register_actions", _finish="finish_actions", _merge="merge_shared")
load("state.star", _shop="shop", _decode="decode_state", _encode="encode_state", _check="validate_state")
load("grants.star", _open="open_round")
load("catalog.star", _build = "build", _query = "query", _validate = "validate")
load("economy.star", _economy = "configure")
load("opening.star", _opening = "configure")
load("reinforcements.star", _reinforcements = "configure")
load("pool.star", _pool = "configure")

def initialize(mode):
    index = _build(mode.rules)
    settings = {}
    for name, configure in [("economy", _economy), ("opening", _opening), ("reinforcements", _reinforcements), ("pool", _pool)]:
        settings[name] = configure(mode.rules, index)
    _validate(index, settings, mode.rules)
    for name, value in settings.items():
        mode.register(name, value)
    mode.register("index", index)
    _register_actions(mode)

movement_region = _region
finish_actions = _finish
merge_shared = _merge

query = _query
decode_state = _decode
encode_state = _encode
validate_state = _check
open_round = _open
settle_round = _settle

def battle_map(ctx, state):
    if not ctx.round or any([state[s].get("conceded", False) for s in ["blue","red"]]):
        return None
    return _scenario(ctx)["map"]

# SplitMix64 is independent of the shared offer stream.
def _seed_word(seed, i):
    mask = 18446744073709551615
    x = (seed + 11400714819323198485 * (i+1)) & mask
    x = ((x ^ (x >> 30)) * 13787848793156543929) & mask
    x = ((x ^ (x >> 27)) * 10723151780598845931) & mask
    return x ^ (x >> 31)

def create_match(ctx, options):
    ctx.fields(options,["max_round","reinforce","tech_loadout"],"options")
    shared = dict(options)
    loadout = shared.pop("tech_loadout","full")
    selected = ctx.map
    if selected == None:
        draws = ["railway_town","forest_eye","forest_eye","training_base","railway_town","railway_town"]
        index = _seed_word(ctx.seed,0) % len(draws)
        selected = draws[index]
        if index == 2 and "max_round" not in shared:
            shared["max_round"] = 13
    header = {"source":"simulator","map":selected,"mode_state":shared}
    for slot in ["blue","red"]:
        header[slot] = {"name":slot,"mode_state":{"tech_loadout":loadout}}
    return header

def initial_state(ctx, header):
    offers,_ = _predict(ctx)
    cores = _scenario(ctx).get("core_hp",ctx.catalog["opening"]["scenario_defaults"]["core_hp"])
    state = {"kind":"state","round":0}
    for i,slot in enumerate(["blue","red"]):
        word = _seed_word(ctx.seed,i+(1 if ctx.options["random_map"] else 0))
        player = {"seed":max(1,word%2147483647),"offers":offers[slot],"reactor_core":cores[i%len(cores)]}
        state[slot] = {"next_index":{"unit":0,"contraption":0},"constructions":_buildings(ctx,slot),"mode_state":player}
    return state

def decision_policy(ctx, state):
    if "failure" in ctx.options:
        return [{"type":"concede"}] if ctx.round else None
    for slot in ["blue","red"]:
        p = state[slot]
        if ctx.round:
            board = ctx.board[slot]
            if p["shop"] != _shop(ctx,board,p["tech_loadout"]) or any(["release" in t or "target" in t for t in p["tactics"]]):
                return False
            for name in board.get("perks",{}).get("global",[]):
                if ctx.rules["perks"]["global"][name].get("template") == "tower_skill":
                    return False
        if p.get("conceded") or "advance_choice" in p or p.get("reinforce",{}).get("choice",-1) != -1:
            return False
    return True
