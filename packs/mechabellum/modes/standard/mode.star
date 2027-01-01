load("economy.star", _init_economy = "configure")
load("opening.star", _init_opening = "configure")
load("reinforcements.star", _init_reinforcements = "configure")
load("pool.star", _init_pool = "initialize", _refresh = "refresh", _eligible = "eligible_cards", _choose = "on_choose")

def initialize(mode):
    _init_economy(mode)
    _init_opening(mode)
    _init_reinforcements(mode)
    _init_pool(mode.catalog)

refresh = _refresh
eligible_cards = _eligible
on_choose = _choose
