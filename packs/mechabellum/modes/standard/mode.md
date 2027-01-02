# Mechabellum Standard Mode Rules

## Scope

[The mode entry point](mode.star) defines `standard`, a two-player match with advance teams, buildings and reactor damage. These rules describe player decisions and persistent state. A standalone combat layout needs no shop, card pool, skill panel or script. The map template `standard_1v1` describes physical slots and deployment space.

## Match configuration and opening

The match header selects `mode: standard`, a physical `map` such as `training_base`, and a shared `seed`. Header `mode_state` holds `max_round` (positive, default 40) and `reinforce.enabled` (default true). Each player's header `mode_state.tech_loadout` is `full` (expanded as the complete mapping) or a map from unit type to allowed technologies. Reject duplicate entries, unknown units and technologies belonging to another type. An omitted type in an explicit map allows no research. Variants do not consume research slots.

The map declares `blue` facing north and `red` facing south. Each slot owns its board, economy, perks and decisions. Resolve placement through the slot's regions and facing. Assign each slot to the combat team of the same name. The compact layout omits both redundant team fields. The `team` inside an opening offer identifies an advance team and has no bearing on combat allegiance.

Creation options are `max_round` and `base_core` (positive integers), `reinforce` and `full_tech` (booleans). The default base core is 4500 before opening adjustments. Reinforcements are enabled and the standard loadout applies unless overridden. Persist the resulting configuration in the header and opening state. A short tournament on `forest_eye` uses `mode_state.max_round: 13`. All lighting variants of `railway_town` use that physical map.

A round segment inherits those fields explicitly. A standalone snapshot carries the resolved configuration. Reject a second declaration of header-only fields inside a round segment. Use [opening.star](opening.star) for map defaults, building groups, core values and starting teams. Special match modifiers are outside Standard. A standard fight lasts up to 120 seconds including preparation, with a timeout at 2360 logic ticks. The deployment clock defaults to 100 seconds and belongs to the host.

At round zero each slot records its positive initial `reactor_core`, player `seed` and four ordered team `offers` of the form `{team, specialist, core_modify}` in its own `mode_state`. The board holds the initial constructions. An opening offer contains `team`, `specialist` and `core_modify`. The final field combines the two core adjustments and must not be applied twice. Verify the offers, building groups and reflected positions against the physical map and seed. Each slot chooses exactly one team. Match its zero-based index, name and specialist. Apply the combined adjustment once, grant the specialist, unlock and deploy the starting formations, then open round one without a fight.

## Mode state and random streams

| Owner | Persistent data |
| --- | --- |
| Shared `mode_state` | Configuration, `random_state` and `reinforce.{pool,offers}` |
| Player `mode_state` | Configuration, core, opening offers or player random checkpoint, `unlocked_units`, `shop`, `equipments`, `tactics` and `reinforce.choice` |
| Player board | Spendable `supply`, grouped `perks`, `next_index`, formations, constructions, contraptions and combat `tactics` |

The system seed initializes the shared draw stream. The player seeds initialize independent delivery streams. From round one each stream stores four unsigned 64-bit words in its owner's `random_state`. Reject the all-zero state. Checkpoints follow all opening draws and deliveries. Restoring a snapshot never repeats them. Disabling reinforcements leaves the draw stream at its initial state. Combat uses separate streams derived from the battle context.

## Economy and recruitment

[Economy settings](economy.star) set base income to 200 in round one, increasing by 200 per round up to 4000. Add officer and surviving equipment income, then apply outstanding debts. There is no kill bounty. The next balance equals opening supply minus net spending plus next-round net income. Count refunds and advances once. The visible balance includes every completed transaction.

At round opening initialize `shop` with two purchases, one unlock and eight contraptions, adjusted by active perks. Store the remaining nonnegative `buys_remaining`, `unlocks_remaining` and `contraptions_remaining` in deployment snapshots when not derivable. Additional deployment slots persist, while Mass Recruitment applies only this round. Restoring a snapshot never refreshes allowances.

