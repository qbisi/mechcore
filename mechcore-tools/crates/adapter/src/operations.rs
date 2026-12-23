use crate::il2cpp::{Api, Error as Il2CppError, FieldInfo, Object, argument, object_argument};
use crate::runtime::Runtime;
use mechcore_document::TOWER_COUNT;
use mechcore_protocol::{GameStatus, Operation, Request, Response};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug)]
struct WatchRuleObservation {
    custom_info_present: bool,
    competition: bool,
    member_count: Option<i32>,
    subtype: Option<i32>,
    close_reinforce: Option<bool>,
    reactor_changed: Option<bool>,
    extend_rule_count: Option<i32>,
    deploy_time: Option<i32>,
}

type EligibleWatchScene = (i32, i32, i32, i32, i32);

impl WatchRuleObservation {
    fn standard_subtype(&self) -> Option<i32> {
        (!self.competition
            && self.member_count == Some(2)
            && self.subtype == Some(STANDARD_ONE_V_ONE_SUBTYPE)
            && self.close_reinforce == Some(false)
            && self.reactor_changed == Some(false)
            && self.extend_rule_count == Some(0)
            && self.deploy_time == Some(0))
        .then_some(STANDARD_ONE_V_ONE_SUBTYPE)
    }

    fn diagnostic(&self) -> Value {
        json!({
            "custom_info_present": self.custom_info_present,
            "competition": self.competition,
            "member_count": self.member_count,
            "subtype": self.subtype,
            "close_reinforce": self.close_reinforce,
            "reactor_changed": self.reactor_changed,
            "extend_rule_count": self.extend_rule_count,
            "deploy_time": self.deploy_time,
        })
    }
}

const ENERGY_TOWER_KIND: i32 = 1;
const RESEARCH_CENTER_KIND: i32 = 2;

/// The native building kinds a side's building manager holds, one of each.
///
/// Which position holds which is per-side map data, so this is a set and never
/// a mapping: blue and red order their two towers oppositely on map 1021.
pub(crate) const FIXED_TOWER_KINDS: [i32; TOWER_COUNT] = [ENERGY_TOWER_KIND, RESEARCH_CENTER_KIND];

const OIL_GRID_SIZE: u32 = 12;
const OIL_GRID_MASK: u32 = (1 << OIL_GRID_SIZE) - 1;
#[derive(Clone)]
pub(crate) enum InternalOperation {
    Status,
    RefreshWatchScenes,
    StartEligibleWatch(crate::watch::Visits),
    SaveCurrentReplay(PathBuf),
    Tournament(crate::tournament::Step),
    StartCapture {
        round: i32,
        instruments: crate::capture::Instruments,
    },
    StopCapture,
}

pub fn execute(runtime: &mut Runtime, request: &Request) -> Response<Value> {
    operation_response(request.id, execute_inner(runtime, request))
}

pub(crate) fn execute_internal(
    runtime: &mut Runtime,
    request_id: u64,
    operation: InternalOperation,
) -> Response<Value> {
    let result = match operation {
        InternalOperation::Status => Ok(status(runtime)),
        InternalOperation::RefreshWatchScenes => refresh_watch_scenes(runtime),
        InternalOperation::StartEligibleWatch(visits) => start_eligible_watch(runtime, &visits),
        InternalOperation::SaveCurrentReplay(directory) => save_current_replay(runtime, &directory),
        InternalOperation::Tournament(step) => {
            return crate::tournament::on_main(runtime, request_id, step);
        }
        InternalOperation::StartCapture { round, instruments } => {
            crate::capture::start(round, instruments)
                .map(|()| json!({"started": true}))
                .map_err(OperationError::InvalidState)
        }
        InternalOperation::StopCapture => crate::capture::stop()
            .map(|()| json!({"stopped": true}))
            .map_err(OperationError::Rejected),
    };
    operation_response(request_id, result)
}

fn operation_response(id: u64, result: Result<Value, OperationError>) -> Response<Value> {
    match result {
        Ok(result) => Response::success(id, result),
        Err(OperationError::InvalidArguments(message)) => {
            Response::failure(id, "invalid_arguments", message)
        }
        Err(OperationError::InvalidState(message)) => {
            Response::failure(id, "invalid_game_state", message)
        }
        Err(OperationError::Rejected(message)) => {
            Response::failure(id, "game_rejected_operation", message)
        }
        Err(OperationError::Il2Cpp(error)) => {
            Response::failure(id, "il2cpp_error", error.to_string())
        }
        Err(OperationError::Il2CppContext(message)) => {
            Response::failure(id, "il2cpp_error", message)
        }
    }
}

#[derive(Debug)]
pub(crate) enum OperationError {
    InvalidArguments(String),
    InvalidState(String),
    Rejected(String),
    Il2Cpp(Il2CppError),
    Il2CppContext(String),
}

impl std::fmt::Display for OperationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArguments(message)
            | Self::InvalidState(message)
            | Self::Rejected(message)
            | Self::Il2CppContext(message) => f.write_str(message),
            Self::Il2Cpp(error) => error.fmt(f),
        }
    }
}

