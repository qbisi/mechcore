mod instrument;

pub use instrument::{
    CheckedSkill, ExpRange, ProjectileReach, RvoExit, RvoNeighbour, RvoNeighbourKind, RvoSolve,
    RvoVec, RvoVo, SkillAttackableCheck, TARGET_CANDIDATES, TargetCandidate, TargetRefs,
    TargetSearch, TargetSearchPath,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Wire contract name, and the version gate between a client and an adapter.
///
/// A running game keeps the Adapter it was started with, so a rebuilt Adapter
/// and a running game can differ. Naming the contract is what turns that into
/// one clear refusal at connect time instead of a desynchronised stream.
pub const PROTOCOL: &str = "mechcore.adapter.v16";
pub const DEFAULT_WATCH_SCENE_WAIT_SECONDS: u64 = 15 * 60;
pub const DEFAULT_WATCH_ENTRY_TIMEOUT_SECONDS: u64 = 30;
pub const MAX_WATCH_SCENE_WAIT_SECONDS: u64 = 24 * 60 * 60;
pub const MAX_WATCH_ENTRY_TIMEOUT_SECONDS: u64 = 180;

/// Highest run level a client may claim.
///
/// Levels order requests, nothing else: the next request served is one of the
/// highest level waiting, and a running request is stopped for a request
/// strictly above its level. Five is enough to separate a background corpus
/// batch from ordinary work, and few enough that a number is still a decision
/// rather than a habit.
pub const MAX_LEVEL: u8 = 4;

/// The level a client runs at when its script does not say.
pub const DEFAULT_LEVEL: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Status,
    RecordReplayRound,
    RecordWatchReplay,
    Tournament,
    QuitMatch,
    QuitGame,
}

impl Operation {
    pub const ALL: [Self; 6] = [
        Self::Status,
        Self::RecordReplayRound,
        Self::RecordWatchReplay,
        Self::Tournament,
        Self::QuitMatch,
        Self::QuitGame,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::RecordReplayRound => "record_replay_round",
            Self::RecordWatchReplay => "record_watch_replay",
            Self::Tournament => "tournament",
            Self::QuitMatch => "quit_match",
            Self::QuitGame => "quit_game",
        }
    }

    /// How the adapter admits this operation.
    #[must_use]
    pub const fn admission(self) -> Admission {
        match self {
            Self::Status | Self::QuitGame => Admission::Immediate,
            Self::RecordReplayRound
            | Self::RecordWatchReplay
            | Self::Tournament
            | Self::QuitMatch => Admission::Turn,
        }
    }
}

/// How a request reaches the game.
///
/// The game is one, and its clients are many: a request either needs no turn
/// or waits for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// Answered at once, whoever holds the game: `status` (including its
    /// `queue` snapshot) and `quit_game`, which ends every client's work.
    Immediate,
    /// Waits for its turn: a sceneless recording, a watched match, an online
    /// tournament request, or `quit_match`.
    Turn,
}

impl std::fmt::Display for Operation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameStatus {
    MainMenu,
    Replay,
    Spectating,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    pub kind: String,
    pub protocol: String,
    pub capabilities: Vec<Operation>,
    /// The game the client was admitted to, which is how a launch decides
    /// whether a game left running can do its work.
    pub game: GameIdentity,
}

impl Hello {
    #[must_use]
    pub fn current(game: GameIdentity) -> Self {
        Self {
            kind: "hello".into(),
            protocol: PROTOCOL.into(),
            capabilities: Operation::ALL.to_vec(),
            game,
        }
    }
}

/// What a running game is, beyond the operations it answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameIdentity {
    /// BLAKE3 of the Adapter library the game loaded, in hex. A game keeps the
    /// Adapter it started with, so this is what tells a rebuilt one apart.
    pub adapter: String,
    /// Whether the game was started with `-nographics`, and renders nothing.
    pub headless: bool,
    /// Whether the game runs in a sandbox, which is how `mechcore` takes its
    /// network away, Steam's included.
    pub offline: bool,
    /// How long the game waits for its next client before it quits itself, or
    /// `None` for a game that waits for ever. Only a game `mechcore` launched
    /// waits a bounded time.
    pub linger_seconds: Option<u64>,
}