An omitted `upgrade_supply` defaults to half the base purchase price. An omitted `unlock_supply` defaults to zero. Unlocking spends the unlock price and one allowance. Reject duplicate unlocks. Buying requires an unlocked, purchasable type, an available purchase and sufficient funds. The mode sets the initial level. Apply the base purchase cost, level surcharges and purchase modifiers, floored at zero. Upgrade discounts do not reduce the initial level surcharge. Store the price paid in `units[].value` for recovery. Upgrading requires a full experience bar and a valid next level. Charge the discounted upgrade price, floored at zero, increment the level and reset experience.

## Perks and acquisition

Resolve each definition by `(scope, name)`. The declaring entity supplies `owner`. Standard groups template names explicitly in Starlark. Multiple templates may share the same handler. A perk with no template or no registered handler is unavailable for purchase and dealing by default, even with a price. Explicit grants and initial holdings are independent of those channels.

| Template | Binding | Rule |
| --- | --- | --- |
| `technology` | Unit type | Research once for all formations of that type |
| `variant` | Unit type | Deal as a reinforcement, enforce exclusions and uniqueness per type |
| `specialist` | Global | Grant with an advance team |
| `officer` | Global | Deal as a reinforcement, preserve allowed stacks and scheduled grants |
| `tower_upgrade` | Tower type | Purchase the immediate successor for that type |
| `blueprint` | Global | Purchase, replace a predecessor or grant a panel skill |
| `tower_skill` | Global | Purchase once per round and expire at settlement |

Research requires a formation of the type and an allowed loadout entry. The limit is six for `war_factory`, `abyss` and `mountain` and four otherwise. Add 200 per technology already researched for that type. A variant neither raises this cost nor uses a slot. Newly researched effects apply immediately. A scheduled grant can unlock a type and deliver units, equipment or skills at different rounds. Process each grant once per eligible stack.

### Towers and blueprints

Build a successor index from `mode_data.replaces` within each scope. Reject missing predecessors, incompatible categories, cycles and branches. An empty chain accepts only its root. Otherwise require the direct successor in the same scope. Charge, replace and grant skills atomically. Reject skipped tiers, downgrades and snapshots holding multiple tiers of one chain. A blueprint grant does not create a second copy of its effects.

Each tower starts at 3400 life. The four upgrades add cumulative life bonuses of 20000, 56000, 128000 and 232000. The base and upgraded loss buffs retain distinct identities `tower_loss_lv0` through `tower_loss_lv4` and last 9, 7, 5, 3 and 1 seconds respectively. Charge 100, 150, 250 and 300 for successive tiers. Keep the chains for `energy_tower` and `research_center` independent. Both types declare `singleton: true`. Each Standard seat has one of each. Reject a purchase for a tower type absent from that seat. A global skill declared on a tower remains global.

Settle obligations before removing `mode_data.duration: round` holdings. Rapid Resupply advances 200 and deducts 300 at the next opening. Derive fixed debts from the active perk and persist variable debts or deadlines explicitly.

## Reinforcements

No offers exist before round two or when disabled. Both players see the same ordered `reinforce.offers` and may take the same card. When a choice is required, answer exactly once as the first decision unless conceding immediately. In a round-opening segment omit `reinforce.choice`. The unanswered snapshot value is -1. A chosen index includes zero and the final decline option. Reject choices without offers.

Each offer carries `type`, `name` and explicit `cost`, including zero. Officers and variants use `type: perk` with `scope` omitted for global definitions. Equipment uses `type: equipment` without a scope. Preserve the card kind when indexing the pool and recording offers. An equipment item may share a name with a global perk. Use `commander_skill` for a panel grant and `unit` with `unit`, `squads` and `level` for a unit card. The unique last offer is `type: supply` with name `refund_<amount>` and cost equal to the negative refund. Use the ordinary decline amount from [economy.star](economy.star) or the configured unit-round refund from [reinforcements.star](reinforcements.star). Validate the slot, identity, price and payload against the actual offer. Deduct its cost and apply any immediate rebate. Unit offers unlock the unit type and place the granted squads. Deliver every item once.

### Equipment cards and grants

