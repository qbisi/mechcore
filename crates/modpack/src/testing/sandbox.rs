//! Self-contained in-memory neutral sandbox `ModPack` v2 fixture (replaces
//! the legacy on-disk `packs/reference/` directory).
//!
//! Available only under `#[cfg(any(test, feature = "test-support"))]`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::pack::{ModPack, PACK_SCHEMA_VERSION, PackManifest};
use crate::pack_rules::{PACK_RULES_SCHEMA_VERSION, PackRules};

use super::TestPackBuilder;

const SANDBOX_MANIFEST_JSON: &str = r#"{"schema_version":2,"id":"reference","version":"1.0.0","name":{"en":"Reference Pack","zh":"参考规则包"},"description":"Minimal self-contained synthetic ModPack for core engine tests and mod authoring.","assets_manifest":"assets/manifest.yaml"}"#;
const SANDBOX_RULES_JSON: &str = r#"{"schema_version":2,"world":{"tick_rate":20,"max_fight_ticks":2360,"default_research_limit":4,"super_deployment":{"travel_time":8,"life_rate":0.4},"core_score_rates":{"support":0.25,"rebirth":0.25,"team_changed":0.25},"ground_fire":{"damage":50,"interval":0.2},"experience":{"assist_kill_exp_rate":1,"assist_exp_range":65}},"units":{"brawler":{"deployable":true,"max_level":9,"formation":{"members":1,"slot_size":30,"footprint":{"width":30,"depth":30}},"domain":"ground","size":"medium","max_life":15000,"collision_radius":10,"move_speed":14,"rotate_speed":120,"has_body":false,"rvo":{"outer_radius":12,"inner_radius":8,"size":"xl","collider_priority":8,"priority":0.005},"price":{"supply":200},"experience":{"upgrade_exp":[800,1600,2400,3200,4000,4800,5600,6400],"loot_exp":[200,400,600,800,1000,1200,1400,1600,1800]},"core_score":200,"main_weapon":{"targets":"ground","range":1,"attack_half_angle":45,"quick_switch_target":false,"melee":true,"timing":{"interval":1.0,"interval_offset":0.1,"prepare":0.2,"attack_point":0.1,"cooling":0.1},"delivery":"instant","splash_radius":5,"damage":3000},"technologies":{"armor_plates":{"supply":200,"effects":[{"type":"stat_modifiers","armor_add":[50,100,150,200,250,300,350,400,450]}]},"heavy_plating":{"supply":200,"effects":[{"type":"stat_modifiers","max_life_rate":0.5}]},"close_quarters_stance":{"supply":200,"effects":[{"type":"behavior","template":"proximity_stance","params":{"threshold":25,"damage_rate":0.5,"move_speed_add":4}}]}}},"guardian":{"deployable":true,"max_level":9,"formation":{"members":1,"slot_size":40,"footprint":{"width":40,"depth":40}},"domain":"ground","size":"huge","max_life":25000,"collision_radius":16,"move_speed":7,"rotate_speed":60,"has_body":true,"rvo":{"outer_radius":18,"inner_radius":14,"size":"xxl","collider_priority":10,"priority":0.005},"price":{"supply":400,"unlock_supply":200},"experience":{"upgrade_exp":[1200,2400,3600,4800,6000,7200,8400,9600],"loot_exp":[400,800,1200,1600,2000,2400,2800,3200,3600]},"core_score":400,"main_weapon":{"targets":"ground","range":110,"attack_half_angle":25,"timing":{"interval":2.4,"interval_offset":0.3,"prepare":0.4,"attack_point":0.1,"cooling":0.2},"delivery":{"type":"projectile","release_interval":0.2,"speed":300},"splash_radius":8,"damage":2500},"technologies":{"field_optics":{"supply":300,"effects":[{"type":"stat_modifiers","attack_range_add":30}]}}},"gunship":{"deployable":true,"max_level":9,"formation":{"members":4,"slot_size":20,"footprint":{"width":40,"depth":30}},"domain":"air","size":"medium","max_life":1200,"collision_radius":6,"move_speed":16,"rotate_speed":120,"has_body":false,"rvo":{"outer_radius":6,"inner_radius":4,"size":"m","collider_priority":5,"priority":0.006},"price":{"supply":200},"experience":{"upgrade_exp":[700,1400,2100,2800,3500,4200,4900,5600],"loot_exp":[50,100,150,200,250,300,350,400,450]},"core_score":50,"main_weapon":{"targets":"both","range":80,"attack_half_angle":30,"timing":{"interval":1.6,"interval_offset":0.2,"prepare":0.2,"attack_point":0.1,"cooling":0.1},"delivery":{"type":"projectile","release_interval":0.2,"speed":400},"damage":400},"technologies":{"afterburner":{"supply":200,"effects":[{"type":"stat_modifiers","move_speed_add":5},{"type":"deployment_trait","trait":"free_redeploy"}]}}},"sniper":{"deployable":true,"max_level":9,"formation":{"members":1,"slot_size":20,"footprint":{"width":20,"depth":20}},"domain":"ground","size":"medium","max_life":1500,"collision_radius":8,"move_speed":8,"rotate_speed":70,"has_body":true,"rvo":{"outer_radius":8,"inner_radius":4,"size":"l","collider_priority":6,"priority":0.006},"price":{"supply":100},"experience":{"upgrade_exp":[650,1400,2200,3000,3800,4600,5400,6200],"loot_exp":[100,200,300,400,500,600,700,800,900]},"core_score":100,"main_weapon":{"targets":"both","range":140,"attack_half_angle":20,"timing":{"interval":3.0,"interval_offset":0.4,"prepare":0.5,"attack_point":0.1,"cooling":0.2},"delivery":{"type":"projectile","release_interval":0.2,"speed":500},"damage":2000},"technologies":{"double_burst":{"supply":300,"deferred":true},"long_barrel":{"supply":200,"effects":[{"type":"stat_modifiers","attack_range_add":40}]}},"variants":{"elite":{"supply":0,"effects":[{"type":"stat_modifiers","damage_rate":0.1}]}}},"tank":{"deployable":true,"max_level":9,"formation":{"members":5,"slot_size":10,"footprint":{"width":50,"depth":20}},"domain":"ground","size":"medium","max_life":3000,"collision_radius":6,"move_speed":9,"rotate_speed":80,"has_body":true,"rvo":{"outer_radius":6,"inner_radius":4,"size":"m","collider_priority":6,"priority":0.006},"price":{"supply":200},"experience":{"upgrade_exp":[800,1600,2400,3200,4000,4800,5600,6400],"loot_exp":[40,80,120,160,200,240,280,320,360]},"core_score":40,"main_weapon":{"targets":"ground","range":95,"attack_half_angle":25,"timing":{"interval":4.0,"interval_offset":0.4,"prepare":0.3,"attack_point":0.1,"cooling":0.2},"delivery":{"type":"projectile","release_interval":0.2,"speed":320},"splash_radius":6,"damage":600},"technologies":{"high_explosive":{"supply":200,"effects":[{"type":"stat_modifiers","splash_range_add":5}]}}},"trooper":{"deployable":true,"max_level":9,"formation":{"members":12,"slot_size":10,"footprint":{"width":50,"depth":20}},"domain":"ground","size":"small","max_life":200,"collision_radius":2.5,"move_speed":10,"rotate_speed":150,"has_body":false,"rvo":{"outer_radius":3,"inner_radius":2,"size":"s","collider_priority":4,"priority":0.008},"price":{"supply":100},"experience":{"upgrade_exp":[500,1000,1500,2000,2500,3000,3500,4000],"loot_exp":[10,20,30,40,50,60,70,80,90]},"core_score":10,"main_weapon":{"targets":"both","range":75,"attack_half_angle":25,"timing":{"interval":1.5,"interval_offset":0.2,"prepare":0.2,"attack_point":0.1,"cooling":0.1},"delivery":{"type":"projectile","release_interval":0.2,"speed":360},"damage":60},"technologies":{"long_barrel":{"supply":200,"effects":[{"type":"stat_modifiers","attack_range_add":30}]},"rapid_fire":{"supply":200,"effects":[{"type":"stat_modifiers","attack_interval_rate":-0.25}]},"wide_formation":{"supply":200,"effects":[{"type":"deployment_trait","trait":"rvo_team_group"},{"type":"behavior","template":"dynamic_rvo_spacing","params":{"move_radius":6,"near_target_threshold":25}}]}}}},"structures":{"defensive_wall":{"kind":"fortification","footprint":{"width":60,"depth":10},"segment_offsets":[-24,-12,0,12,24],"recovers":50,"max_life":1200,"rotate_speed":120,"exp":6,"collider_priority":5,"radius":4,"enable_block":true},"energy_tower":{"kind":"tower","footprint":{"width":20,"depth":20},"max_life":3000,"exp":100,"radius":10,"collision_enabled":true,"levels":[{"life_add":0,"loss_buff":"tower_loss_lv0","loss_duration":9},{"life_add":20000,"loss_buff":"tower_loss_lv1","loss_duration":7,"supply":100},{"life_add":36000,"loss_buff":"tower_loss_lv2","loss_duration":5,"supply":150},{"life_add":72000,"loss_buff":"tower_loss_lv3","loss_duration":3,"supply":250},{"life_add":104000,"loss_buff":"tower_loss_lv4","loss_duration":1,"supply":300}],"destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,"move_speed_rate":-0.8,"damage_rate":-0.9,"amplify_damage_rate":0.5},"actions":{"enhanced_range":{"supply":100,"filter":{"attack_kind":"ranged"},"effects":[{"type":"stat_modifiers","attack_range_add":15}]},"high_mobility":{"supply":100,"effects":[{"type":"stat_modifiers","move_speed_add":3}]},"mass_recruit":{"supply":50,"economy":{"shop_buy_count":1,"granted":1}}}},"research_center":{"kind":"tower","footprint":{"width":20,"depth":20},"max_life":3000,"exp":100,"radius":10,"collision_enabled":true,"levels":[{"life_add":0,"loss_buff":"tower_loss_lv0","loss_duration":9},{"life_add":20000,"loss_buff":"tower_loss_lv1","loss_duration":7,"supply":100},{"life_add":36000,"loss_buff":"tower_loss_lv2","loss_duration":5,"supply":150},{"life_add":72000,"loss_buff":"tower_loss_lv3","loss_duration":3,"supply":250},{"life_add":104000,"loss_buff":"tower_loss_lv4","loss_duration":1,"supply":300}],"destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,"move_speed_rate":-0.8,"damage_rate":-0.9,"amplify_damage_rate":0.5},"upgrades":{"attack_boost":{"supply":100,"effects":[{"type":"stat_modifiers","damage_rate":0.12}]},"defense_boost":{"supply":100,"effects":[{"type":"stat_modifiers","max_life_rate":0.12}]}}}},"contraptions":{"interceptor":{"category":"interceptor","supply":100,"footprint":{"width":30,"depth":30},"max_life":4000,"exp":0,"slot_size":30,"path_radius":3,"collider_priority":8,"intercept":{"attack":60000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.025,"lower_limit":0.3,"rise":0.001,"probability":1}},"missile":{"category":"missile","supply":50,"damage":5000,"max_life":300000,"trigger_range":120,"splash_radius":40,"speed":65,"interceptible":true,"buff":{"slug":"missile_slow","duration":14,"move_speed_rate":-0.65}},"shield":{"category":"shield","supply":100,"energy":40000,"radius":70}},"equipments":{"jump_thruster":{"card":{"supply":100},"effects":[{"type":"stat_modifiers","skill_scope":"main","move_speed_add":4},{"type":"deployment_trait","trait":"free_redeploy"}]},"range_optic":{"card":{"supply":100},"filter":{"attack_kind":"ranged"},"effects":[{"type":"stat_modifiers","skill_scope":"main","attack_range_add":20}]},"vital_core":{"card":{"supply":100},"effects":[{"type":"stat_modifiers","skill_scope":"main","max_life_rate":0.3}]}},"perks":{"command_officer":{"supply":100,"economy":{"shop_buy_count":1}},"supply_officer":{"core_hp_delta":0,"economy":{"round_supply":100}},"tactical_officer":{"supply":100,"effects":[{"type":"stat_modifiers","damage_rate":0.15}]}},"tactics":{"oil_drop":{"cooldown":{"initial":0,"spent":2},"card":{"supply":100},"deployment":{"positions":2,"shape":{"type":"line","width":30,"length":105},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":7,"rounds":2,"start_time":0,"fire_life_time":10,"buff":{"slug":"oil_drop_slow","duration":1,"debuff":true,"move_speed_rate":-0.5}}},"orbital_strike":{"cooldown":{"initial":0,"spent":3},"card":{"supply":150},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":4000,"count":1,"start_time":2}},"recover":{"cooldown":{"initial":0,"spent":1},"card":{"supply":0},"effect":{"category":"deployment_action","action":"recovery"}},"redeploy":{"cooldown":{"initial":0,"spent":1},"card":{"supply":50},"effect":{"category":"deployment_action","action":"redeploy"}},"shield_drop":{"cooldown":{"initial":0,"spent":2},"card":{"supply":100},"deployment":{"positions":1,"shape":{"type":"circle","radius":70},"map_rule":"overlap"},"effect":{"category":"shield","energy":40000,"start_time":0}},"training":{"cooldown":{"initial":0,"spent":2},"card":{"supply":100},"effect":{"category":"deployment_action","action":"training"}}},"maps":{"arena_default":{"regions":{"south_main":{"type":"main","x":-300,"y":-310,"width":600,"height":300},"north_main":{"type":"main","x":-300,"y":10,"width":600,"height":300},"north_west_flank":{"type":"flank","x":-360,"y":10,"width":60,"height":300},"north_east_flank":{"type":"flank","x":300,"y":10,"width":60,"height":300},"south_west_flank":{"type":"flank","x":-360,"y":-310,"width":60,"height":300},"south_east_flank":{"type":"flank","x":300,"y":-310,"width":60,"height":300}},"slots":{"south":{"facing":"north","regions":["south_main","north_west_flank","north_east_flank"]},"north":{"facing":"south","regions":["north_main","south_east_flank","south_west_flank"]}},"structures":{"south_energy":{"type":"energy_tower","slot":"south","x":-140,"y":-170},"south_research":{"type":"research_center","slot":"south","x":140,"y":-170},"north_research":{"type":"research_center","slot":"north","x":-140,"y":170},"north_energy":{"type":"energy_tower","slot":"north","x":140,"y":170}},"structure_order":["south_energy","south_research","north_research","north_energy"]}},"modes":{"standard_1v1":{"scripts":{"mode.star":"def initialize(mode):\n    pass\n"}}}}"#;
const SANDBOX_MODE_STAR: &str = r#"load("economy.star", _init_economy = "configure")
load("opening.star", _init_opening = "configure")
load("reinforcements.star", _init_reinforcements = "configure")
load("pool.star", _init_pool = "configure_catalog", _refresh = "refresh", _eligible = "eligible_cards", _choose = "on_choose")