impl OperationError {
    fn context(self, context: &str) -> Self {
        match self {
            Self::InvalidArguments(message) => {
                Self::InvalidArguments(format!("{context}: {message}"))
            }
            Self::InvalidState(message) => Self::InvalidState(format!("{context}: {message}")),
            Self::Rejected(message) => Self::Rejected(format!("{context}: {message}")),
            Self::Il2Cpp(error) => Self::Il2CppContext(format!("{context}: {error}")),
            Self::Il2CppContext(message) => Self::Il2CppContext(format!("{context}: {message}")),
        }
    }
}

impl From<Il2CppError> for OperationError {
    fn from(value: Il2CppError) -> Self {
        Self::Il2Cpp(value)
    }
}

fn execute_inner(runtime: &mut Runtime, request: &Request) -> Result<Value, OperationError> {
    match request.operation {
        Operation::Status => Ok(status(runtime)),
        Operation::RecordReplayRound => Err(OperationError::InvalidState(
            "record_replay_round requires the runtime capture coordinator".into(),
        )),
        Operation::RecordWatchReplay => Err(OperationError::InvalidState(
            "record_watch_replay requires the runtime watch coordinator".into(),
        )),
        Operation::Tournament => Err(OperationError::InvalidState(
            "tournament requires the runtime network coordinator".into(),
        )),
        Operation::QuitMatch => quit_match(runtime),
        Operation::QuitGame => quit_game(runtime),
        Operation::Lease | Operation::Queue => Err(OperationError::InvalidState(
            "lease and queue are the scheduler's, not the game's".into(),
        )),
    }
}

fn status(runtime: &Runtime) -> Value {
    let api = runtime.api;
    let scene = runtime.active_scene_name().ok();
    let current_match = runtime.current_match();

    let status = if current_match.is_null() {
        if scene.as_deref().is_some_and(is_main_menu_scene) {
            GameStatus::MainMenu
        } else {
            GameStatus::Unknown
        }
    } else if classify_replay(api, current_match) == Some(true) {
        return match_status(runtime, current_match, GameStatus::Replay);
    } else if api
        .invoke_value::<bool>(current_match, "IsWatchMode", &mut [])
        .ok()
        == Some(true)
    {
        return match_status(runtime, current_match, GameStatus::Spectating);
    } else {
        GameStatus::Unknown
    };

    json!({"status": status})
}

fn match_status(runtime: &Runtime, current_match: *mut Object, status: GameStatus) -> Value {
    let api = runtime.api;
    let fight = runtime.current_fight();
    let deploying = (!fight.is_null())
        .then(|| api.invoke_value::<bool>(fight, "IsDeploying", &mut []).ok())
        .flatten();
    let fighting = (!fight.is_null())
        .then(|| api.invoke_value::<bool>(fight, "IsFighting", &mut []).ok())
        .flatten();
    let round_count = api
        .invoke_value::<i32>(current_match, "get_RoundCount", &mut [])
        .ok();
    let match_seed = api
        .invoke(current_match, "GetRandom", &mut [])
        .ok()
        .filter(|random| !random.is_null())
        .and_then(|random| api.invoke_value::<i32>(random, "GetSeed", &mut []).ok());
    let mut result = json!({
        "status": status,
        "round_count": round_count,
        "fight_ready": !fight.is_null(),
        "deploying": deploying,
        "fighting": fighting,
        "match_seed": match_seed
    });
    if status == GameStatus::Spectating {
        // A temporarily unavailable native detail is `null` here as everywhere
        // else in this snapshot: one failed read must not abort a watch that
        // has already been running for an hour.
        result["finished"] = api
            .invoke_value::<bool>(current_match, "get_IsFinished", &mut [])
            .ok()
            .map_or(Value::Null, Value::Bool);
        // What the server said the match was doing when this spectator joined.
        let server = find_proxy(runtime, "ServerProxy", "GameRiver.Client.ServerProxy")
            .ok()
            .flatten();
        result["live"] = crate::watch::live(api, server);
        // `BattleInfo.WatchDelay`, seconds the spectator runs behind.
        result["watch_delay"] = api
            .invoke(current_match, "GetBattleInfo", &mut [])
            .ok()
            .filter(|info| !info.is_null())
            .and_then(|info| {
                api.invoke_value::<i32>(info, "get_WatchDelay", &mut [])
                    .ok()
            })
            .map_or(Value::Null, Value::from);
    }
    result
}

const MATCH_FIRST_ROOM_FILTER: i32 = 5;
const STANDARD_ONE_V_ONE_SUBTYPE: i32 = 0;
const STANDARD_ONE_V_ONE_GAME_MODE: i32 = 0;
const STANDARD_ONE_V_ONE_MATCH_MODE: i32 = 0;
const MAX_WATCHERS_PER_SCENE: i32 = 300;