An equipment definition with a top-level `supply` is eligible for the ordinary card catalog, including `supply: 0`. Pool rules still control membership. Omit `supply` on basic equipment. Reject those items in ordinary pools and direct offers, but allow them in inventory, on formations and as grant recipients. Resolve equipment references against the full equipment catalog, even when a global perk shares the name.

Standard reads `mode_data.grants` on the granting perk. Each entry specifies one timing and one payload. Use `on: acquire` for the newly acquired copy, `on: round_start` for each deployment opening from round one, or `round: N` for a particular positive round. At opening, process unlocks, then equipment and tactics, then unit deliveries for each eligible copy. Preserve declaration order within each group. Validate references, timing, positive counts and nonempty random lists at initialization. Restore snapshots without replaying grants or advancing either stream.

`basic_equipment_specialist` draws one item per opening from the ordered list below using the player's stream. Each of `mass_produced_laser_sight`, `mass_produced_fire_control_system` and `mass_produced_heavy_armor` delivers three copies of its corresponding basic item immediately, without a draw. Add the items to `mode_state.equipments`. Wearing them requires a separate action. Neither grant path charges the item's price.

```yaml
# equipments/basic_laser_sight.yaml
filter: {attack_kind: ranged}
effects:
  - {type: stat_modifiers, skill_scope: main, attack_range_add: 8}
---
# perks/basic_equipment_specialist.yaml
template: specialist
mode_data:
  grants:
    - on: round_start
      random_equipment: [basic_amplifying_core, basic_laser_sight, basic_fire_control_system, basic_heavy_armor]
---
# perks/mass_produced_laser_sight.yaml
template: officer
supply: 100
mode_data:
  grants:
    - {on: acquire, equipment: basic_laser_sight, count: 3}
```

### Pool and draw order

The ordinary pool is a set. Omission selects the seeded initial set. An explicit empty expanded mapping represents an empty pool. Compact input describes net removals and additions relative to that set. Expanded input lists active members by category. Omit empty groups, reject duplicates, intersections, incompatible members and mixtures of delta and expanded keys. At round zero an explicit pool must match the seeded set. With reinforcements disabled omit pool and offers.

```yaml
pool:
  removed:
    equipments: [laser_sights]
    perks:
      global: [supply_enhancement]
      fortress: [mass_produced]
  added:
    perks:
      fortress: [extended_range]
---
pool:
  equipments: [heavy_armor]
  perks:
    global: [supply_enhancement]
    marksman: [extended_range]
    fortress: [extended_range]
  tactics: [photon_emission]
```

These fragments illustrate the two encodings independently. Preserve stable card order when enumerating groups. Ordinary price tiers start at 0, 50, 100 and 200. Apply [pool rules](pool.star) before the draw. Only refresh may consume the draw stream through `rng.index(n)` for a positive bound. Eligibility filters cannot mutate the pool, alter draw order or consume randomness. The previous ordinary hand affects consecutive draws, including temporary tier-four exclusions. A unit or empty round breaks that history. Apply on-choice changes for ordinary cards, skipping unit cards and refunds. Reject unknown cards and conflicting groups. Roll back failed edits with their random draws. Verify seeded deals, pool changes, stream positions and ordered offers from each preceding state and decision sequence.

### Script responsibilities

The entry point binds `refresh`, `eligible_cards` and `on_choose` to the ordinary pool. Refresh reads ownership and investment before a deal. Eligibility sees the preceding hand as ordered category and tier pairs. Pool edits use a stable iteration snapshot and live membership checks. Add and remove operations are idempotent. Commit the ordered log of actual changes only. Unit offers, their available rounds, weights and refunds come from [unit card definitions](unit_cards.star) and the reinforcement configuration. Retired cards are available only to migration.

## Deployment and equipment

Allocate formation indices in delivery order, including opening and scheduled grants. Without a specified landing, search from the main deployment center in deterministic order for a free grid-aligned footprint. Explicit placements must fit their region and avoid collisions. A default landing cannot request rotation. Newly joined and delivered formations may move. Existing formations require a permission such as Jump Drive, Deployment Module or a redeployment grant.

