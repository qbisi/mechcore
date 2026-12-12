//! The `game` namespace: the running game process.
//!
//! Its verbs are the adapter's operations, under the names
//! `docs/spec/adapter/adapter.md` gives them, and one argument reader serves
//! both the shell and a one-shot command. As described in
//! `docs/spec/mechcore/session.md`, `launch` leaves a game running and
//! `record --watch` can start an online game. Scene operations attach to
//! an existing game.

use std::{path::PathBuf, sync::Arc};

use serde_json::Value;

use crate::acquire::{Launch, Mode, Ownership};
use crate::cli::{Args, Failure, Outcome, Verdict};
use crate::session::Session;

/// The verbs that act on a game, for the help the shell prints.
pub(crate) const OPERATIONS: &[&str] = &[
    "status",
    "start_test",
    "apply_layout",
    "record",
    "toggle_fight",
    "speed_up",
    "quit_match",
    "quit_game",
];

/// One operation, acquired for the length of the command.
///
/// # Errors
///
/// Returns a usage failure for a verb this namespace does not hold or an
/// acquisition it cannot make, an unavailable failure when no game answers,
/// and whatever the operation refuses.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let verb = arguments.operand("a verb: status, apply_layout, record, ...")?;
    one(&verb, arguments).map_err(|failure| failure.at(format!("game.{verb}")))
}

/// One operation, once the verb is known.
fn one(verb: &str, mut arguments: Args) -> Outcome {
    if matches!(verb, "attach" | "detach") {
        return Err(Failure::usage(format!(
            "{verb} holds a game for longer than one command; acquire in \
             `mechcore shell`, or start one with `game launch`, and name the operation here"
        )));
    }
    let level = crate::acquire::level(&mut arguments)?;
    if verb == "launch" {
        let how = Launch::read(&mut arguments)?;
        arguments.finish()?;
        return launch(how, level);
    }
    if verb == "record" {
        // What is recorded is decided, and refused, before any game is
        // reached.
        let (record, force) = Record::read(arguments)?;
        return record_attached(record, force, level);
    }
    if arguments.flag("--launch")? {
        return Err(Failure::usage(
            "a command joins a game somebody started; start one with `game launch`, \
             and it lingers for 30 s after each client leaves",
        ));
    }
    let (_, answer) = with_session(Mode::Attach, level, async |session| {
        operate(verb, arguments, session).await
    })?;
    println!("{}", answer?);
    Ok(Verdict::Yes)
}

/// Starts a game and leaves it at the main menu for the commands after this
/// one, which it outlives by [`crate::acquire::LINGER`] each. A game already
/// running is joined instead, as the session matrix says, and lingers as it
/// would.
///
/// # Errors
///
/// Returns `unavailable` when the game cannot be started or reached.
fn launch(how: Launch, level: u8) -> Outcome {
    let (ownership, endpoint) = with_session(Mode::Launch(how), level, async |session| {
        session.endpoint().display().to_string()
    })?;
    let log = match &ownership {
        Ownership::Launched { log } => Value::String(log.display().to_string()),
        Ownership::Attached => Value::Null,
    };
    println!(
        "{}",
        serde_json::json!({
            "launched": ownership.is_launched(),
            "endpoint": endpoint,
            "log": log,
            "linger_seconds": crate::acquire::LINGER.as_secs(),
        })
    );
    Ok(Verdict::Yes)
}

/// Acquire the game for one `game record` or `convert --backend game` request.
///
/// # Errors
///
/// Returns an acquisition failure or the game's refusal.
pub(crate) fn record_attached(record: Record, force: bool, level: u8) -> Outcome {
    // The scene is somebody's, so it is joined; anything fought from a file
    // takes its turn in whatever game runs, and a watched match needs the
    // network.
    let mode = match record {
        Record::Scene { .. } => Mode::Attach,
        Record::Watch { .. } => Mode::Join(Launch {
            headless: true,
            offline: false,
        }),
        Record::Layout { .. } | Record::Replay { .. } => Mode::Join(JOB_LAUNCH),
    };
    let value = with_session(mode, level, async |session| {
        record.run(session, force).await
    })
    .map(|(_, answer)| answer)??;
    println!("{value}");
    Ok(Verdict::Yes)
}