#[derive(Clone, Copy)]
struct WatchRuleFields {
    subtype: *mut FieldInfo,
    close_reinforce: *mut FieldInfo,
    reactor_changed: *mut FieldInfo,
    extend_rules: *mut FieldInfo,
    deploy_time: *mut FieldInfo,
}

/// Refresh the first page of match-made scenes through the same cache-resetting
/// path as the native lobby UI. The filter value is
/// `ERoomListFilter.MatchFirst`; room/custom lists are deliberately excluded.
fn refresh_watch_scenes(runtime: &Runtime) -> Result<Value, OperationError> {
    if !runtime.current_match().is_null() {
        return Err(OperationError::InvalidState(
            "watch-scene refresh requires main_menu with no active match".into(),
        ));
    }
    let Some(lobby) = find_proxy(runtime, "LobbyProxy", "GameRiver.Client.LobbyProxy")? else {
        return Ok(json!({"requested": false, "ready": false}));
    };
    let mut filter = MATCH_FIRST_ROOM_FILTER;
    runtime
        .api
        .invoke_void(
            lobby,
            "SwitchToRoomListFilter",
            &mut [argument(&mut filter)],
        )
        .map_err(OperationError::from)
        .map_err(|error| error.context("LobbyProxy.SwitchToRoomListFilter"))?;
    Ok(json!({"requested": true, "room_filter": "match_first"}))
}

/// Prefer unvisited scenes, then old visits, and fewer watchers within each group.
fn start_eligible_watch(
    runtime: &Runtime,
    visits: &crate::watch::Visits,
) -> Result<Value, OperationError> {
    if !runtime.current_match().is_null() {
        return Err(OperationError::InvalidState(
            "watch-scene selection requires main_menu with no active match".into(),
        ));
    }
    let api = runtime.api;
    let Some(lobby) = find_proxy(runtime, "LobbyProxy", "GameRiver.Client.LobbyProxy")? else {
        return Ok(json!({"started": false, "eligible_scenes": 0, "ready": false}));
    };
    let mut filter = MATCH_FIRST_ROOM_FILTER;
    let data = api.invoke(
        lobby,
        "GetRoomFilterDataByType",
        &mut [argument(&mut filter)],
    )?;
    if data.is_null() {
        return Ok(json!({"started": false, "eligible_scenes": 0}));
    }
    let scenes = api.invoke(data, "GetWatchScenes", &mut [])?;
    if scenes.is_null() {
        return Ok(json!({"started": false, "eligible_scenes": 0}));
    }

    let (mut eligible, observed) = scan_watch_scenes(runtime, scenes)?;
    let now = crate::watch::now();
    let cooling_down = eligible
        .iter()
        .filter(|scene| visits.priority(scene.1, now).is_none())
        .count();
    eligible.retain(|scene| visits.priority(scene.1, now).is_some());
    eligible.sort_unstable_by_key(|scene| (visits.priority(scene.1, now), *scene));
    let Some((watcher_num, scene_id, map_id, round, subtype)) = eligible.first().copied() else {
        return Ok(json!({
            "started": false,
            "eligible_scenes": 0,
            "cooling_down": cooling_down,
            "observed": observed,
        }));
    };
    let mut selected_scene_id = scene_id;
    crate::watch::forget();
    api.invoke_void(lobby, "WatchScene", &mut [argument(&mut selected_scene_id)])?;
    Ok(json!({
        "started": true,
        "eligible_scenes": eligible.len(),
        "scene_id": scene_id,
        "map_id": map_id,
        "round": round,
        "subtype": subtype,
        "competition": false,
        "watcher_num": watcher_num,
        "previously_visited": visits.priority(scene_id, now).is_some_and(|priority| priority.0),
        "entered_at_ms": now,
        "cooling_down": cooling_down,
        "observed": observed,
    }))
}

/// One scene of the lobby's cached page, with the subtype of its rules when
/// it is a standard 1v1: standard rules on a map whose setting is the
/// standard game and match mode.
#[derive(Clone, Copy)]
struct ScannedScene {
    scene_id: i32,
    map_id: i32,
    round: i32,
    watcher_num: i32,
    standard_subtype: Option<i32>,
}

fn scan_watch_scenes(
    runtime: &Runtime,
    scenes: *mut Object,
) -> Result<(Vec<EligibleWatchScene>, Value), OperationError> {
    let (scanned, first_eligible_round) = scan_scenes(runtime, scenes)?;
    let valid = |scene: &&ScannedScene| {
        scene.scene_id > 0
            && scene.map_id > 0
            && (0..MAX_WATCHERS_PER_SCENE).contains(&scene.watcher_num)
    };
    let later_rounds = scanned
        .iter()
        .filter(valid)
        .filter(|scene| scene.round >= 2)
        .collect::<Vec<_>>();
    let eligible = later_rounds
        .iter()
        .filter_map(|scene| {
            scene.standard_subtype.map(|subtype| {
                (
                    scene.watcher_num,
                    scene.scene_id,
                    scene.map_id,
                    scene.round,
                    subtype,
                )
            })
        })
        .collect::<Vec<_>>();
    Ok((
        eligible.clone(),
        json!({
            "total": list_count(runtime.api, scenes)?,
            "typed": scanned.len(),
            "round_two_or_later": later_rounds.len(),
            "standard": eligible.len(),
            "first_eligible_round": first_eligible_round,
        }),
    ))
}

