# mechcore-player

Plays an MCFR recording back in a top-down 2D view or on a 3D board.
Both show the map's towers, constructions, shields, units and shots on the
same timeline.
At logical frame `0` (`S(0)`, the pre-combat opening state), `web/opening.js`
parses the timeline's pure semantic `opening`, `rosters`, and `deployments`
data to annotate the round's net deployment operations:
newly deployed formations (`bought`, `reinforced`, `delivered`, or `joined`)
receive a green dashed rectangular outline; legacy formations whose net
position or orientation changed receive a yellow dashed outline at their new
footprint plus a faint origin box and directional arrow from `moved_from`;
upgraded formations show a gold `↑ Lv.N` badge; active unit technologies from
`rosters` appear along each formation box (neutral slate for prior-round
technologies, gold highlight for technologies activated in the current round);
combat battle skills (`deployments`) preview their release geometry on frame `0`,
deployment-phase commander skills (`redeployment`, `intensive_training`,
`field_recovery`) appear as native skill medallions on their target boxes, and
formations or constructions recovered by `field_recovery` render as translucent
ghost silhouettes on frame `0` before disappearing at tick `1`. Non-ghost
opening markers fade smoothly as combat begins and can be toggled with
`Opening markers` in settings.
A deployed unit's armour shows its formation's level: white for level 1,
green for 2, yellow for 3 and orange for 4 or higher. Team markings keep
their red or blue colour. Hovering shows the exact level. Units without a
matching opening placement use their original model colours.

```bash
mechcore convert crates/player/scenes/six-units.yaml --to html six-units.html
```