def initialize(mode):
    _init_economy(mode)
    _init_opening(mode)
    _init_reinforcements(mode)
    _init_pool(mode.catalog)

refresh = _refresh
eligible_cards = _eligible
on_choose = _choose
"#;
const SANDBOX_ECONOMY_STAR: &str = "def configure(mode):\n    mode.economy.set_technology_repeat_step(200)\n    mode.economy.set_reinforce_decline(50)\n    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)\n";
const SANDBOX_OPENING_STAR: &str = r#"def configure(mode):
    mode.opening.set_default_scenario("arena_default")
    mode.opening.set_scenario_defaults(
        slots = ["south", "north"],
        structure_groups = ["group_71"],
        centers = [(0, -160), (0, -160)],
        core_hp = [4000],
        max_round = 40,
    )
    mode.opening.add_scenario("arena_default", map = "arena_default")
    mode.opening.add_structure_group("group_71", [("defensive_wall", 140, 105)])
    mode.opening.add_starter("vanguard_squad", ["trooper", "sniper"], core_hp_delta = 0)
    mode.opening.add_specialist("supply_officer")
"#;
const SANDBOX_REINFORCEMENTS_STAR: &str = r#"def configure(mode):
    mode.reinforcements.set_counts(ordinary = 4, unit = 4)
    for (unit, supply) in [
        ("trooper", 50),
        ("sniper", 50),
        ("brawler", 100),
        ("tank", 100),
        ("gunship", 100),
    ]:
        mode.reinforcements.add_unit_card(unit, 1, 1, 2, supply)
    for (rnd, supply) in [(2, 50), (5, 150), (8, 400), (11, 700)]:
        mode.reinforcements.set_unit_decline_supply(rnd, supply)
    mode.reinforcements.add_unit_pool("pool_1", [2, 5, 8, 11])
    mode.reinforcements.set_weights(2, [100, 0, 0, 0])