/// Every `WatchScene` of the page, with whether it is a standard 1v1, and the
/// rule diagnostic of the first scene at round two or later for a refusal to show.
fn scan_scenes(
    runtime: &Runtime,
    scenes: *mut Object,
) -> Result<(Vec<ScannedScene>, Option<Value>), OperationError> {
    let api = runtime.api;
    let watch_scene_class = api.class("GRClient.dll", "GameRiver.Client", "WatchScene")?;
    let scene_id_field = api.field(watch_scene_class, "SceneID")?;
    let map_id_field = api.field(watch_scene_class, "MapID")?;
    let round_field = api.field(watch_scene_class, "Round")?;
    let watcher_num_field = api.field(watch_scene_class, "WatcherNum")?;
    let custom_info_field = api.field(watch_scene_class, "CustomInfo")?;
    let members_field = api.field(watch_scene_class, "Members")?;
    let custom_info_class = api.class("GRClient.dll", "GameRiver.Client", "RoomCustomInfo")?;
    let rule_fields = WatchRuleFields {
        subtype: api.field(custom_info_class, "ServerSubType")?,
        close_reinforce: api.field(custom_info_class, "CloseUnitReinforce")?,
        reactor_changed: api.field(custom_info_class, "IsReactorCoreChanged")?,
        extend_rules: api.field(custom_info_class, "ExtendRules")?,
        deploy_time: api.field(custom_info_class, "DeployTime")?,
    };
    let config = config_instance(runtime)?;
    let mut first_eligible_round = None;
    let mut scanned = Vec::new();
    for index in 0..list_count(api, scenes)? {
        let scene = list_item(api, scenes, index)?;
        let Some(class) = api.object_class(scene) else {
            continue;
        };
        if !api.class_is_or_inherits(class, watch_scene_class) {
            continue;
        }
        let scene_id: i32 = api.field_value(scene, scene_id_field)?;
        let map_id: i32 = api.field_value(scene, map_id_field)?;
        let round: i32 = api.field_value(scene, round_field)?;
        let watcher_num: i32 = api.field_value(scene, watcher_num_field)?;
        let custom_info: *mut Object = api.field_value(scene, custom_info_field)?;
        let members: *mut Object = api.field_value(scene, members_field)?;
        let match_info = api.invoke(scene, "get_matchInfo", &mut [])?;
        let rule_observation =
            observe_watch_rules(api, custom_info, match_info, members, &rule_fields)?;
        let mut diagnostic = rule_observation.diagnostic();
        diagnostic["scene_id"] = json!(scene_id);
        diagnostic["map_id"] = json!(map_id);
        diagnostic["watcher_num"] = json!(watcher_num);
        let mut standard_subtype = rule_observation.standard_subtype();
        if standard_subtype.is_some() {
            let mut requested_map = map_id;
            let setting = api.invoke(
                config,
                "GetMatchSettingOrNull",
                &mut [argument(&mut requested_map)],
            )?;
            if setting.is_null() {
                diagnostic["map_setting_present"] = json!(false);
                standard_subtype = None;
            } else {
                let game_mode = api.invoke_value::<i32>(setting, "get_GameMode", &mut [])?;
                let match_mode = api.invoke_value::<i32>(setting, "get_MatchMode", &mut [])?;
                diagnostic["map_setting_present"] = json!(true);
                diagnostic["game_mode"] = json!(game_mode);
                diagnostic["match_mode"] = json!(match_mode);
                if game_mode != STANDARD_ONE_V_ONE_GAME_MODE
                    || match_mode != STANDARD_ONE_V_ONE_MATCH_MODE
                {
                    standard_subtype = None;
                }
            }
        }
        if round >= 2 {
            first_eligible_round.get_or_insert(diagnostic);
        }
        scanned.push(ScannedScene {
            scene_id,
            map_id,
            round,
            watcher_num,
            standard_subtype,
        });
    }
    Ok((scanned, first_eligible_round))
}

fn observe_watch_rules(
    api: Api,
    custom_info: *mut Object,
    match_info: *mut Object,
    members: *mut Object,
    fields: &WatchRuleFields,
) -> Result<WatchRuleObservation, OperationError> {
    let member_count = (!members.is_null())
        .then(|| api.invoke_value::<i32>(members, "get_Count", &mut []))
        .transpose()?;
    if custom_info.is_null() {
        return Ok(WatchRuleObservation {
            custom_info_present: false,
            competition: !match_info.is_null(),
            member_count,
            subtype: None,
            close_reinforce: None,
            reactor_changed: None,
            extend_rule_count: None,
            deploy_time: None,
        });
    }
    let extend_rules: *mut Object = api.field_value(custom_info, fields.extend_rules)?;
    Ok(WatchRuleObservation {
        custom_info_present: true,
        competition: !match_info.is_null(),
        member_count,
        subtype: Some(api.field_value(custom_info, fields.subtype)?),
        close_reinforce: Some(api.field_value(custom_info, fields.close_reinforce)?),
        reactor_changed: Some(api.field_value(custom_info, fields.reactor_changed)?),
        extend_rule_count: (!extend_rules.is_null())
            .then(|| api.invoke_value::<i32>(extend_rules, "get_Count", &mut []))
            .transpose()?,
        deploy_time: Some(api.field_value(custom_info, fields.deploy_time)?),
    })
}