Starting formations use `source: joined`. Scheduled deliveries use `delivered`. Purchases and reinforcement units use `joined`. Survivors become `legacy` at the next opening. Flanks open in round two. All flank arrivals in that round must be travelling. Moving within a region preserves `travelling`. Entering either flank from another region sets it, returning to the main area clears it, and settlement clears all travel flags. Buying directly on a flank also sets the flag. Contraptions consume their own allowance and allocator. Shields and missiles do not block placement.

Inventory is a multiset. Wearing consumes one eligible copy, costs no supply and appends to the formation's ordered `equipments`. Check slot capacity, filters and restrictions. Recovered equipment returns immediately to inventory and may be worn again this round. Inventory and worn items reference equipment names only. Neither grants nor recovery change the player’s perk list unless explicitly required by a separate rule.

## Commander skills

The player panel and combat list have different indices. Panel slots are unique, stable and append-only. Different slots may hold the same skill. A slot's `release` is a zero-based index into the **positions subsequence**. A battle outcome uses the full `tactics` ordinal, including standing objects.

```yaml
blue:
  mode_state:
    tactics:
      - {index: 0, name: shield_airdrop, cooldown: 2}
      - {index: 1, name: lightning_storm, cooldown: 0, release: 1}
      - {index: 2, name: missile_strike, cooldown: 0, release: 0}
  tactics:
    - {name: shield_airdrop, standing: {position: {x: -100, y: -100}}}
    - {name: missile_strike, positions: [{x: 30, y: 100}]}
    - {name: lightning_storm, positions: [{x: 60, y: 100}]}
```

In this example the missile is release 0 and combat ordinal 1. A slot may hold a deployment `target` or an area `release`, never both. Require a one-to-one match by name between release references and area entries. Reject missing, repeated and out-of-range references even if no further decisions follow.

Require `cooldown == 0` for every use, including area replacements. Reject negative cooldowns and snapshots with use records on cooling slots. A target has exactly one key, `unit`, `construction` or `area`. Object skills apply immediately and cannot be used twice from one slot. Field Recovery refunds the formation value or building recovery amount and returns equipment. Keep a recovered formation as a tombstone. Intensive Training fills a non-full experience bar below level nine. Redeployment grants movement this round.

Check the point count, bounds and geometry for each area submission. For fixed-length lines, project the aim point to the defined length using truncation toward zero. Replacing the same slot removes its old entry, appends the new one and updates all references. Submitting A, B, A yields B, A even at identical coordinates. A rejected step cannot be erased by a later replacement.

Initialize new slots with `cooldown.initial`. At settlement set each used slot to `cooldown.spent`, decrement unused cooldowns to a minimum of zero and clear use records. Standing objects have no slot and consume no cooldown. Match survivors against previous objects and final effective releases by side, skill and complete payload, retaining multiplicity. Restore surviving shields at full energy. Carry the residual grid of a new two-round oil field for one further battle. A superseded release cannot create a survivor.

## Player actions

All indices are zero-based. Brackets mark optional operands. Keep readable names alongside indices. Validate the full identity before applying the decision.

| Action | Operands | Effect |
| --- | --- | --- |
| `choose_advance_team` | `index, name, specialist` | Bind the opening choice |
| `choose_reinforce_item` | `index, [scope], name` | Accept or decline an offer |
| `unlock_unit` | `name` | Unlock a shop type |
| `buy_unit` | `name, [position], [rotated]` | Create and place a formation |
| `upgrade_unit` | `index` | Consume experience and upgrade |
| `purchase_perk` | `name, [scope]` | Research, buy or replace a perk |
| `use_equipment` | `index, name` | Wear an inventory item |
| `move_unit` | `index, position, [rotated]` | Move with `consecutive_move()` normalization |
| `release_contraption` | `name, position` | Buy and place a device |
| `release_commander_skill` | `index, name, target` | Resolve an object action or place an area effect |
| `concede` | None | End the match without combat |

`purchase_perk` takes a name and an optional type scope. The default is `global`, omitted on output. Reject `structure` and `unit` selectors. Validate the template and acquisition channel. For `choose_reinforce_item` the index selects the offer, including its kind. Check its name and, for a perk, its scope. Non-perk offers reject an explicit scope. Resolve a same-named perk and equipment item through their own catalogs, never by searching for a bare name across both.