/// How a game is launched for requests that find none: no window and no
/// network, which is all a fight fought from a file needs.
const JOB_LAUNCH: Launch = Launch {
    headless: true,
    offline: true,
};

/// Runs `work` against the running game, connected for its whole length, and
/// starts one when none is running. Each recording waits its turn in the
/// game's line, so a batch shares the game with everyone else's.
///
/// # Errors
///
/// Returns `unavailable` when no game answers and none can be started.
pub(crate) fn with_game<T>(
    level: u8,
    work: impl AsyncFnOnce(&Arc<Session>) -> T,
) -> Result<T, Failure> {
    with_session(Mode::Join(JOB_LAUNCH), level, work).map(|(_, answer)| answer)
}

/// Runs `work` against a game acquired as `mode` says, and leaves it.
fn with_session<T>(
    mode: Mode,
    level: u8,
    work: impl AsyncFnOnce(&Arc<Session>) -> T,
) -> Result<(Ownership, T), Failure> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| Failure::failed(format!("cannot create async runtime: {error}")))?
        .block_on(async move {
            let session = Session::new();
            let monitor = tokio::spawn(Session::monitor_status(session.clone()));
            let answered = match session.acquire(mode, level).await {
                Ok(ownership) => {
                    let answer = work(&session).await;
                    session.release().await;
                    Ok((ownership, answer))
                }
                Err(failure) => Err(Failure::unavailable(failure)),
            };
            monitor.abort();
            answered
        })
}

fn read_layout(path: &std::path::Path) -> Result<Value, Failure> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Failure::failed(format!("cannot read {}: {error}", path.display())))?;
    serde_yaml::from_str(&text)
        .map_err(|error| Failure::refused(format!("cannot parse {}: {error}", path.display())))
}

/// Runs one operation against an acquired game.
///
/// # Errors
///
/// Returns a usage failure for a verb this namespace does not hold or
/// arguments it cannot read, and a refusal for an operation the game does not
/// carry out.
pub(crate) async fn operate(
    verb: &str,
    mut arguments: Args,
    session: &Arc<Session>,
) -> Result<Value, Failure> {
    match verb {
        "status" => {
            arguments.finish()?;
            let mut status = session.current_status();
            let queue = session.queue().await.map_err(Failure::refused)?;
            status["queue"] = serde_json::to_value(queue)
                .map_err(|error| Failure::failed(format!("cannot write the queue: {error}")))?;
            Ok(status)
        }
        "start_test" => {
            let map_id = arguments.parsed::<i32>("--map-id", "an integer")?;
            let seed = seed(&mut arguments)?;
            arguments.finish()?;
            session
                .start_test(seed, map_id)
                .await
                .map_err(Failure::refused)
        }
        "apply_layout" => {
            let path = arguments.path("a layout to apply")?;
            let seed = seed(&mut arguments)?;
            arguments.finish()?;
            let layout = read_layout(&path)?;
            session
                .apply_layout(layout, seed)
                .await
                .map_err(Failure::refused)
        }
        "record" => {
            let (record, force) = Record::read(arguments)?;
            record.run(session, force).await
        }
        "toggle_fight" => {
            arguments.finish()?;
            session.toggle_fight().await.map_err(Failure::refused)
        }
        "speed_up" => {
            arguments.finish()?;
            session.speed_up().await.map_err(Failure::refused)
        }
        "quit_match" => {
            arguments.finish()?;
            session.quit_match().await.map_err(Failure::refused)
        }
        "quit_game" => {
            arguments.finish()?;
            session.quit_game().await.map_err(Failure::refused)
        }
        other => Err(Failure::usage(format!(
            "game has no verb {other:?}; it has {}",
            OPERATIONS.join(", ")
        ))),
    }
}

/// Where a file is fought into a recording, which `game record` does not do.
const FILES_ARE_CONVERTED: &str = "game record records the scene or a watched match; \
     a layout, a fight or a replay's round is fought into a recording by \
     `convert <in> --to mcfr --backend game`";