"#;
const SANDBOX_ASSETS_MANIFEST_JSON: &str = r##"{"schema_version":1,"i18n":{"en":"i18n/en.yaml","zh":"i18n/zh.yaml"},"visuals":{"defaults":{"skills":{"direct":{"vfx":{"preset":"builtin:melee_arc","params":{"color":"#ff9f43"}}},"laser":{"vfx":{"preset":"builtin:beam","params":{"inner":"#ffffff","outer":"#3f78ff","width":2.0}}},"projectile":{"vfx":{"preset":"builtin:projectile","params":{"color":"#ffd166"}}}},"shields":{"default":{"preset":"builtin:shield_dome","params":{"color":"#38bdf8","opacity":0.35}}},"terrains":{"oil":{"preset":"builtin:ground_patch","params":{"color":"#1f2937"}}}},"units":{"brawler":{"skills":{"main":{"anim":{"type":"melee_swing","windup_s":0.2,"duration_s":0.5},"vfx":{"preset":"builtin:melee_arc","params":{"color":"#ff9f43"}}}}},"guardian":{"skills":{"main":{"vfx":{"preset":"builtin:projectile","params":{"color":"#60a5fa","trail":1.4}}}}},"gunship":{"skills":{"main":{"vfx":{"preset":"builtin:projectile","params":{"color":"#fbbf24"}}}}},"sniper":{"skills":{"main":{"vfx":{"preset":"builtin:beam","params":{"fade_s":0.25,"inner":"#ffffff","outer":"#38bdf8","width":1.6}}}}},"tank":{"skills":{"main":{"vfx":{"preset":"builtin:projectile","params":{"color":"#fb923c","scale":1.2}}}}},"trooper":{"skills":{"main":{"vfx":{"preset":"builtin:projectile","params":{"color":"#fde047","scale":0.7}}}}}},"technologies":{"brawler":{"armor_plates":{"visual_overrides":{"skills.main.vfx.params":{"color":"#94a3b8"}}},"heavy_plating":{"visual_overrides":{"skills.main.vfx.params":{"color":"#cbd5e1"}}}},"guardian":{"field_optics":{"visual_overrides":{"skills.main.vfx.params":{"color":"#93c5fd"}}}},"gunship":{"afterburner":{"visual_overrides":{"skills.main.vfx.params":{"color":"#f97316"}}}},"sniper":{"double_burst":{"visual_overrides":{"skills.main.vfx.params":{"outer":"#a855f7","width":2.1}}},"long_barrel":{"visual_overrides":{"skills.main.vfx.params":{"fade_s":0.35}}}},"tank":{"high_explosive":{"visual_overrides":{"skills.main.vfx.params":{"color":"#f97316","impact_preset":"builtin:explosion_ring"}}}},"trooper":{"long_barrel":{"visual_overrides":{"skills.main.vfx.params":{"color":"#fef08a"}}},"rapid_fire":{"visual_overrides":{"skills.main.vfx.params":{"color":"#facc15"}}}}},"tactics":{"oil_drop":{"telegraph":{"preset":"builtin:area_ring","params":{"color":"#475569"}},"vfx":{"preset":"builtin:ground_patch","params":{"color":"#1f2937"}}},"orbital_strike":{"telegraph":{"preset":"builtin:area_ring","params":{"color":"#ef4444"}},"vfx":{"preset":"builtin:orbital_beam","params":{"color":"#f97316"}}},"shield_drop":{"telegraph":{"preset":"builtin:area_ring","params":{"color":"#38bdf8"}},"vfx":{"preset":"builtin:shield_dome","params":{"color":"#38bdf8"}}}},"structures":{"interceptor":{"vfx":{"preset":"builtin:beam","params":{"color":"#22d3ee","width":1.0}}}}}}"##;
const SANDBOX_I18N_EN_JSON: &str = r#"{"units":{"brawler":{"name":"Brawler","summary":"Heavy melee assault mech built to absorb front-line pressure."},"guardian":{"name":"Guardian","summary":"Super-heavy artillery titan delivering splash fire from long range."},"gunship":{"name":"Gunship","summary":"Fast aerial squad effective against both ground and air targets."},"sniper":{"name":"Sniper","summary":"Long-range precision unit specializing in high single-target damage."},"tank":{"name":"Tank","summary":"Armored medium squad with explosive shells for clearing swarms."},"trooper":{"name":"Trooper","summary":"Versatile light infantry squad providing cheap screen and steady fire."}},"technologies":{"brawler":{"armor_plates":{"name":"Armor Plates","effect":"Reduces incoming damage per hit by {reduce_damage_value}."},"heavy_plating":{"name":"Heavy Plating","effect":"Increases maximum health by {life_rate}."}},"guardian":{"field_optics":{"name":"Field Optics","effect":"Increases attack range by {attack_range_value}."}},"gunship":{"afterburner":{"name":"Afterburner","effect":"Increases movement speed by {speed_value}."}},"sniper":{"double_burst":{"name":"Double Burst","effect":"Fires {projectile_count} additional projectile per volley."},"long_barrel":{"name":"Long Barrel","effect":"Increases attack range by {attack_range_value}."}},"tank":{"high_explosive":{"name":"High Explosive","effect":"Expands splash radius by {splash_range}."}},"trooper":{"long_barrel":{"name":"Long Barrel","effect":"Increases attack range by {attack_range_value}."},"rapid_fire":{"name":"Rapid Fire","effect":"Reduces attack interval for faster sustained fire."}}},"equipments":{"jump_thruster":{"name":"Jump Thruster","effect":"Increases movement speed by {speed_value} and enables rapid repositioning."},"range_optic":{"name":"Range Optic","effect":"Increases attack range by {attack_range_value}."},"vital_core":{"name":"Vital Core","effect":"Boosts maximum health of the equipped formation."}},"tactics":{"oil_drop":{"name":"Oil Drop","effect":"Deploys a slowing oil field in the target area."},"orbital_strike":{"name":"Orbital Strike","effect":"Calls down an orbital blast dealing heavy area damage."},"recover":{"name":"Field Recovery","effect":"Recovers a friendly formation or wall for supply."},"redeploy":{"name":"Tactical Redeploy","effect":"Relocates a friendly formation to a new deployment slot."},"shield_drop":{"name":"Shield Drop","effect":"Drops a protective energy dome over the target zone."},"training":{"name":"Field Training","effect":"Grants immediate combat experience to a friendly formation."}},"perks":{"command_officer":{"name":"Command Officer","effect":"Grants an additional recruitment slot each round."},"supply_officer":{"name":"Logistics Officer","effect":"Provides +{supply_per_round} bonus supply each round."},"tactical_officer":{"name":"Tactical Officer","effect":"Increases attack damage of all friendly units."}},"variants":{"sniper":{"elite":{"name":"Elite Sniper","effect":"Boosts Sniper attack damage."}}},"facility_actions":{"enhanced_range":{"name":"Enhanced Range","effect":"Temporarily extends ranged unit attack distance."},"high_mobility":{"name":"High Mobility","effect":"Temporarily boosts movement speed of all friendly units."},"mass_recruit":{"name":"Mass Recruit","effect":"Grants an extra recruitment charge for the current round."}},"structures":{"defensive_wall":{"name":"Defensive Wall"},"energy_tower":{"name":"Energy Tower"},"interceptor":{"name":"Missile Interceptor"},"research_center":{"name":"Research Center"}}}"#;
const SANDBOX_I18N_ZH_JSON: &str = r#"{"units":{"brawler":{"name":"重锤机甲","summary":"高护甲近战突击单位，擅长承伤与突破前排。"},"guardian":{"name":"守护泰坦","summary":"超重型远程火力单位，具备范围溅射压制能力。"},"gunship":{"name":"武装艇","summary":"高速空中编队，可同时打击地面与空中目标。"},"sniper":{"name":"狙击手","summary":"超远射程精准单位，擅长单点高额爆发。"},"tank":{"name":"主战坦克","summary":"装甲中型编队，以溅射炮火清理集群单位。"},"trooper":{"name":"步兵班","summary":"廉价轻型泛用编队，用于掩护与持续输出。"}},"technologies":{"brawler":{"armor_plates":{"name":"重型装甲","effect":"每次受击降低 {reduce_damage_value} 点伤害。"},"heavy_plating":{"name":"强化护板","effect":"按 {life_rate} 比例提升最大生命值。"}},"guardian":{"field_optics":{"name":"远距光学","effect":"攻击射程提升 {attack_range_value}。"}},"gunship":{"afterburner":{"name":"加力引擎","effect":"移动速度提升 {speed_value}。"}},"sniper":{"double_burst":{"name":"双发连射","effect":"主武器单次齐射额外发射 {projectile_count} 枚弹药。"},"long_barrel":{"name":"加长枪管","effect":"攻击射程提升 {attack_range_value}。"}},"tank":{"high_explosive":{"name":"高爆弹药","effect":"溅射范围扩大 {splash_range}。"}},"trooper":{"long_barrel":{"name":"加长枪管","effect":"攻击射程提升 {attack_range_value}。"},"rapid_fire":{"name":"速射机构","effect":"缩短攻击间隔以提升持续射速。"}}},"equipments":{"jump_thruster":{"name":"跃迁推进器","effect":"提升 {speed_value} 移动速度并支持快速转场。"},"range_optic":{"name":"增程瞄具","effect":"攻击射程提升 {attack_range_value}。"},"vital_core":{"name":"生命核心","effect":"提升所穿戴编队的最大生命值。"}},"tactics":{"oil_drop":{"name":"空投油污","effect":"在目标区域部署减速油污地形。"},"orbital_strike":{"name":"轨道打击","effect":"召唤轨道轰炸对目标区域造成高额伤害。"},"recover":{"name":"战场回收","effect":"回收己方编队或防御建筑以换取补给。"},"redeploy":{"name":"战术重部署","effect":"将己方编队重新部署到新位置。"},"shield_drop":{"name":"空投护盾","effect":"在目标区域部署能量防护罩。"},"training":{"name":"实战训练","effect":"使目标己方编队立即获得战斗经验。"}},"perks":{"command_officer":{"name":"指挥专家","effect":"每回合额外获得 1 次招募次数。"},"supply_officer":{"name":"后勤专精","effect":"每回合额外提供 +{supply_per_round} 补给。"},"tactical_officer":{"name":"战术专家","effect":"提升全体己方单位的攻击伤害。"}},"variants":{"sniper":{"elite":{"name":"精英狙击手","effect":"提升狙击手编队的攻击伤害。"}}},"facility_actions":{"enhanced_range":{"name":"强化射程","effect":"本回合提升远程单位攻击射程。"},"high_mobility":{"name":"高速机动","effect":"本回合提升全体己方单位移动速度。"},"mass_recruit":{"name":"扩编征召","effect":"本回合额外获得 1 次单位招募次数。"}},"structures":{"defensive_wall":{"name":"防御城墙"},"energy_tower":{"name":"能量塔"},"interceptor":{"name":"导弹拦截器"},"research_center":{"name":"研究中心"}}}"#;