## Settlement and victory

Collect decisions from `blue` then `red` using the same opening snapshot. On a legal concession stop collecting, record an empty list for any unrequested slot and skip its opening or reinforcement choice check. Enforce this rule during replay as well. In Arena a timeout or illegal answer at round zero aborts the match. In later rounds replace that answer with a validated `concede` action. Process and protocol failures abort in every round.

Concession ends the player's sequence and awards the match to the opponent without combat or core damage. Reject simultaneous concessions. Otherwise apply experience, survivors and retained objects, then subtract each slot's `core_damage` from its own `reactor_core`. A sole surviving core wins. Simultaneous destruction draws. If both survive the last allowed round, the match draws. Report signed final core values, including negative values, for both players in the result. Both compact and expanded results require `winner: [blue]`, `winner: [red]` or `winner: []` for a draw. Reject scalars and shared victories. Do not manufacture another opening to report the last fight.

Resolve compact outcome entries against their original slot and index. An unchanged experience value is a no-op. Omit `exp` when the resulting experience is zero.

Verify persistent unlocks, allowed stacks, unbroken replacement chains, ordered panel slots, monotone allocators and the exact supply ledger across rounds. A battle-dependent field must agree with the corresponding combat outcome.

## Definition examples

The building template provides shared upgrades. Individual structures may also declare global perks. Type perks apply to every matching building on the player’s side. Only the map uses physical instance IDs.

```yaml
# structures/templates/standard_tower.yaml
kind: tower
singleton: true
max_life: 3400
destroyed_buff:
  name: tower_loss_lv0
  duration: 9
  divide: 1
  additive: true
  affects_structures: true
  move_speed_rate: -0.8
  damage_rate: -0.9
  amplify_damage_rate: 0.5
perks:
  fortification:
    template: tower_upgrade
    supply: 100
    params: {max_life_add: 20000, loss_buff: tower_loss_lv1, duration: 7}
  fortification_ii:
    template: tower_upgrade
    supply: 150
    mode_data: {replaces: fortification}
    params: {max_life_add: 56000, loss_buff: tower_loss_lv2, duration: 5}
  fortification_iii:
    template: tower_upgrade
    supply: 250
    mode_data: {replaces: fortification_ii}
    params: {max_life_add: 128000, loss_buff: tower_loss_lv3, duration: 3}
  fortification_iv:
    template: tower_upgrade
    supply: 300
    mode_data: {replaces: fortification_iii}
    params: {max_life_add: 232000, loss_buff: tower_loss_lv4, duration: 1}
---
# structures/energy_tower.yaml
template: standard_tower
perks:
  enhanced_range:
    template: tower_skill
    supply: 100
    filter: {attack_kind: ranged}
    effects:
      - {type: stat_modifiers, skill_scope: all_skills, attack_range_add: 15}
  mass_recruitment:
    template: tower_skill
    supply: 50
    mode_data: {shop_buy_count: 1}
  rapid_resupply:
    template: tower_skill
    supply: 0
    mode_data: {granted: 200, owed: 300}
---
# structures/research_center.yaml
template: standard_tower
perks:
  attack_enhancement:
    template: blueprint
    supply: 100
    effects:
      - {type: stat_modifiers, damage_rate: 0.12}
  attack_enhancement_ii:
    template: blueprint
    supply: 300
    mode_data: {replaces: attack_enhancement}
    effects:
      - {type: stat_modifiers, damage_rate: 0.36}
  field_recovery:
    template: blueprint
    supply: 100
    mode_data:
      grants:
        - {on: acquire, tactic: field_recovery}
```

## Worked example

These excerpts use a constructed hand with the ordinary 50-supply refund to illustrate the accounting. They do not assert that this seed produces these cards. Assume two initial purchases, no previous research surcharge and permission to move the formation.

### Header and round opening