/// The native `SaveReplayCommand`'s `Replay(record)`, followed by the explicit-path
/// `MatchUtility.SaveReplay` branch: `GenerateBattleRecordData` and `SaveBinary`.
/// Never call `MatchProxy.SaveReplay`, which chooses the game's Replay directory.
fn save_current_replay(runtime: &Runtime, directory: &Path) -> Result<Value, OperationError> {
    let current = require_match(runtime)?;
    let api = runtime.api;
    if !api.invoke_value::<bool>(current, "IsWatchMode", &mut [])? {
        return Err(OperationError::InvalidState(
            "saving a watched replay requires a watch match".into(),
        ));
    }
    let module = find_match_module(runtime, current, "GameRiver", "ReplaySystem")?;
    let recorder = api.invoke(module, "GetBattleRecorder", &mut [])?;
    if recorder.is_null() {
        return Ok(json!({"ready": false}));
    }
    let record = api.invoke(recorder, "GetCurrentRecord", &mut [])?;
    if record.is_null() {
        return Ok(json!({"ready": false}));
    }
    let mut round = api.invoke_value::<i32>(current, "get_RoundCount", &mut [])?;
    if round < 1
        || !api.invoke_value::<bool>(record, "IsAvaliableRound", &mut [argument(&mut round)])?
    {
        return Ok(json!({"ready": false, "round": round}));
    }
    let info = api.invoke(record, "get_BattleInfo", &mut [])?;
    let battle_id = api.invoke(info, "get_BattleID", &mut [])?;
    let battle_id = api.string_to_rust(battle_id.cast())?;
    let (output, duplicate) = crate::watch::publish(directory, &battle_id, round, |path| {
        let serialize = || -> Result<(), Il2CppError> {
            let class = api.class("GRCore.dll", "GameRiver", "Replay")?;
            let replay = api.allocate_object(class)?;
            let constructor =
                api.class_method_with_parameter_types(class, ".ctor", &["GameRiver.BattleRecord"])?;
            api.invoke_raw(constructor, replay.cast(), &mut [object_argument(record)])?;
            let date_time = api.class("mscorlib.dll", "System", "DateTime")?;
            let now = api.invoke_static(date_time, "get_Now", &mut [])?;
            let mut now = api.unbox::<u64>(now, "DateTime.Now")?;
            api.invoke_void(replay, "set_CreateTime", &mut [argument(&mut now)])?;
            api.invoke_void(replay, "GenerateBattleRecordData", &mut [])?;
            let file = api.class("GRUtility.dll", "GameRiver", "FileUtility")?;
            let save = api.class_method_with_parameter_types(
                file,
                "SaveBinary",
                &["System.String", "System.Object"],
            )?;
            let path = api.string(&path.to_string_lossy())?;
            api.invoke_raw(
                save,
                std::ptr::null_mut(),
                &mut [object_argument(path), object_argument(replay)],
            )?;
            Ok(())
        };
        serialize().map_err(|error| error.to_string())
    })
    .map_err(OperationError::InvalidState)?;
    Ok(json!({
        "ready": true,
        "recorded": !duplicate,
        "duplicate": duplicate,
        "output": output,
        "battle_id": battle_id,
        "round": round,
        "finished": api.invoke_value::<bool>(current, "get_IsFinished", &mut [])?,
    }))
}

/// Retrieve an application-owned `PureMVC` proxy without relying on a generic
/// method instantiation being present in the IL2CPP method table. `ProxyGroup`
/// controls registration; constructing one here can race login initialization.
pub(crate) fn find_proxy(
    runtime: &Runtime,
    short_name: &str,
    full_name: &str,
) -> Result<Option<*mut Object>, OperationError> {
    let api = runtime.api;
    let facade_class = api.class("GRClient.dll", "GameRiver.Client", "GameFacade")?;
    let facade = api.invoke_static(facade_class, "get_Instance", &mut [])?;
    if facade.is_null() {
        return Err(OperationError::InvalidState(
            "GameFacade singleton is unavailable".into(),
        ));
    }
    let facade_base = api.class("GRUtility.dll", "PureMVC.Patterns.Facade", "Facade")?;
    let retrieve =
        api.class_method_with_parameter_types(facade_base, "RetrieveProxy", &["System.String"])?;
    let expected = api.class("GRClient.dll", "GameRiver.Client", short_name)?;
    for name in [full_name, short_name] {
        let managed_name = api.string(name)?;
        let proxy = api.invoke_raw(
            retrieve,
            facade.cast(),
            &mut [object_argument(managed_name)],
        )?;
        if proxy.is_null() {
            continue;
        }
        if api
            .object_class(proxy)
            .is_some_and(|class| api.class_is_or_inherits(class, expected))
        {
            return Ok(Some(proxy));
        }
    }
    Ok(None)
}