/// Returns a fresh [`TestPackBuilder`] pre-populated with the full neutral
/// sandbox catalog (6 units, 3 contraptions, 6 tactics, 3 equipments,
/// 3 perks, 1 unit variant, facility actions/upgrades, 2 behavior templates, and
/// `standard_1v1` mode), with zero disk I/O.
#[must_use]
pub fn sandbox_builder() -> TestPackBuilder {
    let mut manifest_val: serde_json::Value =
        serde_json::from_str(SANDBOX_MANIFEST_JSON).expect("valid sandbox manifest JSON");
    manifest_val
        .as_object_mut()
        .expect("sandbox manifest object")
        .insert(
            "schema_version".to_owned(),
            serde_json::Value::from(PACK_SCHEMA_VERSION),
        );
    let mut manifest: PackManifest =
        serde_json::from_value(manifest_val).expect("valid sandbox manifest");
    manifest.assets_manifest = None;
    let mut rules_val: serde_json::Value =
        serde_json::from_str(SANDBOX_RULES_JSON).expect("valid sandbox rules JSON");
    rules_val
        .as_object_mut()
        .expect("sandbox rules object")
        .insert(
            "schema_version".to_owned(),
            serde_json::Value::from(PACK_RULES_SCHEMA_VERSION),
        );
    rules_val["modes"]["standard_1v1"]["scripts"] = serde_json::json!({
        "mode.star": SANDBOX_MODE_STAR,
        "economy.star": SANDBOX_ECONOMY_STAR,
        "opening.star": SANDBOX_OPENING_STAR,
        "reinforcements.star": SANDBOX_REINFORCEMENTS_STAR,
        "pool.star": super::test_pool_script(
            &["tactical_officer", "command_officer"],
            &[
                "tactical_officer",
                "command_officer",
                "range_optic",
                "vital_core",
            ],
        ),
    });
    let rules: PackRules = serde_json::from_value(rules_val).expect("valid sandbox rules");
    TestPackBuilder {
        manifest,
        rules,
        sources: std::collections::BTreeMap::new(),
    }
    .with_fsm(
        "dynamic_rvo_spacing",
        r"skill
param move_radius: meters
param near_target_threshold: meters
initial spread

state spread {
    overlay rvo_team_radius(radius: move_radius)
    on post_move if guard.lock_target_edge_distance(op: le, value: near_target_threshold) -> engaged
}

state engaged {
    on post_move if !guard.lock_target_edge_distance(op: le, value: near_target_threshold) -> spread
}
",
    )
    .with_fsm(
        "proximity_stance",
        r"skill
param threshold: meters
param damage_rate: rate
param move_speed_add: meters
initial standard

state standard {
    on post_move if guard.lock_target_edge_distance(op: le, value: threshold) -> engaged
}

state engaged {
    overlay stat_modifiers(damage_rate, move_speed_add)
    on post_move if !guard.lock_target_edge_distance(op: le, value: threshold) -> standard
}
",
    )
}

