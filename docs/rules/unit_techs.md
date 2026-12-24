# Units and their technologies

A unit is a `ConfigDataContainer.cardDatas` row and the `mechDatas` row its
`mechID` names. Its technologies are the IDs its card lists in `technologies`,
each a row of one of `TechnologyGroupData`'s lists in `level0`.

## Naming and applying

A layout or a state names a unit by the snake case of its official English
name, which the document crate's unit catalog carries, and names its
technologies under it in `techs` by the name
[`technologies`](../../catalogs/README.md) gives each.

A technology belongs to the unit whose card lists it. Reading the owner off the
end of an ID is a rule of thumb that fails on some (`1106` is Melting Point's,
`503101` Vortex's); [`technologies`](../../catalogs/README.md)
and the terminology tables group by the card.

## Prices

[`technologies`](../../catalogs/README.md) gives each technology's
own `supply`, and [`units.*.price`](../../catalogs/README.md) what
a unit costs to buy, to unlock and to raise one level; `mechcore-tools/python/mct/pack/extract_prices.py`
writes both. What researching one costs in a match is
`UnitUtility.CalculateUpgradeTechnologyCost`: its own supply plus the number of
the unit's technologies already active times a step, the unit's positive
`techUpgradeIncreaseSupplyPerCount` or the match-wide
`Config.upgradeTechnologyCostIncreaseDelta` otherwise, capped by a positive
`techUpgradeMaxSupplyLimit`. [`constants.economy`](../../catalogs/README.md)
carries the step. The sum also takes the technology's own
`PlayerDataChangeInt.Supply`, which no standard officer writes.

A card's `defaultTechnologies` are what a new account may unlock without
paying, an account rule rather than a match one; nothing here uses them.

What a technology writes onto its unit's numbers is
[technology_effects.md](technology_effects.md).

## Units and Technologies

See [`docs/terminology/units.md`](../terminology/units.md) and
[`docs/terminology/technologies.md`](../terminology/technologies.md) for the
generated ID, English/Chinese name, and document name tables.

## Evidence

### Recorded

- A technology a layout names under its unit is active in the fight, alone and
  beside an officer's correction to the same number:
  `tests/modifier/`.

### Read

- A unit is its card and the mech row the card names, and its technologies are
  the card's list: `CardData.mechID`, `CardData.technologies`.
- Researching costs the technology's own supply plus a step per technology
  already active, capped: `UnitUtility.CalculateUpgradeTechnologyCost`,
  `CardData.techUpgradeIncreaseSupplyPerCount`,
  `CardData.techUpgradeMaxSupplyLimit`,
  `Config.upgradeTechnologyCostIncreaseDelta`.

### Not established

- **That `defaultTechnologies` is an account rule.** No match code read here
  reads `CardData.defaultTechnologies`, and what does is not traced.
- **A research's price in a match.** The formula is read; no pin under `tests/`
  checks a paid price against it.
