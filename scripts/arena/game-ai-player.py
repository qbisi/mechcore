#!/usr/bin/env python3
"""A pack-driven heuristic reference opponent for `mechcore arena` and `mechcore solve`.

    mechcore --pack ./packs/my-pack arena new \
        --bot blue='python3 scripts/arena/game-ai-player.py --seed 1' \
        --bot red='python3 scripts/arena/random-player.py --seed 2' > m.yaml

Communicates over bidirectional JSON-RPC 2.0 JSON Lines using only the Python 3
standard library.

Its random seed comes from `--seed`, independently of the match's player
seed; when omitted, Python initializes it from system randomness. Static unit,
blueprint, and commander-skill metadata is fetched directly from the host's
`rules` JSON-RPC endpoint so installed packages, `.zip` archives, and
ephemeral dependency closures always stay aligned with the engine.

This bot is a lightweight rule-driven reference opponent over the JSON-RPC
request stream: commander-skill deployments are skipped and legality is
delegated to `act` dry-runs, as in `random-player.py`.

Each round:

- the opening takes a random offer;
- a reinforcement card is drawn among non-commander-skill offers (excluding
  any `--shun-equipment` items), falling back to the decline refund;
- shopping: an unlock with probability `min(1, w/100)`, one purchase, then up
  to 20 actions drawn by weight among buying, researching, upgrading a unit
  whose experience bar is full, fitting equipment and activating a blueprint,
  each weight moving linearly from its first-round to its tenth-round value;
- units the round brought that it did not buy are moved beside older ones,
  keeping long-range units (main weapon `range >= 100`) behind the front line;
- from round 2 (with probability 0.3 there, always later) one or two units
  that may move are sent to the flank the other side holds more of.

A unit type is drawn by its cost: up to 100 weighs `30 - 5R`, up to 200
`18 - 2R` and dearer ones `5R - 10`, so cheap units early and dear ones late.
A side with nothing that hits air facing flyers buys only what does.
"""

import argparse
from bot_round import serve
import os
import random
import sys