/// Returns a cached read-only in-memory neutral sandbox [`ModPack`].
#[must_use]
pub fn sandbox_pack() -> &'static ModPack {
    static PACK: OnceLock<ModPack> = OnceLock::new();
    PACK.get_or_init(|| sandbox_builder().build())
}

/// Materializes the neutral sandbox pack (including thin `assets/` manifest
/// and `en`/`zh` i18n tables) as a canonical `ModPack` v2 directory tree under
/// `dir` for tests exercising directory loaders, overlays, `.mpack` archives,
/// assets, or CLI commands.
///
/// # Errors
///
/// Returns an error if writing any file fails.
pub fn write_sandbox_dir(dir: &Path) -> Result<PathBuf, String> {
    let mut builder = sandbox_builder();
    builder.manifest.assets_manifest = Some("assets/manifest.yaml".to_owned());
    builder.write_to_dir(dir)?;
    let assets_dir = dir.join("assets");
    let i18n_dir = assets_dir.join("i18n");
    fs::create_dir_all(&i18n_dir)
        .map_err(|e| format!("cannot create {}: {e}", i18n_dir.display()))?;
    let manifest_val: serde_json::Value = serde_json::from_str(SANDBOX_ASSETS_MANIFEST_JSON)
        .map_err(|e| format!("invalid sandbox assets manifest: {e}"))?;
    let en_val: serde_json::Value = serde_json::from_str(SANDBOX_I18N_EN_JSON)
        .map_err(|e| format!("invalid sandbox i18n en: {e}"))?;
    let zh_val: serde_json::Value = serde_json::from_str(SANDBOX_I18N_ZH_JSON)
        .map_err(|e| format!("invalid sandbox i18n zh: {e}"))?;
    super::write_yaml(&assets_dir.join("manifest.yaml"), &manifest_val)?;
    super::write_yaml(&i18n_dir.join("en.yaml"), &en_val)?;
    super::write_yaml(&i18n_dir.join("zh.yaml"), &zh_val)?;
    Ok(dir.to_path_buf())
}