/// `game record` supplies a scene or a watched match. File conversions and
/// verification supply a projected layout or a native replay round.
pub(crate) enum Record {
    Scene {
        output: PathBuf,
        video: Option<PathBuf>,
        speed_up: Option<bool>,
        instrument: Vec<mechcore_protocol::InstrumentChannel>,
    },
    Layout {
        layout: Value,
        seed: Option<i32>,
        output: PathBuf,
        instrument: Vec<mechcore_protocol::InstrumentChannel>,
    },
    Replay {
        grbr: PathBuf,
        round: i32,
        output: PathBuf,
        instrument: Vec<mechcore_protocol::InstrumentChannel>,
    },
    Watch {
        output_dir: Option<PathBuf>,
        wait_for_scene_seconds: u64,
        entry_timeout_seconds: u64,
    },
}

/// Refuses the first option given that `what` does not take.
fn refuse_given(options: &[(bool, &str)], what: &str) -> Result<(), Failure> {
    match options.iter().find(|(given, _)| *given) {
        Some((_, option)) => Err(Failure::usage(format!("{option} does not apply to {what}"))),
        None => Ok(()),
    }
}

impl Record {
    /// Reads `game record <out.mcfr>` or `game record --watch` before acquisition.
    fn read(mut arguments: Args) -> Result<(Self, bool), Failure> {
        let force = force(&mut arguments)?;
        let watch = arguments.flag("--watch")?;
        let seed = seed(&mut arguments)?;
        let round = arguments.parsed::<i32>("--round", "a round number")?;
        let video = arguments.value("--video")?.map(PathBuf::from);
        let speed_up = arguments.flag("--no-speed-up")?.then_some(false);
        let instrument = instrument(&mut arguments)?;
        let output_dir = arguments.value("--output-dir")?.map(PathBuf::from);
        let wait = arguments.parsed::<u64>("--wait-for-scene-seconds", "a number of seconds")?;
        let timeout = arguments.parsed::<u64>("--entry-timeout-seconds", "a number of seconds")?;
        let mut operands = arguments.operands()?.into_iter();
        let output = operands.next().map(PathBuf::from);
        if operands.next().is_some() {
            return Err(Failure::usage(FILES_ARE_CONVERTED));
        }
        let record = if watch {
            refuse_given(
                &[
                    (output.is_some(), "an output"),
                    (seed.is_some(), "a seed"),
                    (round.is_some(), "a round"),
                    (video.is_some(), "a video"),
                    (speed_up.is_some(), "a speed-up"),
                    (!instrument.is_empty(), "an instrument"),
                ],
                "a watched match, which the server makes",
            )?;
            Self::Watch {
                output_dir,
                wait_for_scene_seconds: wait
                    .unwrap_or(mechcore_protocol::DEFAULT_WATCH_SCENE_WAIT_SECONDS),
                entry_timeout_seconds: timeout
                    .unwrap_or(mechcore_protocol::DEFAULT_WATCH_ENTRY_TIMEOUT_SECONDS),
            }
        } else {
            refuse_given(
                &[
                    (output_dir.is_some(), "an output directory"),
                    (wait.is_some(), "a scene wait"),
                    (timeout.is_some(), "an entry timeout"),
                ],
                "anything but a watched match",
            )?;
            let output = output.ok_or_else(|| Failure::usage("expected the recording to write"))?;
            refuse_given(
                &[(seed.is_some(), "a seed"), (round.is_some(), "a round")],
                "the current scene, which was staged with both",
            )?;
            Self::Scene {
                output,
                video,
                speed_up,
                instrument,
            }
        };
        Ok((record, force))
    }