writes `six-units.html`: one file that carries its style, its script and the
whole fight, and plays offline in any browser. `convert --to html` takes a
recording too, and a layout, fight, match, or GRBR document it fights in memory
first; `mechcore play` runs a foreground local HTTP engine backed by
`mechcore` that serves round 0 at once while simulating and caching remaining
rounds in the background (or on demand).
[cli.md](../../docs/spec/mechcore/cli.md#play) is their contract. This crate is
the library they play with: [`timeline`](../engine/src/timeline/mod.rs) (re-exported
from `mechcore-engine`) lays any `Recording` out for the page and [`page`](src/page.rs) writes it (`page` and
`match_page` build self-contained pages, while `live_page` embeds round 0 and
fetches subsequent rounds from `/api/round/<i>`). Space plays and
pauses. Left and Right step through time by one tick (one second with Shift).
W/A/S/D move the camera up/left/down/right, and T/G zoom in/out around the
view centre. Hold a key to keep moving, including while paused. Dragging pans,
the wheel zooms at the pointer, and the bottom bar seeks through the fight
with each side's losses marked along it.

Choose 2D or 3D on the bottom bar or press V. Switching keeps the playhead,
playback state, speed, camera centre and zoom relative to the fit of each
view. The default is 2D. Append `#3d` to the page URL to start in 3D.
Right-drag or Shift-drag to orbit the board. Drag up for a steeper view,
down for a lower one. R resets the angle, pan and zoom.
The player creates a WebGL 2 context on first use of 3D and falls
back to 2D if the context is unavailable or lost.

A match file plays every completed deployment in one page. Each round starts at
logical frame `0` (`window.player.startTick === 0`, the pre-combat `S(0)`
opening state) displaying the round's net deployment annotations parsed by
`web/opening.js` before stepping cleanly into combat ticks `1..=ticks`. The
round dropdown and previous/next round buttons choose a round and start its
timeline at `startTick` (`0`), retaining speed and playback state. A trailing
state without decisions and a concession have no fight to play. Each round is
simulated from its own recorded deployment. A multi-round replay continues at
the selected speed after settlement and stops at the end of the last round.
Turn off `Autoplay next round` in settings to stop after each round.
Round navigation is disabled at the corresponding first/last boundary, and
the previous/next buttons are hidden for a single round. The lower controls
overlay the map on a transparent-to-dark gradient: a full-width seek bar
above the button row shows elapsed progress, loss marks and the settlement
tail. The row contains playback, round navigation, elapsed/total time, round
selection, speed (0.5×, 1.0×, 2.0× or 4.0×), view, settings, fit and image export. A compact dark settings
popover lists life bars, damage numbers, opening markers and the skills/equipment panel with labels on the left and cyan
on/grey off switches on the right. Focusing a switch and pressing Space
toggles it without starting playback.
Clicking outside or pressing Escape closes the popover.
The controls fade out after two seconds without activity and reappear on
pointer movement, pointer press or keyboard input. Hovering or focusing the
controls, or leaving settings open, keeps them visible.

The top HUD shows blue and red reactor cores with the round and elapsed time
between them. Match playback uses each state's core health and the map's
initial health with opening team and specialist corrections as its maximum.
Only current health is written inside each bar, aligned to the outer edge.
The frame and attached name plate are original SVG geometry inspired by the
native HUD, without copying or tracing its artwork. `web/hud.js` constructs
the border for its actual width: the middle length changes while bevels,
rails, stroke widths and the 56-unit overall height stay fixed in design units. A resize
observer updates each SVG viewBox and path. The right frame is mirrored.
Blue and red fills use CSS gradients and a repeating SVG stripe tile with a
fixed 24-unit pitch, so neither changing bar length nor losing health
stretches its texture. The centre places round, a vector clock icon and elapsed
time in one row over a separately sized angular panel.
The whole top HUD scales uniformly with the map's natural fitted view,
using 1.25 CSS pixels per world metre as its design reference. Borders,
text, texture pitch and the timer scale together when the viewport or a
round's field bounds change. Interactive camera zoom and pan do not change
that natural scale. Available viewport width still bounds bar length, and
the lower playback controls retain their own responsive layout.
The rendered ground extends 30 metres beyond each map edge; deployment
regions and simulation bounds stay unchanged. The default 2D camera centres
this ground and fits its height exactly to the browser, without reserving
space for the overlaid HUD or playback controls. Narrow windows may crop
the sides; manual camera movement remains unrestricted. The circular locator
button (`Reset battlefield view`) or R restores the default centre and zoom.
The fullscreen button or F toggles browser fullscreen for the battlefield,
HUD and playback controls together. Escape exits fullscreen.
Numeric text uses a subset of native Xolonium-Regular;
names retain the page's system font and shrink to fit their plate. Names up to
30 grapheme clusters are shown in full. Longer names keep their first 15 and last
14, separated by `*`, with the full name in the badge's title and accessible
label. The maximum still determines the fill and remains in the meter's
accessibility metadata.
Below each name plate, a card button counts that side's held officers.
Hovering or focusing it expands a downward list of their native English names
and effect descriptions. It follows the current round's projected layout,
including officers acquired during that deployment, and preserves duplicates.
An empty list says `No officers`. The text is presentation only, extracted
from the local build's OfficerData localization by `scripts/player/hud-assets.py`
into `web/officers.json`, with description parameters resolved and rich-text
tags removed. The offline page embeds only the officers held by each side.
From the viewport edge toward the clock, each row contains the officer, Energy
Tower, blueprint and supply cards. The officer card has a fixed width of 46
design units. The supply card fits its numbers and uses the same natural map
scale. Its SVG symbol redraws the native `Icon_Supply`'s
gold hexagon and angular cutout without embedding the source bitmap.
Match playback displays `available supply / effective investment` after the
completed deployment. Effective investment is available supply plus all held
formation values and historical unit-technology costs, reusing the unit cards'
investment totals. These values stay fixed during combat and update on round
selection. Inputs without economy state display `0/0`.
Between the supply and officer cards sit two fixed-width tower cards, mirrored
on red. Both use 60 design units of width. Adjacent cards touch, and the name
plate extends beyond the measured card row, scaling the row to fit narrow
frames. Detail lists align their supply symbols and right-align their prices
in a common numeric column. The Energy Tower card shows Enhanced Range and High Mobility as lit or
dim native game icons. The blueprint card shows the currently active attack
and defense blueprint icons, using their native second-level artwork when
appropriate, without extra digits; grey icons mean no enhancement.
Hovering or focusing either opens a list of its build-configured names and
supply prices, with activation indicated by icon/name brightness. Rapid
Resupply displays the 200 supply it grants instead of its zero cost. Match playback uses the completed deployment's
full state. In standalone layouts, fights and recordings, omitted economic
skills and blueprints default to inactive.
`scripts/player/hud-assets.py` extracts the game's Energy Tower and blueprint
sprites into `web/tower-cards.json`. The page embeds each icon once and shares
it across summaries, hover lists, teams and rounds.

Closed rectangular drawers run down the blue and red edges below the card
buttons. Each shows the native portrait and technology icons without a unit-name
caption. A square formation-count badge sits inside the blue card's upper-left
corner and the red card's upper-right corner. It counts held deployment
formations, including reinforcements, and remains fixed during combat; an
unlocked type without a formation shows zero.
A supply badge sits in the blue card's lower-left corner and red card's
lower-right corner. It sums that type's held formation `value` fields and
historical costs of its activated technologies after deployment. Recovered
formations no longer contribute; researched technologies still do even with
zero held formations. It uses the HUD supply symbol. Missing formation values
or technology history contribute zero; standalone inputs show zero.
When a match deployment increases a type's formation count relative to its
opening state, the count badge uses gold. Decreases use the neutral panel
background with grey digits; unchanged counts use that background with normal
digits. Both sides share these styles, and the card frame retains its normal style.
One cool-white reflection per net added formation orbits the count badge's
border clockwise; one per net removed formation travels
counterclockwise, capped at four lights. Direction is the same on both sides,
independent of the mirrored card frame. Each reflection has a bright head and
a short fading trail inspired by the battlefield-skill contour effect.
The count badge's title and card's
accessible label include the exact signed change. Reduced-motion preferences
hide the orbiting lights. Standalone inputs without an opening count do not
invent a change. Technologies follow each side's match
loadout in its original order: four icons form two rows of two, six form three
rows of two. Cards retain the same 122-unit width regardless of loadout:
four choices use 22-unit icons, six use 20-unit icons with smaller padding.
Larger loadouts shrink their icons within two columns, retaining every
choice. Active technologies light up; inactive choices are dimmed and desaturated.
Technologies activated during the displayed match round use the battlefield
skill panel's gold background and border on both sides; those active before
the round use the same neutral panel background on both sides. Inputs without
deployment history do not infer an activation round.
Frames and positions mirror; artwork stays upright. The drawers do not open.
Each side scrolls independently, including with the keyboard. Its scrollbar
sits midway in the gap between the unit cards and the skills/equipment column,
mirrored on the red side. Technology hover
or focus shows its native name, effect, activation state and supply price.
Match playback carries the current quote for inactive technology and the
historical cost of active technology, replaying deployment decisions in order
through the shared economy transitions. Historical costs persist across rounds;
later officer discounts or research do not rewrite them. A price differing
from the base displays the crossed-out base followed by the purchase price,
using the HUD's gold supply symbol, without an extra price caption.
When purchase history is absent (standalone inputs or technologies already
active at an incomplete match's first state), only the configured base is
shown; the tooltip title identifies the unavailable purchase history.
Officer popovers
appear above the drawers. Drawer sizes use the core HUD's natural map scale.
Compact portraits and technology grids sit inside frames whose outer edges
align with the core frames, sharing their 12-pixel viewport inset.

Types are sorted by descending investment supply, breaking ties by their
document names, and stay fixed during combat. Match
playback includes completed deployment unlocks, placed formations and researched
types. Layouts, fights and recordings have no account loadout or unlock list:
they display only known formations and active technologies, without inventing
unrecorded choices.
Inside each unit column, one compact scrollable column shows battlefield skill
slots followed by unequipped inventory. Match skills preserve slot order and duplicates.
Available skills are bright, released skills gold, used deployment skills dim,
and cooling skills dim with their remaining round count. These are deployment
states, not timers inferred from combat. Inventory excludes fitted items and
shows each unequipped item separately in a circular frame, preserving inventory
order, duplicates and individual durability without quantity badges. Hover or focus
shows native names, effects and status. Skills and equipment scroll together
and have no activation or equipment action. Empty groups disappear.
Either group can stand alone, anchored
at the edge nearest the unit roster even after scaling. Both empty hides the
whole container. Standalone
inputs show only their known current-round releases, with no invented unused
skills or inventory. The strips follow natural map scale and mirror placement.
The display-settings switch `Always show panels` chooses between keeping both
sides' unit and skills/equipment panels visible throughout
combat and settlement (on), and hiding them and their open tooltip after three
seconds of combat playback (off, the default). The blue side panels fade toward
the left and the red side panels toward the right over 0.28 seconds. Hidden
panels cannot receive pointer or keyboard interaction. Seeking before three
seconds or enabling the switch restores the panels; reduced-motion preferences
disable the transition. In auto-hide mode, moving the pointer near either
viewport edge temporarily reveals both sides' panels. Each populated
unit/skills column responds only over its visible list height, from the viewport
edge up to its inner edge or the nearest deployment boundary in the default
fitted view, whichever comes first. Keeping the pointer in the outer column
region or leaving any side panel
focused keeps all panels visible. After those conditions end, they linger for
three seconds of wall time before fading, even when playback is paused.
The switch retains its choice when
changing rounds.
`scripts/player/hud-assets.py` also extracts native front-facing skill symbols and
equipment thumbnails into `web/arsenal.json` (each page embeds used images once,
resetting on round change), and 2x WebP unit portraits, technology icons, and
native descriptions into `web/unit-panels.json` (each page embeds only needed
images once across all rounds). These raster UI assets are outside the battlefield
SVG export; the battlefield sprites and drawer frames remain separately drawn vectors.
`web/hud-font.css` is generated by `scripts/player/hud-font.py`: a numeric
WOFF2 subset embedded for offline use, with the original font metadata.
Regeneration and its `--check` need the installed game, UnityPy, FontTools
and Brotli, as its docstring says. Border and texture design need none of
those tools or the original game artwork.
Layout and standalone fight playback assume one core point per side for
presentation so settled core damage renders cleanly. Direct MCFR recordings
have no starting core health: their bars
are dimmed and their numeric health is unknown. Actual settled damage is read
from the recording for every input, as the opposing team's settlement score.
Core health stays fixed through the final recorded tick. A short presentation
tail freezes that frame while survivors' score values fly to the opposing
core and reduce it on arrival. Values use the shared reactor-damage formula,
including summoned, reborn and controlled units, and must sum to the recorded
settlement; when attribution fails, a neutral team-total effect replaces the
unit effects, with a CLI warning. Smaller values launch first, following the
native `ScoreAttackController.PerformNormalAttack` order. After a 0.3-second
lead-in, each launch waits `min(0.9, score * min(0.01, 3 / team_total))`
seconds. Each orb gathers at its unit, backs away then accelerates in a
straight line with DOTween's InBack easing, and flies for
`0.8 + 0.4 * score / 400` seconds. The core loses that orb's full score on
arrival. The tail ends 1.1 seconds after the final hit. Native random launch
jitter is omitted; a fixed hash chooses each landing point along the opposing
core bar so seeking and export remain deterministic.
The overload wash, lightning sweeps, energy trails and impact sparks are
original vector effects inspired by native gameplay footage. Individual hit
numbers pop below the bar, then fade completely before the tail ends. Orb,
stroke and text sizes follow the HUD's natural map scale, independent of
interactive camera zoom. Both sides can score in a timeout. No simulation ticks
or events are added, and the reported recording duration remains unchanged.
The seek bar includes a tinted settlement tail. Its elapsed and total times
include this tail, while the combat clock holds at the last recorded tick.
Flights, impacts and deductions are
functions of the playhead, so speed changes, seeks and exports agree.
Health numbers retain negative results after overkill; the bar fill stops at
zero. Only individual hit values float beside the core; no cumulative damage
label or orange screen-wide spark shower is shown. A
backwards seek and a round change restore that round's starting health.
The former surviving-unit roster panels and battle-information box are not
shown. The file's title stays in the browser tab and the SVG download name.

The download button pauses at the current integer tick and saves the current
view, including enabled life bars and damage numbers. In 3D it captures a PNG
at the canvas resolution. In 2D the SVG carries the ground, grid, buildings,
units and effects as paths, gradients and text, with no embedded bitmap.
The page's HTML controls and core HUD are not part of the image.
`window.player.snapshot(frame)` always renders a top-down SVG and restores
the active view. It accepts an integer frame
from `window.player.startTick` (`0`) through `window.player.endTick`, covering
the opening `S(0)` frame, the combat ticks and the presentation tail.
Frames through the recording's last tick are the original combat ticks;
later frames freeze that tick and draw the settlement effects. `player.tau`
remains the combat tick (`1..=LAST`), while `player.playhead` spans `startTick..=endTick`.

## What it shows and what it does not

The page reads combat state from the recording. `mechcore-engine`'s `timeline`
module turns the recording's snapshots into one track per field of each object,
and the page draws between ticks, so it plays at any speed and seeks anywhere. A unit's shot,
blow or death is animated from the event that records it, never inferred:
a weapon recoils when the recording releases its projectile, melee, spin and
non-melee beam/direct units animate from their recorded `attack_cycles`, skill
`prepare` states, catalog `skills[].timing`, and damage events (including
Centurion's dual-wield autocannons via `weapon_mode: "side_arm"` and melee
shield/bronze-lance mode via `preemptive` spans, Steel Ball's concurrent twin
lasers across `weapon_indices`, Hacker's continuous control beams and target
hacking-progress overlays driven from `skill_states`/`skill_targets`/`skill_lock_targets`/`controls`,
dynamic air/ground domain transitions via `UnitSpan.domain` under EMP, and
Abyss's continuous horizontal or vertical sweeping laser beam with live
opposing-shield clipping driven from `attack_cycles[].sweep`), and multi-weapon
units without a single turret track (such as War Factory's four independent
twin-barrel side-pod turrets and Sabertooth's rotating side armaments) and
constructions use their recorded `weapon_rotations` when present (constructions
falling back to turning their gun toward each shot).
A shot flies its recorded path, its shadow cast by its height, and looks as the
effect the game flies for its weapon (with per-`skill_id` overrides for unlocked
secondary munitions such as rockets, bombs or sidearms): a streak, a shell, a
missile, a jet of fire or a ball of light, in that effect's colours, and a shot
or a blow that splashes rings the ground it covers, as wide as its weapon's
skill splashed when it fired. A weapon that strikes at range without a
projectile, as a Vortex's, Raiden's, Hacker's, Abyss's or Melting Point's does,
draws its blow from the attacker's emitter to its target or sweep corridor, an
arc, a control chain or a beam. Ranged units and combat constructions specify
structured muzzle mounts (`body`, `turret` or per-weapon `weapon` rotation frame
with an optional body-space turret pivot) keyed by `(kind, skill_id, weapon_index)`.
The page rotates each mount's pivot with the hull and its barrel tip with the
corresponding frame, scaling unit offsets with the sprite and construction
offsets at world scale. The launch offset decreases linearly with remaining
distance to the recorded endpoint. Multi-weapon and multi-tech units (such as
Wraith's eight launchers, War Factory's four twin-barrel side-pod turrets,
Mountain's launch pods, Sabertooth's rotating side armaments and Melting Point's
Energy Diffraction leg beams and EMP pods) launch from their respective
hardpoints. A Vulcan's main flame release (`3001`) draws six jittering puffs per
arm nozzle whose streams converge on the recorded impact and fade out over 0.15
seconds, while its incendiary and oil bomb skills launch single missiles from
its shoulder pods.

A recording made with the `unit_pose` instrument channel also says how the
game drew each unit: the clip its model played and how far through. The page
then takes a unit's stance and the phase of its attack from that clip, so a
Rhino carries its chainsaws ahead to walk and lowers them to its sides to
fight, and slashes with its left arm and its right in turn, as the game
showed it. A recording with no poses, as every
fight the simulator makes, is animated from its units' motion, `attack_cycles`
and catalog `skills[].timing` (scaled by `interval_ticks` as native
`GetAttackAniSpeed` does), with clip-level presentation settings in `ACTIONS`
and `SPINS` in `web/player.js`.
A Rhino's Whirlwind spins it once round with both chainsaws out, its blow
landing half way through the turn, and whirls about it out to the skill's
splash, as the game's TechAttack clip and its whirlwind effect do: `SPINS`.
[`timeline`](../engine/src/timeline/mod.rs) resolves both standard and summoned unit kinds
(`larva`, `spider_mine`) from the build catalog, records an optional `visibility`
track (`0` normal, `1` disappear, `2` stealth, `3` hide, omitted when always
normal), and classifies burrowing units' `transitioning` runs into
`unit.underground` (`burrow` and `emerge` windows) using `catalogs/`
(`units.*.underground.enter`/`exit` and `technologies.*.*.effect.exit_time_rate`, e.g.
Strike). The page plays those `Down` and `Up` windows directly; while
underground, the surface hull gives way to a seismic soil mound with team
accents and a distance-anchored chevron wake drawn beneath surface units, and
melee strikes blend near and far ground or air lunge keyframes by target distance
(`attackMaxDistance`, 50 m for both Sandworm and Larva) alongside a three-claw
bite slash.

A unit type with no sprite is still drawn, as a disc of its collision size
under its name. The ground is simplified, under each side's three deployment
regions dashed in its colour: its main half and the two flanks beside the
other side's, where a layout may place a formation, as `Region` in
`mechcore-document` bounds them; the page frames all six. Fire, oil, acid,
smoke and sandstorm are drawn on a five-metre grid. Recorded cut masks retain
their surviving cells, and whole circles use a radius template placed on the
same world lattice.
This is a display of the circle, not a change to its simulation shape.
The surfaces are kept quieter than the units on them: oil is a still,
near-black pool with a thin rim and faint sheens; fire is scorched ground with slow ember
beds, a hot edge and small, sparse flames and sparks.
Acid is a green pool with small bubbles; smoke has drifting grey-blue wisps;
sandstorm has warm haze, wind trails and blowing grit. Smoke is recorded as
`fog`, sandstorm as `fog_sand`. They remain separate materials when overlapping.
Smoke and sandstorm draw above ground and airborne units, with cloud-layer
opacity of 95% and 90% respectively, multiplied by their translucent textures.
Life bars and damage numbers remain above the clouds. The other
terrain materials draw below units.
At each tick, same-type terrain cells are united before drawing: overlapping
circles have one surface and only the union's exposed edges get a rim.
Texture samples are anchored to world cells, so adding another circle does
not move the existing sheens or flames. Holes in cut masks stay empty.
Their appearance, ignition and disappearance follow the recorded snapshots,
and seeking or exporting SVG draws the same shapes. Recovery zones,
buffs and the other instrument channels are not drawn.

Incendiary Bomb, Sticky Oil Bomb, Acid Blast, Smoke Bomb and Ion Blast show their
committed release previews from the embedded layout. A rounded rectangle
follows the two control points: its length is their distance plus two terrain
radii, and its width is the terrain diameter. It frames the extent of the
impact circles with a faint team-coloured fill and accented end caps,
rather than following the terrain cells. A reflection sweeps along its
contour from the first release point towards the last, including reversed
and diagonal releases. The two control points are marked inside the end caps.
The preview does not predict a shield's future interception or terrain
clipping; the recorded terrain shows what actually landed.
A world-sized, upright vector symbol at the midpoint has one quiet ring
and a countdown arc on that ring. The glyphs share an optical size
independent of effect radius; the symbol and its ring scale together with
the battlefield when zooming. All five use the game's front-facing card
silhouettes: `SW_Fire_f`, `SW_Oil_f`, `SW_Acid_f`, `SW_Fog_f` and `SW_Ion_f`.
They are traced from their alpha channels into cubic vector paths and tinted
in their team's colour. The `*_SBUI` artwork is already skewed for the native
ground view and is not used. Native bitmaps are not embedded in the page or snapshots.

Radius, delay, interval and effect count come from the build's
`catalogs/` (`commander_skills`) table. Each preview stays separate from
other releases, even where their resulting terrain merges. Standing oil has
no new release preview. Native unrecorded presentation jitter is set to zero:
line previews clear after their start delay plus interval times count, with the
same deterministic result when seeking and exporting SVG. Playback starts
with the committed deployment; it does not invent cursor or placement history.

Underground Threat, Rhino Assault, Wasp Swarm, Mobilize Battleship and Vulcan's
Descent show circular summon previews with their native front-facing symbols.
Their deployment radii are 32, 20, 25, 25 and 25 metres; a single-unit summon
uses that deployment range, not a scatter prediction. Their countdown adds
the native creator's one-second `APPEAR_DURATION` to the configured 1.3-second
delay and fades out as the first units arrive. Later summon batches are shown
by their recorded units rather than extending the release preview.

Every recorded `unit_created` becomes a creation cue. Once that unit reaches
its first visible snapshot, its sprite and shadow fade in and grow to full
size over 0.75 seconds, accompanied by a ground ring and dust for ground units
or short light trails for aircraft. This applies equally to commander summons,
production lines and units generated on death. A summon's creation may precede
its first snapshot by a second: the effect waits for visibility and never
draws a unit early. Deployed units have no creation cue, and a returning unit
under its existing identity does not replay this first-appearance animation.
The animation changes no recorded position, height, life or attack timing;
seeking and SVG export use the same deterministic drawing.

Missile Strike, Heavy missile strike, Nuke and Orbital Javelin show circular
release previews at their recorded target positions. Their range radii are
40, 40, 100 and 30 metres. A quiet clockwise reflection follows the range
contour at the same progress as the central native symbol's countdown ring:
3 seconds for the missiles and javelin, 15 seconds for Nuke. The preview clears at the
configured release time under the same zero-jitter policy. This adds no new
explosion or damage forecast. Circles of at least 100 metres in radius add a
broken outer rail, graduated ticks and longer cardinal marks; the continuous
range contour stays at the configured effect radius.

Electromagnetic Impact, Electromagnetic Blast, Photon Emission and Shield
Airdrop use the same circular release previews and native front-facing icons.
Their ranges are 60, 130, 110 and 70 metres, and their countdowns are 2.7, 2.7,
0.6 and 1 seconds, read from the buff and shield configuration tables. The
preview clears after that nominal release delay, under the same zero-jitter
policy as single impacts. It shows the committed area, without predicting
which units receive a buff or how shields intercept it. It does not persist
for the buff's duration or draw a second shield: actual shields continue to
follow the recording. These additions complete the combat single-point skill
previews; the three-point Mobile Beacon and deployment-only unit operations
are outside this category.

Mobile Beacon and its card variant carry their three committed control points
as two ordered path segments. During combat, each leg has a faint capsule
frame with true semicircular ends. Its 40-metre radius and 80-metre total
width follow `CommanderSkillRangeView.ShowExtraView`, which doubles
`GetSubEffectRange`. Pairs of chevrons at a 46-metre pitch scroll in control-point order inside
each capsule, below units and shields, without an icon, countdown or
endpoint icon. At the route's first and last points, the inward semicircle
completes the capsule end into a full circle without drawing its outer half
twice. The first circle marks the initial selection extent; the last is an
arrival reference and does not select units again. They adapt the native
`CommanderSkillRangeView_WayPointInFight` line, noise and scrolling-arrow
layers (`P_line_01/02`, `P_noise_03`, `P_arrow_01`) as vector strokes.
The chevrons are clipped to each capsule and share a continuous distance
phase over both segments, including reversed releases. The frames stay
separate at the bend. The outlines are static, without a travelling reflection. This is a
stylized instruction path, not a prediction of each unit's offset trajectory.
The 18-metre-per-second texture speed, 23% base outline opacity and at most
19% texture opacity are presentation choices.
The path disappears when all initially selected units have completed it or
died. MCFR has no command track: this display reconstructs completion from
recorded positions, retaining each unit's initial offset and checking the
ordered targets 20 metres past each segment end, within 20 metres plus the
unit's collision radius, as `MoveAttackCommand.Perform` does. Positions are
rounded to centimetres for display, so this is a presentation estimate rather
than a recorded command event. Later summons and rebirth do not join the path;
overlapping releases give a unit to the first matching path. The end tick is
computed once, so seeking backwards restores the same view and SVG export
agrees. An empty selection draws nothing. Coincident points skip
their zero-length segment, and an entirely coincident route draws nothing.

Orbital Bombardment and Lightning Storm preview their full 130-metre circular
footprint with `SW_Rockets_f` and `SW_Thunder_Storm_f`. The native range view
uses `effectRange`, which already includes each 30-metre sub-effect: its
random impact centres lie within 100 metres. Their configured delay is three seconds.
The native random-damage view hides its main frame and symbol at its first
sub-effect; the player fades them out over 0.25 seconds from the recorded
`identities.skills[].trigger_tick` (falling back to the nominal delay if the
fight ends before the first strike resolves), independently of the 15 or 30
repeated strikes.

Playback drives every strike directly from recorded MCFR `battle_skill_resolved`
events and their matching entries in `identities.json`, without reconstructing a
separate simulator forecast. Each event retains the skill ID, team, layout ordinal,
sub-effect index, exact recorded position, radius and any intercepting shield.
Unintercepted bombardment strikes draw a warm flash and expanding blast ring,
while unintercepted storm strikes draw a brief lightning bolt and electrical
traces—including empty impacts that hit nothing. Strikes intercepted by a
battlefield shield draw a ripple on that shield instead of a ground blast, and
any sub-effect that never resolves before the fight ends emits no event. Other
commander skills draw a ripple on an intercepting shield or a ring at the
recorded impact. Seeking and SVG export produce the same deterministic effects.

`web/skill-icons.js` contains all twenty native deployment symbols, traced
from the front-facing high-resolution `iconName + "_f"` alpha silhouettes
by `scripts/player/skill-icons.py`. The four single-impact skills use
`SW_Rockets_Little_f`, `SW_Rockets_Heavy_f`, `SW_Nuclear_Bomb_f` and
`SW_Orbital_Javelin_f`.
The script requires the installed game, its matching local data export and
Potrace; its docstring gives the `uv run --with` invocation. Original bitmaps
and intermediate traces stay local under `work/player/skill-icons/`.

Ion Blast additionally displays a forecast of its moving strike area. This
is presentation inferred from the committed layout and build configuration,
separate from the event-driven weapon impacts above. Its 20-metre circle
moves smoothly along the 60 configured impact points, starting after the
three-second delay, with a short flash at each 0.3-second interval and a
fading residual lasting at most 0.6 seconds. The placement band and central
symbol dim while the forecast moves. All of these ground overlays draw below
the units, and their radius remains in world metres when zooming.

The Ion forecast uses nominal configuration time. The recorded resolution
can be earlier, for example when a shield intercepts a strike. Damage
numbers and shield state come from the recording.

## The 3D board and unit models

`web/scene3d.js` shares one orthographic projection between pointer picking,
the layered deck in `web/board3d.js`, projected Canvas effects and the WebGL
pass. The latter draws instanced parts with depth testing, projected shadows
and extra detail at close range. `web/models3d.js` defines the buildings
and registers the articulated models in `web/models/` by catalog type ID.
The models are original geometry. Their poses use the same movement, facing,
attack cues and available clip phases as the sprites. Mechanical details such
as individual steps and recoil illustrate the action and have no simulation
effect.

The resting rigs are calibrated in metres from `web/model-sizes.js`.
With the game installed, run
`uv run --with UnityPy --with pillow python3 scripts/player/model-views.py --dimensions check`
to compare those measurements to the assembled models. Use
`--dimensions write` to regenerate them. Width and depth are measured in
the local ground plane. Height runs from the deck to the top for ground
units and from the lowest to the highest point for flyers.

On entry to 3D, the player checks the posed vertices at both detail levels
against each formation's occupied rectangle, in every standing deployment
position and at tick 1. If any member overhangs, the whole formation shrinks
uniformly just enough to fit. Recorded positions, facings, flight altitude
and simulation radii stay unchanged. The fit holds through tick 1, then
eases back to measured size over one second of combat. Zoom has no effect
on world dimensions. Units created in combat keep their calibrated size.

Run `node scripts/player/preview-3d.mjs work/player/units.html` to build
an offline viewer in catalog order. Open the page with a type ID fragment
such as `#9` to inspect one unit. Drag to orbit, zoom with the wheel and
scrub through sample actions. The viewer uses the player's models and
illustrative inputs. For recorded timing use the battle player.
`tests/scene3d.test.mjs` checks the board projection and each catalog ID at
both detail levels, including dimensions, deployment bounds, motion, attacks,
team colours and rewinding.

## The sprites

`web/sprites.js` draws each unit and building after the game's own model,
seen from straight above in its attack pose: the silhouette, the parts that
move in a fight, the white armour, the team colour where the model's texture
masks it, and each unit's emissive colour. Original model meshes and textures
are not embedded here. [`scripts/player/model-views.py`](../../scripts/player/model-views.py)
renders top, side and oblique reference views from the installed game into the
untracked `work/player/models/`, so a sprite is checked against its model
again whenever either changes. [`scripts/player/sandworm-motion.py`](../../scripts/player/sandworm-motion.py)
(`--write` / `--check`) extracts Sandworm and Larva 3D bone trajectories across
idle, burrow, emerge, and near or far ground and air attacks into
`web/sandworm-motion.js`, which `web/sprites.js` height-sorts and ground-clips
each frame.

The sprites are also files: [`assets/models/`](../../assets/models/README.md)
holds each one as SVG, written from this code by
`scripts/player/export-models.mjs`. That script runs `sprites.js` itself
against a context that records SVG, so a sprite draws only with the canvas
calls the script records. CI fails when a sprite changes and its file does
not.

`web/snapshot.js` is the Canvas drawing vocabulary used by both the model exporter
and the page's 2D download button. Exporting SVG runs the page's normal 2D frame
drawing with that context, including a vector version of the cached ground;
it does not assemble a separate illustration from the recording.

## The directory

| Path | Holds |
| --- | --- |
| `src/` | HTML page assembly, embedded visual assets, and `mechcore-engine::timeline` re-exports |
| `web/` | the page's shell, style, sprites, 3D models and player, built into the binary |
| `scenes/` | `six-units.yaml`, the demo the test fights: six of the units with sprites, each side's constructions and a shield |
| `tests/` | the demo and terrain shapes fought by the simulator and read back from the page, plus Canvas/SVG, 3D camera, unit model and terrain tests run with `node --test crates/player/tests/*.test.mjs` |