/// The first message a client sends, before it is greeted or refused.
///
/// A client says who it is and what it is worth before it asks for anything:
/// the level orders its requests against everyone else's, and the name is what
/// turns are shared out by, so that a client with many connections, one per
/// command, is still one client.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub kind: String,
    pub protocol: String,
    pub level: u8,
    pub client: String,
}

impl Claim {
    #[must_use]
    pub fn current(level: u8, client: impl Into<String>) -> Self {
        Self {
            kind: "claim".into(),
            protocol: PROTOCOL.into(),
            level,
            client: client.into(),
        }
    }
}

/// Answer to a claim on a game that has started to quit.
///
/// Every claim is otherwise greeted. A game that is quitting is on its way to
/// every claim alike, so the client is expected to wait for it to go rather
/// than to give up.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leaving {
    pub kind: String,
    pub protocol: String,
}

impl Leaving {
    #[must_use]
    pub fn current() -> Self {
        Self {
            kind: "leaving".into(),
            protocol: PROTOCOL.into(),
        }
    }
}

/// Answer to a claim the adapter cannot act on at all.
///
/// A wrong protocol or an out-of-range level is not occupancy, and saying so
/// is what keeps it from being diagnosed as a wedged adapter.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refused {
    pub kind: String,
    pub protocol: String,
    pub reason: String,
}

impl Refused {
    #[must_use]
    pub fn current(reason: impl Into<String>) -> Self {
        Self {
            kind: "refused".into(),
            protocol: PROTOCOL.into(),
            reason: reason.into(),
        }
    }
}

/// Error code carried by an operation the adapter abandoned for a higher
/// request.
pub const EVICTED_CODE: &str = "evicted";
/// Error code carried by every request `quit_game` ended, running or waiting.
pub const GAME_STOPPED_CODE: &str = "game_stopped";

/// Sent when a request that waits for its turn is put in line.
///
/// `position` counts from one, the request served next, and is where it stands
/// when it is queued: a higher request arriving later goes in front of it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queued {
    pub kind: String,
    pub id: u64,
    pub position: usize,
}

impl Queued {
    #[must_use]
    pub fn current(id: u64, position: usize) -> Self {
        Self {
            kind: "queued".into(),
            id,
            position,
        }
    }
}

/// Sent when a request that waited for its turn begins to run, which is
/// where its own time starts.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Started {
    pub kind: String,
    pub id: u64,
}

impl Started {
    #[must_use]
    pub fn current(id: u64) -> Self {
        Self {
            kind: "started".into(),
            id,
        }
    }
}

