//! The `game` namespace: the running game process.
//!
//! As described in `mechcore-tools/docs/session.md`, `start` leaves a game
//! running, `watch` and `tournament` start an online game when needed, and
//! `status` and `stop` attach to a running game.

use std::{path::PathBuf, sync::Arc};

use mechcore_protocol::TournamentArguments;
use serde_json::Value;

use crate::acquire::{Launch, Mode, Ownership};
use crate::cli::{Args, Failure, Outcome, Verdict};
use crate::session::Session;

/// The verbs that act on a game.
const OPERATIONS: &[&str] = &["status", "start", "stop", "watch", "tournament"];

/// One operation, acquired for the length of the command.
///
/// # Errors
///
/// Returns a usage failure for a verb this namespace does not hold or an
/// acquisition it cannot make, an unavailable failure when no game answers,
/// and whatever the operation refuses.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let verb = arguments.operand("a verb: status, start, stop, watch, tournament")?;
    one(&verb, arguments).map_err(|failure| failure.at(format!("game.{verb}")))
}

/// One operation, once the verb is known.
fn one(verb: &str, mut arguments: Args) -> Outcome {
    if matches!(verb, "attach" | "detach") {
        return Err(Failure::usage(format!(
            "{verb} is not a one-shot command; start a game with `game start`, \
             and name the operation here"
        )));
    }
    let level = crate::acquire::level(&mut arguments)?;
    match verb {
        "start" => {
            let how = Launch::read(&mut arguments)?;
            arguments.finish()?;
            start(how, level)
        }
        "watch" => record_attached(Record::read_watch(arguments)?, false, level),
        "tournament" => tournament(parse_tournament(arguments)?, level),
        "status" | "stop" => {
            if arguments.flag("--launch")? {
                return Err(Failure::usage(
                    "a command joins a game somebody started; start one with `game start`, \
                     and it lingers for 30 s after each client leaves",
                ));
            }
            let match_only = if verb == "stop" {
                arguments.flag("--match")?
            } else {
                false
            };
            arguments.finish()?;
            let (_, answer) = with_session(Mode::Attach, level, async |session| match verb {
                "status" => session.refresh_status().await.map_err(Failure::refused),
                "stop" if match_only => session.quit_match().await.map_err(Failure::refused),
                "stop" => session.quit_game().await.map_err(Failure::refused),
                _ => unreachable!("verb matched above"),
            })?;
            println!("{}", answer?);
            Ok(Verdict::Yes)
        }
        _ => Err(Failure::usage(format!(
            "game has no verb {verb:?}; it has {}",
            OPERATIONS.join(", ")
        ))),
    }
}

/// Starts a game and leaves it at the main menu for the commands after this
/// one, which it outlives by [`crate::acquire::LINGER`] each. A game already
/// running is joined instead, as the session matrix says, and lingers as it
/// would.
///
/// # Errors
///
/// Returns `unavailable` when the game cannot be started or reached.
fn start(how: Launch, level: u8) -> Outcome {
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

fn tournament(args: TournamentArguments, level: u8) -> Outcome {
    let mode = Mode::Join(Launch {
        headless: true,
        offline: false,
    });
    let (_, answer) = with_session(mode, level, async |session| {
        session.tournament(args).await.map_err(Failure::refused)
    })?;
    println!("{}", answer?);
    Ok(Verdict::Yes)
}

fn parse_tournament(mut arguments: Args) -> Result<TournamentArguments, Failure> {
    let action = arguments.operand("a tournament action: list, page, download")?;
    match action.as_str() {
        "list" => {
            arguments.finish()?;
            Ok(TournamentArguments::List)
        }
        "page" => {
            let match_id = arguments
                .parsed::<i32>("--match-id", "a positive tournament ID")?
                .ok_or_else(|| Failure::usage("game tournament page requires --match-id <n>"))?;
            let sub_id = arguments
                .parsed::<i32>("--sub-id", "a nonnegative subdivision ID")?
                .ok_or_else(|| Failure::usage("game tournament page requires --sub-id <n>"))?;
            let page = arguments
                .parsed::<i32>("--page", "a positive page number")?
                .ok_or_else(|| Failure::usage("game tournament page requires --page <n>"))?;
            arguments.finish()?;
            if match_id <= 0 || sub_id < 0 || page <= 0 {
                return Err(Failure::usage(
                    "match_id and page must be positive; sub_id must be nonnegative",
                ));
            }
            Ok(TournamentArguments::Page {
                match_id,
                sub_id,
                page,
            })
        }
        "download" => {
            let replay_path = arguments.value("--replay-path")?.ok_or_else(|| {
                Failure::usage("game tournament download requires --replay-path <ver/id.rep>")
            })?;
            let output = arguments
                .value("--output")?
                .map(PathBuf::from)
                .ok_or_else(|| {
                    Failure::usage("game tournament download requires --output <file.grbr>")
                })?;
            arguments.finish()?;
            let parts: Vec<_> = replay_path.split('/').collect();
            if parts.len() != 2
                || parts[0].is_empty()
                || !parts[0].bytes().all(|c| c.is_ascii_digit() || c == b'.')
                || parts[0].split('.').any(str::is_empty)
                || !parts[1]
                    .strip_suffix(".rep")
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))
            {
                return Err(Failure::usage(
                    "--replay-path must have the form <version>/<numeric-id>.rep",
                ));
            }
            if output.extension().is_none_or(|ext| ext != "grbr") {
                return Err(Failure::usage("--output must use the .grbr extension"));
            }
            Ok(TournamentArguments::Download {
                replay_path,
                output,
            })
        }
        other => Err(Failure::usage(format!(
            "game tournament has no action {other:?}; it has list, page, download"
        ))),
    }
}