fn is_main_menu_scene(scene: &str) -> bool {
    let normalized: String = scene
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect();
    normalized == "mainmenu" || normalized == "mainscene"
}

pub(crate) fn classify_replay(api: Api, object: *mut Object) -> Option<bool> {
    let mut class = api.object_class(object)?;
    let mut replay = false;
    let mut derives_from_match = false;
    loop {
        let namespace = api.class_namespace(class);
        let name = api.class_name(class);
        if namespace == "GameRiver.Client" && name == "ReplayMatchBase" {
            replay = true;
        }
        if namespace == "GameRiver" && name == "Match" {
            derives_from_match = true;
        }
        let Some(parent) = api.class_parent(class) else {
            break;
        };
        class = parent;
    }
    derives_from_match.then_some(replay)
}

fn find_match_module(
    runtime: &Runtime,
    current: *mut Object,
    namespace: &str,
    name: &str,
) -> Result<*mut Object, OperationError> {
    let modules = runtime.api.invoke(current, "GetModules", &mut [])?;
    let mut found: *mut Object = std::ptr::null_mut();
    for index in 0..list_count(runtime.api, modules)? {
        let module = list_item(runtime.api, modules, index)?;
        let class = runtime.api.object_class(module).ok_or_else(|| {
            OperationError::InvalidState("match module has no runtime class".into())
        })?;
        if runtime.api.class_namespace(class) != namespace || runtime.api.class_name(class) != name
        {
            continue;
        }
        if !found.is_null() {
            return Err(OperationError::InvalidState(format!(
                "duplicate match module {namespace}.{name}"
            )));
        }
        found = module;
    }
    if found.is_null() {
        Err(OperationError::InvalidState(format!(
            "match module {namespace}.{name} is absent"
        )))
    } else {
        Ok(found)
    }
}

fn require_match(runtime: &Runtime) -> Result<*mut Object, OperationError> {
    let current = runtime.current_match();
    if current.is_null() {
        Err(OperationError::InvalidState("no active match".into()))
    } else {
        Ok(current)
    }
}

pub(crate) fn fight_replay(
    runtime: &Runtime,
    request_id: u64,
    path: &Path,
    round: i32,
) -> Response<Value> {
    operation_response(request_id, fight_replay_inner(runtime, path, round))
}

/// Fights a replay up to `round` headlessly, as the game's own
/// `SimpleSimulator` does: a `FastSimulationMatch` with no scene, whose sides
/// replay their records, run to its end inside this call.
///
/// This is `PlayReplayCommand.StartReplay`'s `BattleSetting` handed to
/// `MatchUtility.StartFastBattleSimulation` rather than to
/// `ClientAgent.CreateHost`. The rounds after `round` are dropped from the
/// record first, so the match ends with the round asked for.
/// `StartFastBattleSimulation` sets `ExternalConfig.fastBattleSimulation`
/// and clears `fastFightSimulation` and `enableBattleView` for good: while
/// the first is set `CreateHost` refuses every match that is not a replay,
/// and without the view a later match's units have no model to pose, so all
/// three are put back.
fn fight_replay_inner(runtime: &Runtime, path: &Path, round: i32) -> Result<Value, OperationError> {
    if !runtime.current_match().is_null() {
        return Err(OperationError::InvalidState(
            "record_replay_round requires main_menu with no active match".into(),
        ));
    }
    let path = path
        .to_str()
        .ok_or_else(|| OperationError::InvalidArguments("grbr path is not valid UTF-8".into()))?;
    let api = runtime.api;
    let core_utility = api.class("GRCore.dll", "GameRiver", "MatchUtility")?;
    let load =
        api.class_method_with_parameter_types(core_utility, "LoadReplay", &["System.String"])?;
    let replay = api.invoke_raw(
        load,
        std::ptr::null_mut(),
        &mut [object_argument(api.string(path)?)],
    )?;
    if replay.is_null() {
        return Err(OperationError::Rejected(format!(
            "the game could not load replay {path}"
        )));
    }
    api.invoke_void(replay, "LoadBattleRecord", &mut [])?;
    let record = api.invoke(replay, "GetBattleRecord", &mut [])?;
    if record.is_null() || !api.invoke_value::<bool>(record, "IsValid", &mut [])? {
        return Err(OperationError::Rejected(format!(
            "replay {path} holds no valid battle record"
        )));
    }
    let mut requested = round;
    if !api.invoke_value::<bool>(record, "IsAvaliableRound", &mut [argument(&mut requested)])? {
        return Err(OperationError::InvalidArguments(format!(
            "replay {path} cannot start at round {round}"
        )));
    }
    drop_rounds_after(api, record, round)?;
    let config = config_instance(runtime)?;
    let setting = replay_battle_setting(api, config, record, round, path)?;
    let extra = api.invoke(config, "get_extraSettings", &mut [])?;
    let extra_class = api.object_class(extra).ok_or_else(|| {
        OperationError::InvalidState("ExternalConfig has no runtime class".into())
    })?;
    let fast_battle = api.field(extra_class, "fastBattleSimulation")?;
    let fast_fight = api.field(extra_class, "fastFightSimulation")?;
    let battle_view = api.field(extra_class, "enableBattleView")?;
    let saved_battle = api.field_value::<bool>(extra, fast_battle)?;
    let saved_fight = api.field_value::<bool>(extra, fast_fight)?;
    let saved_view = api.field_value::<bool>(extra, battle_view)?;
    let client_utility = api.class("GRClient.dll", "GameRiver.Client", "MatchUtility")?;
    let fought = api.invoke_static(
        client_utility,
        "StartFastBattleSimulation",
        &mut [object_argument(setting)],
    );
    Api::set_field_value(extra, fast_battle, saved_battle)?;
    Api::set_field_value(extra, fast_fight, saved_fight)?;
    Api::set_field_value(extra, battle_view, saved_view)?;
    fought?;
    Ok(json!({"fought": true, "round": round}))
}