/// What the game is doing for whom: carried under `queue` in [`Operation::Status`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueSnapshot {
    /// Whether the game has reached its main menu and serves turns.
    pub ready: bool,
    pub running: Option<RunningRequest>,
    /// Waiting requests, in the order they would be served now.
    pub queued: Vec<WaitingRequest>,
    pub clients: Vec<ClientProgress>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunningRequest {
    pub client: String,
    pub level: u8,
    pub operation: Operation,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitingRequest {
    pub client: String,
    pub level: u8,
    pub operation: Operation,
    pub seconds: f64,
}

/// One client's requests since the game started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientProgress {
    pub client: String,
    /// Open connections under this name.
    pub connections: usize,
    pub queued: u64,
    pub done: u64,
    pub failed: u64,
    /// Requests dropped because their connection closed or the game stopped.
    pub cancelled: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub operation: Operation,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response<T> {
    pub kind: String,
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

impl<T> Response<T> {
    pub fn success(id: u64, result: T) -> Self {
        Self {
            kind: "response".into(),
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(id: u64, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: "response".into(),
            id,
            ok: false,
            result: None,
            error: Some(ErrorBody {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

/// Arguments for [`Operation::RecordReplayRound`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordReplayRoundArguments {
    /// Absolute path to the `.grbr` replay to load.
    pub grbr: PathBuf,
    /// One-based combat round to record from that replay.
    pub round: i32,
    /// Absolute destination for the new MCFR recording.
    pub output: PathBuf,
    /// Instrument channels to record into the MCFR, outside the hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instrument: Vec<InstrumentChannel>,
}

/// Arguments for [`Operation::RecordWatchReplay`].
///
/// The selection policy is deliberately fixed: a server-provided matchmaking
/// scene must be a normal `VS_1_1` match at round two or later. This operation is a
/// corpus collector, not a general-purpose custom-room watcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordWatchReplayArguments {
    /// Existing absolute directory that receives `BattleID-rN.grbr` directly.
    pub output_dir: PathBuf,
    /// Total scene-selection and entry budget, including stale-room retries.
    pub wait_for_scene_seconds: u64,
    /// Maximum time for one selected room to expose its replay cache.
    pub entry_timeout_seconds: u64,
}

/// Arguments for [`Operation::Tournament`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TournamentArguments {
    List,
    Page {
        match_id: i32,
        sub_id: i32,
        page: i32,
    },
    Download {
        replay_path: String,
        output: PathBuf,
    },
}

/// An instrument channel a recording can carry: a view of the fight's inside,
/// stored in the MCFR beside its tables and not read by the hash. Channels
/// combine freely, so one recording answers every question asked of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentChannel {
    /// Each unit's lock and its main skill's targets and state, every tick.
    TargetRefs,
    /// Every `SkillAttackableChecker.Check` call, with the skill before and after.
    SkillAttackableChecker,
    /// Every target search: its source, path and choice.
    TargetSearch,
    /// Each target search's best-scored candidates, a bounded few per search.
    TargetCandidate,
    /// One row per RVO solve: the agent's inputs, bias, traces and output.
    RvoSolve,
    /// Each solve's neighbour list, at most `maxNeighbours` rows per solve.
    RvoNeighbour,
    /// Each solve's VOs, field by field.
    RvoVo,
    /// Each projectile's reach check: how far from its owner it may be and
    /// still land, against where it stands.
    ProjectileReach,
    /// Each kill's search for the formations standing near enough to share its
    /// experience: which formations shared already, and which it added.
    ExpRange,
}

impl InstrumentChannel {
    pub const ALL: [Self; 9] = [
        Self::TargetRefs,
        Self::SkillAttackableChecker,
        Self::TargetSearch,
        Self::TargetCandidate,
        Self::RvoSolve,
        Self::RvoNeighbour,
        Self::RvoVo,
        Self::ProjectileReach,
        Self::ExpRange,
    ];

    /// The channel's name, which is also its member's file stem in the MCFR.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetRefs => "target_refs",
            Self::SkillAttackableChecker => "skill_attackable_checker",
            Self::TargetSearch => "target_search",
            Self::TargetCandidate => "target_candidate",
            Self::RvoSolve => "rvo_solve",
            Self::RvoNeighbour => "rvo_neighbour",
            Self::RvoVo => "rvo_vo",
            Self::ProjectileReach => "projectile_reach",
            Self::ExpRange => "exp_range",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_vocabulary_is_closed() {
        assert_eq!(
            Operation::ALL.map(Operation::as_str),
            [
                "status",
                "record_replay_round",
                "record_watch_replay",
                "tournament",
                "quit_match",
                "quit_game",
            ]
        );
    }

    #[test]
    fn status_vocabulary_is_closed() {
        let statuses = [
            GameStatus::MainMenu,
            GameStatus::Replay,
            GameStatus::Spectating,
            GameStatus::Unknown,
        ];
        let values: Vec<_> = statuses
            .iter()
            .map(|status| serde_json::to_value(status).unwrap())
            .collect();
        assert_eq!(
            values,
            ["main_menu", "replay", "spectating", "unknown",]
                .map(|value| Value::String(value.into()))
        );
    }

    #[test]
    fn hello_names_the_contract_and_the_game() {
        assert_eq!(
            serde_json::to_value(Hello::current(GameIdentity {
                adapter: "ab".into(),
                headless: true,
                offline: true,
                linger_seconds: Some(30),
            }))
            .unwrap(),
            serde_json::json!({
                "kind": "hello",
                "protocol": "mechcore.adapter.v16",
                "capabilities": [
                    "status",
                    "record_replay_round",
                    "record_watch_replay",
                    "tournament",
                    "quit_match",
                    "quit_game",
                ],
                "game": {"adapter": "ab", "headless": true, "offline": true, "linger_seconds": 30},
            })
        );
    }

    #[test]
    fn a_client_states_its_level_and_name_before_it_is_greeted_or_refused() {
        assert_eq!(
            serde_json::to_value(Claim::current(DEFAULT_LEVEL, "corpus")).unwrap(),
            serde_json::json!({
                "kind": "claim",
                "protocol": "mechcore.adapter.v16",
                "level": 1,
                "client": "corpus",
            })
        );
        assert_eq!(
            serde_json::to_value(Leaving::current()).unwrap(),
            serde_json::json!({"kind": "leaving", "protocol": "mechcore.adapter.v16"})
        );
        // A claim that carries anything else is not this message.
        assert!(
            serde_json::from_value::<Claim>(serde_json::json!({
                "kind": "claim", "protocol": PROTOCOL, "level": 1, "client": "a", "force": true
            }))
            .is_err()
        );
    }

    #[test]
    fn a_waiting_request_is_told_it_waits_and_when_it_starts() {
        assert_eq!(
            serde_json::to_value(Queued::current(7, 2)).unwrap(),
            serde_json::json!({"kind": "queued", "id": 7, "position": 2})
        );
        assert_eq!(
            serde_json::to_value(Started::current(7)).unwrap(),
            serde_json::json!({"kind": "started", "id": 7})
        );
    }

    #[test]
    fn operations_are_either_immediate_or_turn_scheduled() {
        let immediate: Vec<_> = Operation::ALL
            .into_iter()
            .filter(|operation| operation.admission() == Admission::Immediate)
            .map(Operation::as_str)
            .collect();
        assert_eq!(immediate, ["status", "quit_game"]);
        assert_eq!(Operation::RecordReplayRound.admission(), Admission::Turn);
        assert_eq!(Operation::RecordWatchReplay.admission(), Admission::Turn);
        assert_eq!(Operation::Tournament.admission(), Admission::Turn);
        assert_eq!(Operation::QuitMatch.admission(), Admission::Turn);
    }

    /// The field names are the contract, so state them once outside the types.
    ///
    /// Both ends of the socket compile against these structs, which is what
    /// makes a mismatch impossible rather than merely detectable. This pins the
    /// names the game already accepts, so renaming a field has to be a decision
    /// rather than a rename that still compiles on both sides and fails only
    /// against a running adapter.
    #[test]
    fn request_arguments_carry_the_fields_the_adapter_accepts() {
        let replay = serde_json::to_value(RecordReplayRoundArguments {
            grbr: PathBuf::from("/tmp/a.grbr"),
            round: 2,
            output: PathBuf::from("/tmp/a.mcfr"),
            instrument: Vec::new(),
        })
        .unwrap();
        assert_eq!(
            replay,
            serde_json::json!({
                "grbr": "/tmp/a.grbr",
                "round": 2,
                "output": "/tmp/a.mcfr"
            })
        );

        let watch = serde_json::to_value(RecordWatchReplayArguments {
            output_dir: PathBuf::from("/tmp/grbr-corpus"),
            wait_for_scene_seconds: 900,
            entry_timeout_seconds: 30,
        })
        .unwrap();
        assert_eq!(
            watch,
            serde_json::json!({
                "output_dir": "/tmp/grbr-corpus",
                "wait_for_scene_seconds": 900,
                "entry_timeout_seconds": 30,
            })
        );

        assert_eq!(
            serde_json::to_value(TournamentArguments::List).unwrap(),
            serde_json::json!({"action": "list"})
        );
        assert_eq!(
            serde_json::to_value(TournamentArguments::Page {
                match_id: 12345,
                sub_id: 0,
                page: 1,
            })
            .unwrap(),
            serde_json::json!({
                "action": "page",
                "match_id": 12345,
                "sub_id": 0,
                "page": 1,
            })
        );
        assert_eq!(
            serde_json::to_value(TournamentArguments::Download {
                replay_path: "1.2.3/123456789.rep".into(),
                output: PathBuf::from("/tmp/replay.grbr"),
            })
            .unwrap(),
            serde_json::json!({
                "action": "download",
                "replay_path": "1.2.3/123456789.rep",
                "output": "/tmp/replay.grbr",
            })
        );

        assert!(
            serde_json::from_value::<RecordWatchReplayArguments>(serde_json::json!({
                "wait_for_scene_seconds": 900,
                "entry_timeout_seconds": 30,
            }))
            .is_err()
        );
    }

    /// An argument these types do not define must not reach the game.
    #[test]
    fn an_undeclared_argument_field_is_refused() {
        let error = serde_json::from_value::<RecordReplayRoundArguments>(serde_json::json!({
            "grbr": "/tmp/a.grbr",
            "kind": "layout",
            "round": 2,
            "output": "/tmp/a.mcfr"
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("unknown field `kind`"), "{error}");
    }
}