```yaml
kind: match
mode: standard
source: simulator
map: training_base
seed: 12345
mode_state:
  max_round: 13
  reinforce: {enabled: true}
blue:
  mode_state:
    tech_loadout:
      marksman: [range_enhancement, quick_reload, aerial_specialization, doubleshot]
red: {}
---
kind: state
round: 4
mode_state:
  random_state: [1, 2, 3, 4]
  reinforce:
    offers:
      - {type: perk, scope: marksman, name: extended_range, cost: 50}
      - {type: perk, name: supply_enhancement, cost: 100}
      - {type: equipment, name: laser_sights, cost: 50}
      - {type: supply, name: refund_50, cost: -50}
blue:
  supply: 1200
  perks:
    energy_tower: [fortification]
    global: [attack_enhancement]
  mode_state:
    reactor_core: 4500
    random_state: [5, 6, 7, 8]
    unlocked_units: [marksman, crawler]
  next_index: {unit: 1, contraption: 0}
  units:
    - {name: marksman, index: 0, value: 100, position: {x: 0, y: -100}}
red:
  supply: 1200
  next_index: {unit: 1, contraption: 0}
  mode_state:
    reactor_core: 4500
    random_state: [9, 10, 11, 12]
  units:
    - {name: marksman, index: 0, value: 100, position: {x: 0, y: -100}}
```

### Decisions

```yaml
kind: action
round: 4
blue:
  - {type: choose_reinforce_item, index: 0, scope: marksman, name: extended_range}
  - {type: purchase_perk, scope: marksman, name: range_enhancement}
  - {type: purchase_perk, name: attack_enhancement_ii}
  - {type: purchase_perk, scope: energy_tower, name: fortification_ii}
  - {type: purchase_perk, name: enhanced_range}
  - {type: purchase_perk, name: mass_recruitment}
  - {type: purchase_perk, name: rapid_resupply}
  - {type: move_unit, index: 0, position: {x: 40, y: -100}}
red:
  - {type: choose_reinforce_item, index: 3, name: refund_50}
```

### Deployment snapshot

Blue has `1200 − 50 − 300 − 300 − 150 − 100 − 50 + 200 = 450` supply. Each chain retains only its second tier. This standalone excerpt is outside the match stream.

```yaml
kind: state
mode: standard
map: training_base
seed: 12345
round: 4
mode_state:
  max_round: 13
  random_state: [1, 2, 3, 4]
  reinforce:
    offers:
      - {type: perk, scope: marksman, name: extended_range, cost: 50}
      - {type: perk, name: supply_enhancement, cost: 100}
      - {type: equipment, name: laser_sights, cost: 50}
      - {type: supply, name: refund_50, cost: -50}
blue:
  supply: 450
  next_index: {unit: 1, contraption: 0}
  perks:
    energy_tower: [fortification_ii]
    global: [attack_enhancement_ii, enhanced_range, mass_recruitment, rapid_resupply]
    marksman: [extended_range, range_enhancement]
  mode_state:
    reactor_core: 4500
    random_state: [5, 6, 7, 8]
    unlocked_units: [marksman, crawler]
    tech_loadout:
      marksman: [range_enhancement, quick_reload, aerial_specialization, doubleshot]
    shop: {buys_remaining: 3, unlocks_remaining: 1, contraptions_remaining: 8}
    reinforce: {choice: 0}
  units:
    - {name: marksman, index: 0, value: 100, position: {x: 40, y: -100}}
red:
  supply: 1250
  next_index: {unit: 1, contraption: 0}
  units:
    - {name: marksman, index: 0, value: 100, position: {x: 0, y: -100}}
  mode_state:
    reactor_core: 4500
    random_state: [9, 10, 11, 12]
    reinforce: {choice: 3}
```

### Combat layout

```yaml
kind: layout
map: training_base
seed: 12345
round: 4
blue:
  perks:
    energy_tower: [fortification_ii]
    global: [attack_enhancement_ii, enhanced_range]
    marksman: [extended_range, range_enhancement]
  units:
    - {name: marksman, index: 0, position: {x: 40, y: -100}}
red:
  units:
    - {name: marksman, index: 0, position: {x: 0, y: -100}}
```

Mass Recruitment and Rapid Resupply have no combat effects. Enhanced Range still applies this round. The tower has 59400 life and a five-second loss effect. At settlement account for the 300 debt and clear all three temporary perks.