/// The `BattleSetting` `PlayReplayCommand.StartReplay` builds for a replay:
/// `MatchType.Replay`, the record's map, both players replayed, starting at
/// `round`.
fn replay_battle_setting(
    api: Api,
    config: *mut Object,
    record: *mut Object,
    round: i32,
    path: &str,
) -> Result<*mut Object, OperationError> {
    let info = api.invoke(record, "get_BattleInfo", &mut [])?;
    let mut map_id = api.invoke_value::<i32>(info, "get_MapID", &mut [])?;
    let config_class = api
        .object_class(config)
        .ok_or_else(|| OperationError::InvalidState("Config has no runtime class".into()))?;
    let get_match_setting =
        api.class_method_with_parameter_types(config_class, "GetMatchSetting", &["System.Int32"])?;
    let match_setting = api.invoke_raw(
        get_match_setting,
        config.cast(),
        &mut [argument(&mut map_id)],
    )?;
    if match_setting.is_null() {
        return Err(OperationError::InvalidArguments(format!(
            "replay {path} names unknown map_id {map_id}"
        )));
    }
    let setting_class = api.class("GRCore.dll", "GameRiver", "BattleSetting")?;
    let setting = api.allocate_object(setting_class)?;
    let constructor = api.class_method_with_parameter_types(
        setting_class,
        ".ctor",
        &[
            "GameRiver.MatchType",
            "GameRiver.MatchSetting",
            "GameRiver.BattleRecord",
            "System.Boolean",
            "System.Int32",
            "System.Int32",
            "GameRiver.PlayerBaseInfo",
        ],
    )?;
    // MatchType.Replay, both players replayed, starting at `round`.
    let mut match_type = 2_i32;
    let mut single_player = false;
    let mut player_record_index = -1_i32;
    let mut start_round = round;
    api.invoke_raw(
        constructor,
        setting.cast(),
        &mut [
            argument(&mut match_type),
            object_argument(match_setting),
            object_argument(record),
            argument(&mut single_player),
            argument(&mut player_record_index),
            argument(&mut start_round),
            std::ptr::null_mut(),
        ],
    )?;
    Ok(setting)
}

/// Drops every round after `round` from each side's record, which is where
/// `FastSimulationMatch` reads the round it ends on.
fn drop_rounds_after(api: Api, record: *mut Object, round: i32) -> Result<(), OperationError> {
    let record_class = api
        .object_class(record)
        .ok_or_else(|| OperationError::InvalidState("BattleRecord has no runtime class".into()))?;
    let players =
        api.field_value::<*mut Object>(record, api.field(record_class, "playerRecords")?)?;
    for player_index in 0..list_count(api, players)? {
        let player = list_item(api, players, player_index)?;
        let player_class = api.object_class(player).ok_or_else(|| {
            OperationError::InvalidState("PlayerRecord has no runtime class".into())
        })?;
        let rounds =
            api.field_value::<*mut Object>(player, api.field(player_class, "playerRoundRecords")?)?;
        for index in (0..list_count(api, rounds)?).rev() {
            let entry = list_item(api, rounds, index)?;
            let entry_class = api.object_class(entry).ok_or_else(|| {
                OperationError::InvalidState("PlayerRoundRecord has no runtime class".into())
            })?;
            if api.field_value::<i32>(entry, api.field(entry_class, "round")?)? > round {
                let mut index = index;
                api.invoke_void(rounds, "RemoveAt", &mut [argument(&mut index)])?;
            }
        }
    }
    Ok(())
}

fn quit_match(runtime: &Runtime) -> Result<Value, OperationError> {
    let current = require_match(runtime)?;
    crate::watch::forget();
    let mut quit_game = false;
    runtime
        .api
        .invoke_void(current, "Quit", &mut [argument(&mut quit_game)])?;
    Ok(json!({"performed": true}))
}