    /// Records it, replacing existing outputs when `force` says so.
    ///
    /// # Errors
    ///
    /// Returns a refusal for whatever the game or the session would not do.
    pub(crate) async fn run(self, session: &Session, force: bool) -> Result<Value, Failure> {
        match self {
            Self::Scene {
                output,
                video,
                speed_up,
                instrument,
            } => session
                .record_fight(output, video, speed_up, force, instrument)
                .await
                .map_err(|value| Failure::refused(crate::shell::render(&value))),
            Self::Layout {
                layout,
                seed,
                output,
                instrument,
            } => session
                .record_layout(layout, seed, output, force, instrument)
                .await
                .map_err(Failure::refused),
            Self::Replay {
                grbr,
                round,
                output,
                instrument,
            } => session
                .record_replay_round(grbr, round, output, force, instrument)
                .await
                .map_err(Failure::refused),
            Self::Watch {
                output_dir,
                wait_for_scene_seconds,
                entry_timeout_seconds,
            } => session
                .record_watch_replay(output_dir, wait_for_scene_seconds, entry_timeout_seconds)
                .await
                .map_err(Failure::refused),
        }
    }
}

/// A seed is an operand of its own, so `--seed` names it rather than position.
fn seed(arguments: &mut Args) -> Result<Option<i32>, Failure> {
    arguments.parsed::<i32>("--seed", "a signed 32-bit integer")
}

/// `--instrument a,b`: the instrument channels a recording carries.
pub(crate) fn instrument(
    arguments: &mut Args,
) -> Result<Vec<mechcore_protocol::InstrumentChannel>, Failure> {
    let Some(list) = arguments.value("--instrument")? else {
        return Ok(Vec::new());
    };
    let mut channels = list
        .split(',')
        .map(|name| {
            serde_json::from_value(Value::String(name.trim().to_owned())).map_err(|_| {
                Failure::usage(format!(
                    "{name:?} is not an instrument channel; the channels are {}",
                    mechcore_protocol::InstrumentChannel::ALL
                        .map(mechcore_protocol::InstrumentChannel::as_str)
                        .join(", ")
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    channels.sort_unstable();
    channels.dedup();
    Ok(channels)
}

fn force(arguments: &mut Args) -> Result<bool, Failure> {
    Ok(arguments.flag("--force")? || arguments.flag("-f")?)
}

#[cfg(test)]
mod tests {
    use super::Record;
    use crate::cli::Args;

    fn args(items: &[&str]) -> Args {
        Args::new(items.iter().map(|item| (*item).to_owned()))
    }

    #[test]
    fn invalid_acquisition_is_refused_before_contacting_the_game() {
        assert!(super::run(args(&["status", "--launch"])).is_err());
        assert!(super::run(args(&["attach"])).is_err());
        assert!(super::run(args(&["launch", "--windowed"])).is_err());
    }

    #[test]
    fn record_reads_scene_or_watch_and_rejects_cross_mode_options() {
        let (
            Record::Scene {
                output,
                video,
                speed_up,
                instrument,
            },
            force,
        ) = Record::read(args(&[
            "--video",
            "/tmp/a.mov",
            "/tmp/a.mcfr",
            "--no-speed-up",
            "-f",
            "--instrument",
            "target_refs",
        ]))
        .unwrap()
        else {
            panic!("expected a scene");
        };
        assert_eq!(output, std::path::Path::new("/tmp/a.mcfr"));
        assert_eq!(video.as_deref(), Some(std::path::Path::new("/tmp/a.mov")));
        assert_eq!(speed_up, Some(false));
        assert_eq!(
            instrument,
            [mechcore_protocol::InstrumentChannel::TargetRefs]
        );
        assert!(force);

        assert!(matches!(
            Record::read(args(&[
                "--output-dir",
                "dir",
                "--watch",
                "--wait-for-scene-seconds",
                "75",
                "--entry-timeout-seconds",
                "12",
            ])),
            Ok((
                Record::Watch {
                    output_dir: Some(path),
                    wait_for_scene_seconds: 75,
                    entry_timeout_seconds: 12,
                },
                false,
            )) if path == std::path::Path::new("dir")
        ));

        for line in [
            &[][..],
            &["--seed", "7", "a.mcfr"],
            &["--round", "3", "a.mcfr"],
            &["--output-dir", "dir", "a.mcfr"],
            &["--watch", "a.mcfr"],
            &["--watch", "--video", "a.mov"],
            &["--watch", "--no-speed-up"],
            &["--watch", "--instrument", "target_refs"],
            &["--watch", "--seed", "7"],
            &["--watch", "--round", "3"],
        ] {
            assert!(Record::read(args(line)).is_err(), "{line:?}");
        }
    }
}
