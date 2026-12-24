# Officers

An officer is what a layout or a state lists under `officers`, named by the
snake case of its English name in [`officers`](../../catalogs/README.md).
It is a row of `ConfigDataContainer.officerDatas`.

## What an officer is

An officer ID is also the ID of the card that grants it, so taking card `20023`
adds officer `20023`. [reinforce_items.md](reinforce_items.md) explains the
card system that deals one.

An officer may grant a commander skill, equipment, or a squad of units, but
those are not additional `officers` entries. The skills are `CommanderSkillData`
IDs, a separate ID space that `battle_skills` uses. An officer hands out what
it hands out in each round its `activeRound` lists: an absolute round, not one
counted from its arrival. An officer that lists no round hands out as it is
taken: the Mass-produced equipment officers (`10524` to `10526`) put their
three items into the inventory the moment the card is chosen.

Secondary Equipment Expert (`10015`), an opening specialist, lists every round
and hands out **one** of its four items each time, not all four. The item is
drawn from the side's own stream, `Player.random`, which the player's seed
starts and nothing else in a standard match draws from, so the stream stands
one value further on for every round the side has held the officer. An item
the side does not fit stays in its inventory.

Where its effects live:

- [`officers.*.economy`](../../catalogs/README.md): what it does to a
  ledger, a discount and the units it applies to, an income, and the skills,
  equipment and opening squad it hands out. Supply grants for unit rounds
  are in `supply_reinforcement_officers`. `mechcore-tools/python/mct/pack/extract_prices.py`
  extracts both.
- [`officers.*.effect`](../../catalogs/README.md): the
  corrections it writes onto units in a fight, which
  [officer_effects.md](officer_effects.md) explains. Chain blueprint
  corrections live in `blueprints.*.officer_effect`.
  `mechcore-tools/python/mct/pack/extract_officer_effects.py` writes it.
- [`reinforcements`](../../catalogs/README.md): when the
  pool may deal it, its level, group and appear condition, which
  [reinforcements.md](reinforcements.md) explains.

## Kinds

- **Opening specialists** are the officers whose `scope` is 2: a side picks one
  as its opening in round 0. `officers.*.opening_reactor_core` holds their
  core adjustments and [`advance_teams`](../../catalogs/README.md) holds the unit teams.
- **Reinforcement officers** have `scope` 1 and are dealt by the pool.
- **Unit modifications** are reinforcement officers with a positive `typeID`,
  one group per unit: the pool holds one representative per group and swaps it
  for another of the group when its appear condition fails, which for them is
  `SupplyPercent`.
- **Research Center levels** `20300`, `20301`, `20310` and `20311` are owned by
  the `blueprints` field; a document states them there and never in
  `officers`.

- **Unit round supplies** `50008` to `50013` are what a unit round pays a side
  that declines its offer, `UnitReinforceRoundPool.supplyReinforceID`; they
  carry `granted_supply` and are not named.

No other officer reaches a standard 1v1 side. `officerDatas` holds more, test
data, Interstellar Expedition's and rows no standard pool deals, and they are
in no table and not named: a layout cannot hold one.

## Additional Deployment Slot

Additional Deployment Slot, `10004`, raises the purchases a round allows by
one, in the round it is taken and in every round after, since the side keeps
the officer. A round opens with two purchases plus one per copy held.

## Equipment Expansion

Equipment Expansion, `10540`, sets `equipmentCountChangeValue` to 1, which
raises every formation's equipment slots from one to two
([equipment.md](equipment.md)).

## Names

See [`docs/terminology/officers.md`](../terminology/officers.md) for the generated ID, English/Chinese name, and document name table.

## Evidence

### Recorded

- Equipment Expansion gives a formation a second slot, and each of its two items
  writes: `tests/equipment/`.

### Replayed

- A Mass-produced equipment officer's three items are in the inventory from the
  decision that took it, and can be fitted in the same round:
  `mct corpus verify`.
- Secondary Equipment Expert hands out one item a round, the one its side's
  stream draws: `mct corpus verify`.
- A side's own stream is where its seed puts it, advanced once for every
  hand-out an earlier round drew, on every round of every replay; conversion
  refuses a replay where it is not: `mct corpus verify`.
- An officer card taken puts its own ID into the side's officers:
  `mct corpus verify`.

### Read

- An officer hands out what it hands out in a round its `activeRound` lists,
  the match's round and not one counted from its arrival:
  `OfficerSystem.ActiveOfficerEffect`, `OfficerData.IsActiveRound`,
  `OfficerData.activeRound`.
- An officer that lists no round hands out when it is added with every effect,
  which is how a chosen card adds it and not how a snapshot restores it:
  `SystemOfficerController.PerformOfficerEffect`,
  `OfficerData.IsActiveRoundEmpty`, `ReinforcementSystem.AddReinforceItem`,
  `OfficerEffectMask.All`.
- An officer that draws hands out one of its items, drawn from the player's
  stream: `SystemOfficerController.PerformOfficerRoundEffect`,
  `OfficerData.randomEquipment`, `Player.random`.
- The player's stream is seeded once, from the seed the player was created
  with: `Player.Init`, `Player.RefreshRandom`, `RanState.math_randomseed`.
- A unit modification's group is its `typeID`: `OfficerData.typeID`.
- Equipment Expansion writes a slot: `OfficerData.equipmentCountChangeValue`.

### Not established

- **Additional Deployment Slot's purchase.** Every round opening in another
  version's corpus held two purchases plus one per copy held. No match of this
  version's corpus takes it, and the code that counts a round's purchases is
  not read.
- **How a draw picks among the items.** `RandomElementSync` is generic and its
  body is not readable in the dump; the pick is written as the stream's range
  draw over the list, and with four items every masked projection agrees, so
  the corpus cannot separate them.
- **The player seed a Training Ground match runs under.** An installed match
  with the officer draws from whatever stream the Training Ground starts, not
  the recorded one.