/// Acquire the game for one `game watch` or `capture` request.
///
/// # Errors
///
/// Returns an acquisition failure or the game's refusal.
pub(crate) fn record_attached(record: Record, force: bool, level: u8) -> Outcome {
    let mode = match record {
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
pub(crate) const JOB_LAUNCH: Launch = Launch {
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
pub(crate) fn with_session<T>(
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

/// An online watch or a file captured through the replay recorder.
pub(crate) enum Record {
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

impl Record {
    fn read_watch(mut arguments: Args) -> Result<Self, Failure> {
        let output_dir = arguments.value("--output-dir")?.map(PathBuf::from);
        let wait = arguments.parsed::<u64>("--wait-for-scene-seconds", "a number of seconds")?;
        let timeout = arguments.parsed::<u64>("--entry-timeout-seconds", "a number of seconds")?;
        arguments.finish()?;
        Ok(Self::Watch {
            output_dir,
            wait_for_scene_seconds: wait
                .unwrap_or(mechcore_protocol::DEFAULT_WATCH_SCENE_WAIT_SECONDS),
            entry_timeout_seconds: timeout
                .unwrap_or(mechcore_protocol::DEFAULT_WATCH_ENTRY_TIMEOUT_SECONDS),
        })
    }

    /// Records it, replacing existing outputs when `force` says so.
    ///
    /// # Errors
    ///
    /// Returns a refusal for whatever the game or the session would not do.
    pub(crate) async fn run(self, session: &Session, force: bool) -> Result<Value, Failure> {
        match self {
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

#[cfg(test)]
mod tests {
    use super::{Record, parse_tournament};
    use crate::cli::Args;
    use mechcore_protocol::TournamentArguments;
    use std::path::PathBuf;

    fn args(items: &[&str]) -> Args {
        Args::new(items.iter().map(|item| (*item).to_owned()))
    }

    #[test]
    fn invalid_verbs_and_options_are_refused_before_contacting_the_game() {
        for line in [
            &["status", "--launch"][..],
            &["stop", "--launch"],
            &["stop", "--unknown"],
            &["attach"],
            &["detach"],
            &["launch"],
            &["record", "--watch"],
            &["quit_game"],
            &["quit_match"],
            &["start", "--windowed"],
        ] {
            assert!(super::run(args(line)).is_err(), "{line:?}");
        }
    }

    #[test]
    fn watch_parses_options_and_rejects_unrelated_arguments() {
        let record = Record::read_watch(args(&[
            "--output-dir",
            "dir",
            "--wait-for-scene-seconds",
            "75",
            "--entry-timeout-seconds",
            "12",
        ]));
        assert!(matches!(
            record,
            Ok(Record::Watch {
                output_dir: Some(path),
                wait_for_scene_seconds: 75,
                entry_timeout_seconds: 12,
            }) if path == std::path::Path::new("dir")
        ));

        for line in [
            &["a.mcfr"][..],
            &["--watch"],
            &["--round", "3", "a.mcfr"],
            &["--instrument", "target_refs"],
            &["--seed", "7"],
        ] {
            assert!(Record::read_watch(args(line)).is_err(), "{line:?}");
        }
    }

    #[test]
    fn tournament_parses_list_page_and_download_arguments() {
        assert_eq!(
            parse_tournament(args(&["list"])).unwrap(),
            TournamentArguments::List
        );
        assert_eq!(
            parse_tournament(args(&[
                "page",
                "--match-id",
                "12345",
                "--sub-id",
                "0",
                "--page",
                "1",
            ]))
            .unwrap(),
            TournamentArguments::Page {
                match_id: 12345,
                sub_id: 0,
                page: 1,
            }
        );
        assert_eq!(
            parse_tournament(args(&[
                "download",
                "--replay-path",
                "1.2.3/123456789.rep",
                "--output",
                "/tmp/out.grbr",
            ]))
            .unwrap(),
            TournamentArguments::Download {
                replay_path: "1.2.3/123456789.rep".into(),
                output: PathBuf::from("/tmp/out.grbr"),
            }
        );

        for line in [
            &[][..],
            &["unknown"],
            &["list", "--extra"],
            &["page", "--match-id", "0", "--sub-id", "0", "--page", "1"],
            &["page", "--match-id", "1", "--sub-id", "-1", "--page", "1"],
            &["page", "--match-id", "1", "--sub-id", "0", "--page", "0"],
            &["page", "--match-id", "1", "--sub-id", "0"],
            &[
                "download",
                "--replay-path",
                "bad/path",
                "--output",
                "/tmp/a.grbr",
            ],
            &[
                "download",
                "--replay-path",
                "1.2/123.rep",
                "--output",
                "/tmp/a.yaml",
            ],
        ] {
            assert!(parse_tournament(args(line)).is_err(), "{line:?}");
        }
    }
}
