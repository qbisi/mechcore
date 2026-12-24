# Equipment

An equipment is an item a formation wears, and an equipment ID is also the ID
of the card that grants it: taking card `13030001` adds equipment `13030001`,
and nothing has to be looked up in between. What an item writes onto its unit
is [equipment_effects.md](equipment_effects.md)'s.

## Where the data is

An equipment is a row of `EquipmentGroupData` in `level0`: the plain
`ICommonMechDataChangeDataSource` corrections in `equipmentDatas`, and each
other mechanism in its own list (buff, lifesteal, shield, production line and
the rest). What taking one costs, and the two amounts an equipment can change
rather than a stat (`roundSupply`, `upgradeSupplyChangeValue`), are
[`equipments.*.card`](../../catalogs/README.md), which
`mechcore-tools/python/mct/pack/extract_prices.py` writes; what an ordinary one writes onto its unit
is [`equipments.*.effect`](../../catalogs/README.md),
which `mechcore-tools/python/mct/pack/extract_equipment_effects.py` writes. The card system that deals
one is [reinforce_items.md](reinforce_items.md).

## Wearing one

A unit type can wear equipment when its `CardData.canAddEquipment` is set;
War Factory, Abyss and Mountain's rows do not set it. The native
`CanUseEquipment` check enforces that, a free slot, ownership, and the item's
own target restrictions (`mechType`, `unitID`).

**A formation can wear more than one.** `CardElement` holds a list,
`equipments`, and `CardElement.GetEquipmentSlotCount` is one plus the card's
`UnitDataChangeInt.EquipmentSlotCount`. An officer writes that through
`equipmentCountChangeValue`: Equipment Expansion (`10540`) adds one, so a side
holding it fits two to each formation. Nothing else in a standard match sets
it. The slot is there as soon as the officer is added, and two items write
their corrections as an item and an officer do, each in its own channel. Both a
layout and a match state list each formation's worn items in `equipments`, in
fitting order. The document compiler gives a formation the slot count above
from the side's officers.

**Two of one item may be worn, and both count.** `CanUseEquipment` asks that
the item is in stock and worn by nobody, that the formation has a free slot, that
the side holds the formation and that the item may target it; it never compares
the item with what the formation already wears. The two are two modifiers of the
formation's data set, which sums every integer it holds but its level.

That is what an Enhancement Module's `upgradeSupplyChangeValue` of −100 does to
the price of the formation's next level. `CardElement.GetUpgradeSupply` takes the
level's price, scales it by the set's `UpGradeSupplyRate` and adds its
`UpGradeSupplyChangeValue`, the officers' and every worn item's together, then
floors the result at zero once. Two modules take 200 off a Fortress's 200, and
the level is free; no level is ever paid back.

## Names

See [`docs/terminology/equipment.md`](../terminology/equipment.md) for the generated ID, English/Chinese name, and document name table.

## Evidence

### Recorded

- Under Equipment Expansion a Marksman wears two items, and each writes its
  correction in its own channel, as an item and an officer do:
  `tests/equipment/`.

### Read

- A unit type wears equipment only if its card allows it:
  `CardData.canAddEquipment`.
- Fitting checks the card, a free slot, ownership and the item's own targets:
  `EquipmentManager.CanUseEquipment`.
- A formation holds a list of items, and its slots are one plus its
  `EquipmentSlotCount`: `CardElement.equipments`,
  `CardElement.GetEquipmentSlotCount`.
- An officer adds slots: `OfficerData.equipmentCountChangeValue`.
- Fitting never compares an item with what the formation already wears:
  `EquipmentManager.CanUseEquipment`, `CardElement.CanAddEquipment`.
- A formation's data set sums every integer but its level, which keeps the
  largest: `CardElement.CardElement`, `DataIntGroup.Refresh`,
  `DataIntSingleMax.Refresh`, `UnitDataChangeInt.Level`.
- The next level's price is the level price, scaled by the rate and corrected
  by the summed value, floored at zero: `CardElement.GetUpgradeSupply`,
  `UnitDataChangeInt.UpGradeSupplyChangeValue`,
  `UnitDataChangeInt.UpGradeSupplyRate`.

### Not established

- **Two items of the same kind on one formation in a recording.** That they may
  be fitted and that two Enhancement Modules stack on the level price are read,
  not recorded; no replay holds a formation wearing two items.
- **An item that is not an ordinary correction** worn beside another: a
  production line, a shield or a buff in a second slot is not recorded.