fn quit_game(runtime: &Runtime) -> Result<Value, OperationError> {
    if !runtime.current_match().is_null()
        || runtime
            .active_scene_name()
            .ok()
            .as_deref()
            .is_none_or(|scene| !is_main_menu_scene(scene))
    {
        return Err(OperationError::InvalidState(
            "quit_game requires the main menu".into(),
        ));
    }
    let application =
        runtime
            .api
            .class("UnityEngine.CoreModule.dll", "UnityEngine", "Application")?;
    let mut exit_code = 0_i32;
    runtime
        .api
        .invoke_static(application, "Quit", &mut [argument(&mut exit_code)])?;
    Ok(json!({"requested": true, "exit_code": exit_code}))
}

pub(crate) fn rotate_terrain_grid_rows(rows: &[u32]) -> Vec<u32> {
    rows.iter()
        .rev()
        .map(|row| (row & OIL_GRID_MASK).reverse_bits() >> (u32::BITS - OIL_GRID_SIZE))
        .collect()
}

/// Construct a data source without adding inventory or scheduling a new skill.
pub(crate) fn airdrop_shield_source(api: Api) -> Result<*mut Object, Il2CppError> {
    let factory = api.class("GRCore.dll", "GameRiver", "CommanderSkillFactory")?;
    let create = api.class_method_with_parameter_types(factory, "Create", &["System.Int32"])?;
    let mut id = 800_001_i32;
    let source = api.invoke_raw(create, std::ptr::null_mut(), &mut [argument(&mut id)])?;
    let expected = api.class("GRCore.dll", "GameRiver", "CS_EnergyShield")?;
    if api.object_class(source) != Some(expected)
        || api.invoke_value::<i32>(source, "GetID", &mut [])? != id
    {
        return Err(Il2CppError::InvalidValue(
            "airdrop shield data source mismatch".into(),
        ));
    }
    Ok(source)
}

pub(crate) fn list_count(api: Api, list: *mut Object) -> Result<i32, OperationError> {
    if list.is_null() {
        return Err(OperationError::InvalidState("managed list is null".into()));
    }
    let count = api.invoke_value::<i32>(list, "get_Count", &mut [])?;
    if (0..=16_384).contains(&count) {
        Ok(count)
    } else {
        Err(OperationError::InvalidState(format!(
            "invalid managed list count {count}"
        )))
    }
}

pub(crate) fn list_item(
    api: Api,
    list: *mut Object,
    index: i32,
) -> Result<*mut Object, OperationError> {
    let mut index = index;
    Ok(api.invoke(list, "get_Item", &mut [argument(&mut index)])?)
}

pub(crate) fn config_instance(runtime: &Runtime) -> Result<*mut Object, OperationError> {
    let config_class = runtime.api.class("GRCore.dll", "GameRiver", "Config")?;
    let singleton = runtime
        .api
        .class_parent(config_class)
        .ok_or_else(|| OperationError::InvalidState("Config singleton base is missing".into()))?;
    let config = runtime
        .api
        .invoke_static(singleton, "get_Instance", &mut [])?;
    if config.is_null() {
        Err(OperationError::InvalidState(
            "Config singleton is unavailable".into(),
        ))
    } else {
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_menu_scene_requires_positive_name() {
        assert!(is_main_menu_scene("MainMenu"));
        assert!(is_main_menu_scene("Main Scene"));
        assert!(!is_main_menu_scene("Loading"));
        assert!(!is_main_menu_scene(""));
    }

    /// A side holds one of each fixed tower, and the kinds are distinct.
    ///
    /// This is a set, not a mapping. Blue and red order their two towers
    /// oppositely, so any code that reads a tower's identity out of its
    /// position is wrong, and nothing here may grow back into a position table.
    #[test]
    fn the_fixed_tower_kinds_are_a_set_of_distinct_kinds() {
        assert_eq!(FIXED_TOWER_KINDS.len(), TOWER_COUNT);
        assert_ne!(ENERGY_TOWER_KIND, RESEARCH_CENTER_KIND);
        assert!(FIXED_TOWER_KINDS.contains(&ENERGY_TOWER_KIND));
        assert!(FIXED_TOWER_KINDS.contains(&RESEARCH_CENTER_KIND));
    }

    #[test]
    fn terrain_grid_rotation_is_a_twelve_bit_involution() {
        let rows = [
            0b0000_0000_0001,
            0b0000_0000_0011,
            0b0000_0000_0111,
            0b0000_0000_1111,
            0b0000_0001_1111,
            0b0000_0011_1111,
            0b0000_0111_1111,
            0b0000_1111_1111,
            0b0001_1111_1111,
            0b0011_1111_1111,
            0b0111_1111_1111,
            0b1111_1111_1111,
        ];
        let rotated = rotate_terrain_grid_rows(&rows);
        assert_eq!(rotate_terrain_grid_rows(&rotated), rows);
        assert_eq!(rotated[0], 0x0fff);
        assert_eq!(rotated[11], 0x0800);
    }
}