# The side's own half, in its own coordinates, its territory toward
# negative y; the board refuses what does not fit and a nearby place is tried.
X_MIN, X_MAX, Y_MIN, Y_MAX = -200, 200, -260, -60
CENTRE = ((X_MIN + X_MAX) // 2, (Y_MIN + Y_MAX) // 2)
WIDTH, HEIGHT = X_MAX - X_MIN, Y_MAX - Y_MIN

# Units whose main weapon has range >= BACK_LINE_MIN_RANGE are kept behind the front line.
BACK_LINE_MIN_RANGE = 100
# Optional equipment slugs the bot avoids (empty by default; override via --shun-equipment).
DEFAULT_SHUNNED_EQUIPMENT = frozenset()
# The weighted actions of the shopping controller: first-round and
# tenth-round weights.
WEIGHTS = {
    "buy": (80, 20),
    "research": (20, 60),
    "upgrade": (20, 50),
    "equip": (10, 80),
    "blueprint": (0, 30),
}
UNLOCK_WEIGHTS = (60, 0)
MAX_ROUND = 10
SHOPPING_STEPS = 20


def _hits_air(targets):
    if isinstance(targets, str):
        return targets in ("air", "both")
    if isinstance(targets, dict):
        return bool(targets.get("air"))
    return False


def _main_weapon_targeting(spec):
    """Extract `(targets, range)` from flattened `main_weapon` or fallback `skill_slots`."""
    weapon = spec.get("main_weapon")
    if isinstance(weapon, dict) and "targets" in weapon:
        return weapon["targets"], weapon.get("range", 0)
    slots = spec.get("skill_slots") or {}
    main_slot = slots.get("main")
    if main_slot is None:
        for slot in slots.values():
            scheduling = slot.get("scheduling")
            if scheduling == "primary" or (
                isinstance(scheduling, dict) and scheduling.get("kind") == "primary"
            ):
                main_slot = slot
                break
    if not isinstance(main_slot, dict):
        raise KeyError("missing main_weapon / primary skill_slots entry")
    if "targets" in main_slot:
        return main_slot["targets"], main_slot.get("range", 0)
    targeting = main_slot["skill"]["targeting"]
    return targeting["targets"], targeting.get("range", 0)


def catalogue(rules):
    """Each deployable unit type's price, footprint, domain, air targeting, and back-line role."""
    units = {}
    for name, spec in rules["units"].items():
        if not spec.get("deployable") or "price" not in spec:
            continue
        fp = spec["formation"]["footprint"]
        targets, attack_range = _main_weapon_targeting(spec)
        units[name] = {
            "supply": spec["price"]["supply"],
            "width": int(round(fp["width"])),
            "depth": int(round(fp["depth"])),
            "air": spec["domain"] == "air",
            "hits_air": _hits_air(targets),
            "back_line": float(attack_range) >= BACK_LINE_MIN_RANGE,
        }
    return units


def blueprints(cat):
    """The facility upgrades that grant stat effects rather than a tactic, in slug order."""
    out = []
    for structure in cat.get("structures", {}).values():
        if structure.get("kind") != "tower":
            continue
        for name, spec in structure.get("perks", {}).items():
            if spec.get("template") == "blueprint" and spec.get("effects"):
                out.append(name)
    return sorted(out)


def decision_state(view):
    return view["state"]


class Player:
    def __init__(self, seed, shunned_equipment=DEFAULT_SHUNNED_EQUIPMENT):
        self.draw = random.Random(seed)
        self.units = None
        self.blueprints = None
        self.skills = None
        self.shunned_equipment = set(shunned_equipment)

    def ensure_rules(self, problem):
        if self.units is not None:
            return
        reply = problem.ask("rules", {})
        if "error" in reply:
            raise RuntimeError(f"rules RPC failed: {reply['error']}")
        rules = reply["result"]
        self.units = catalogue(rules)
        self.blueprints = blueprints(rules)
        self.skills = set(rules.get("tactics", {}).keys())

    # The stream.

    def take(self, decision):
        before = {u["index"] for u in self.position.get("units", [])}
        state = self.problem.try_action(decision, keep=True)
        if state is None:
            return None
        self.position = state[self.side]
        self.seen["state"][self.side] = self.position
        created = {u["index"] for u in self.position.get("units", [])} - before
        if decision["type"] == "buy_unit":
            self.bought.update(created)
        else:
            self.arrived.update(created)
        return state

    def legal(self, decision):
        return self.problem.try_action(decision) is not None

    def view(self):
        return self.position

    # The opening.

    def opening(self, view):
        offers = view["state"][self.side]["mode_state"]["offers"]
        pick = self.draw.randrange(len(offers))
        self.problem.actions.append({
            "type": "choose_advance_team",
            "index": pick,
            "name": offers[pick]["team"],
            "specialist": offers[pick]["specialist"],
        })

    # A deployment round.

    def deploy(self, view):
        self.round = view["round"]
        self.seen = view
        position = self.position = decision_state(view)[self.side]
        self.old = {unit["index"] for unit in position.get("units", [])}
        self.bought = set()
        self.arrived = set()
        self.reinforce(view)
        self.shop()
        self.settle_arrivals()
        if self.round >= 3 or (self.round == 2 and self.draw.random() < 0.3):
            self.defend()

    def reinforce(self, view):
        offers = decision_state(view).get("mode_state", {}).get("reinforce", {}).get("offers") or []
        if not offers:
            return
        cards = []
        for index, offer in enumerate(offers[:-1]):
            name = offer["name"]
            if name in self.skills or name in self.shunned_equipment:
                continue
            decision = {"type": "choose_reinforce_item", "index": index, "name": name}
            if "scope" in offer:
                decision["scope"] = offer["scope"]
            if self.legal(decision):
                cards.append(decision)
        decline = {"type": "choose_reinforce_item", "index": len(offers) - 1,
                   "name": offers[-1]["name"]}
        self.take(self.draw.choice(cards) if cards else decline)

    def weight(self, start_end, executed, most):
        start, end = start_end
        progress = min((self.round - 1) / MAX_ROUND, 1)
        weight = start + progress * (end - start)
        if most > 0:
            weight += start + min(executed / most, 1) * (end - start)
        return int(weight)

    def shop(self):
        if self.draw.randrange(100) < self.weight(UNLOCK_WEIGHTS, 0, 1):
            self.unlock()
        self.buy()
        executed = {action: 0 for action in WEIGHTS}
        done = set()
        for _ in range(SHOPPING_STEPS):
            choices = [(action, self.weight(WEIGHTS[action], executed[action],
                                            1 if action == "blueprint" else SHOPPING_STEPS))
                       for action in WEIGHTS if action not in done]
            choices = [(action, weight) for action, weight in choices if weight > 0]
            if not choices:
                return
            action = self.draw.choices([a for a, _ in choices], [w for _, w in choices])[0]
            executed[action] += 1
            if not getattr(self, action)():
                done.add(action)

    # Shopping actions; each answers whether it took a decision.

    def counts(self):
        position = self.view()
        other = decision_state(self.seen)["red" if self.side == "blue" else "blue"]
        flyers = sum(1 for unit in other.get("units", [])
                     if self.units.get(unit["name"], {}).get("air"))
        anti_air = sum(1 for unit in position.get("units", [])
                       if self.units.get(unit["name"], {}).get("hits_air"))
        return position, flyers, anti_air

    def target(self, names, flyers, anti_air):
        """The recruitment target among `names`, by cost and the air threat."""
        names = [name for name in names if name in self.units]
        if anti_air == 0 and flyers > 0:
            only = [name for name in names if self.units[name]["hits_air"]]
            names = only or names
        elif anti_air < flyers:
            names = names + [name for name in names if self.units[name]["hits_air"]
                             and self.draw.randrange(flyers) < flyers - anti_air]
        weights = []
        for name in names:
            cost = self.units[name]["supply"]
            band = (30 - 5 * self.round if cost <= 100
                    else 18 - 2 * self.round if cost <= 200
                    else 5 * self.round - 10)
            weights.append(max(band, 0))
        if not names:
            return None
        if sum(weights) == 0:
            return self.draw.choice(names)
        return self.draw.choices(names, weights)[0]

    def unlock(self):
        position, flyers, anti_air = self.counts()
        unlocked = set(position["mode_state"].get("unlocked_units", []))
        locked = [name for name in self.units if name not in unlocked
                  and self.legal({"type": "unlock_unit", "name": name})]
        name = self.target(locked, flyers, anti_air)
        return name is not None and self.take({"type": "unlock_unit", "name": name}) is not None

    def buy(self):
        position, flyers, anti_air = self.counts()
        supply = position.get("supply", 0)
        names = [name for name in position["mode_state"].get("unlocked_units", [])
                 if self.units.get(name, {}).get("supply", supply + 1) <= supply]
        name = self.target(names, flyers, anti_air)
        if name is None:
            return False
        for place in self.places(name, position):
            decision = {"type": "buy_unit", "name": name, "position": place}
            if self.legal(decision):
                return self.take(decision) is not None
        return False

    def research(self):
        position = self.view()
        loadout = position["mode_state"].get("tech_loadout") or {}
        held = {unit: set(techs) for unit, techs in (position.get("perks") or {}).items()}
        types = {}
        for unit in position.get("units", []):
            types[unit["name"]] = types.get(unit["name"], 0) + 1
        candidates, weights = [], []
        for name, count in types.items():
            if count < 2 and self.round == 1:
                continue
            techs = [tech for tech in loadout.get(name, []) if tech not in held.get(name, set())
                     and self.legal({"type": "purchase_perk", "scope": name, "name": tech})]
            if techs:
                candidates.append((name, techs))
                weights.append(30 * self.round if count < 2
                               else max(4 * count - 2 * len(held.get(name, set())), 1))
        if not candidates:
            return False
        name, techs = self.draw.choices(candidates, weights)[0]
        return self.take({"type": "purchase_perk", "scope": name,
                          "name": self.draw.choice(techs)}) is not None

    def upgrade(self):
        position = self.view()
        units = [unit for unit in position.get("units", [])
                 if self.full(unit) and self.legal({"type": "upgrade_unit", "index": unit["index"]})]
        if not units:
            return False
        unit = self.draw.choice(units)
        return self.take({"type": "upgrade_unit", "index": unit["index"]}) is not None

    @staticmethod
    def full(unit):
        exp = unit.get("exp")
        if not exp:
            return False
        have, need = (int(part) for part in exp.split("/"))
        return have >= need

    def equip(self):
        position = self.view()
        items = [item for item in position["mode_state"].get("equipments", []) or []
                 if item not in self.shunned_equipment]
        self.draw.shuffle(items)
        for item in items:
            for unit in position.get("units", []):
                decision = {"type": "use_equipment", "name": item, "index": unit["index"]}
                if self.legal(decision):
                    return self.take(decision) is not None
        return False

    def blueprint(self):
        names = [name for name in self.blueprints
                 if self.legal({"type": "purchase_perk", "name": name})]
        if not names:
            return False
        return self.take({"type": "purchase_perk",
                          "name": self.draw.choice(names)}) is not None

    # Placement.

    def places(self, name, position):
        """Places to try for a formation of `name`, the preferred one first."""
        unit = self.units[name]
        old = [u for u in position.get("units", []) if u["index"] in self.old]
        if old:
            near = self.draw.choice(old)
            x = near["position"]["x"] + self.draw.uniform(-2, 2) * unit["width"]
            y = near["position"]["y"] + self.draw.uniform(-2, 2) * unit["depth"]
            if unit["back_line"]:
                front = max(u["position"]["y"] for u in position.get("units", []))
                if y > front:
                    y = front - unit["depth"] - self.draw.randrange(3 * unit["depth"])
        else:
            x = CENTRE[0] + self.draw.uniform(-0.5, 0.5) * WIDTH
            y = CENTRE[1] + self.draw.uniform(-0.5, 0.5) * HEIGHT
        x0, y0 = self.snap(x, unit["width"], X_MIN, X_MAX), self.snap(y, unit["depth"], Y_MIN, Y_MAX)
        seen = set()
        for ring in range(0, 12):
            for dx in range(-ring, ring + 1):
                for dy in range(-ring, ring + 1):
                    if max(abs(dx), abs(dy)) != ring:
                        continue
                    place = (self.snap(x0 + 10 * dx, unit["width"], X_MIN, X_MAX),
                             self.snap(y0 + 10 * dy, unit["depth"], Y_MIN, Y_MAX))
                    if place not in seen:
                        seen.add(place)
                        yield {"x": place[0], "y": place[1]}

    @staticmethod
    def snap(value, size, low, high):
        """The grid point nearest `value` a formation of `size` stands on."""
        offset = 5 if (size // 10) % 2 else 0
        value = min(max(value, low + size / 2), high - size / 2)
        return int(round((value - offset) / 10) * 10 + offset)

    def settle_arrivals(self):
        position = self.view()
        for unit in position.get("units", []):
            if unit["index"] in self.arrived and unit["index"] not in self.bought:
                for place in self.places(unit["name"], position):
                    decision = {"type": "move_unit", "index": unit["index"], "position": place}
                    if self.legal(decision):
                        self.take(decision)
                        break

    def defend(self):
        position = self.view()
        other = decision_state(self.seen)["red" if self.side == "blue" else "blue"]
        # The other side's left, its own negative x, faces this side's positive x.
        left = sum(1 for unit in other.get("units", []) if unit["position"]["x"] > 0)
        right = sum(1 for unit in other.get("units", []) if unit["position"]["x"] < 0)
        toward_left = self.draw.random() < (0.5 if left == right else left / (left + right))
        x = CENTRE[0] + (-WIDTH // 4 if toward_left else WIDTH // 4)
        x += self.draw.uniform(-0.5, 0.5) * WIDTH / 8
        y = CENTRE[1] + self.draw.uniform(-0.5, 0.5) * HEIGHT / 16
        movable = [unit for unit in position.get("units", []) if unit["index"] not in self.bought
                   and self.legal({"type": "move_unit", "index": unit["index"],
                                   "position": unit["position"]})]
        self.draw.shuffle(movable)
        for unit in movable[:self.draw.randint(1, 2)]:
            size = self.units.get(unit["name"], {"width": 20, "depth": 20})
            for dx in range(0, 60, 10):
                place = {"x": self.snap(x + dx, size["width"], X_MIN, X_MAX),
                         "y": self.snap(y, size["depth"], Y_MIN, Y_MAX)}
                decision = {"type": "move_unit", "index": unit["index"], "position": place}
                if self.legal(decision):
                    self.take(decision)
                    break

    # The match.

    def solve_round(self, problem):
        self.ensure_rules(problem)
        self.problem = problem
        self.side = problem.side
        view = {"state": dict(problem.state), "round": problem.number}
        if problem.number:
            self.deploy(view)
        else:
            self.opening(view)

    def play(self):
        serve("game-ai", self.solve_round)
        return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--seed", type=int, help="the bot's random seed; independent of the player seed, random when omitted")
    parser.add_argument(
        "--shun-equipment",
        action="append",
        default=[],
        help="equipment slug to avoid picking or equipping (repeatable)",
    )
    args = parser.parse_args()
    env_shun = [
        item.strip()
        for item in os.environ.get("MECHCORE_AI_SHUN_EQUIPMENT", "").split(",")
        if item.strip()
    ]
    shunned = set(DEFAULT_SHUNNED_EQUIPMENT) | set(env_shun) | set(args.shun_equipment)
    return Player(args.seed, shunned_equipment=shunned).play()


if __name__ == "__main__":
    sys.exit(main())
