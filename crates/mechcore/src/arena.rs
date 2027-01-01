//! Runs one match between two persistent JSON-RPC 2.0 bots via continuous `solve` dispatch.

use std::{
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use mechcore_document::r#match::{Action, TurnActions};
use mechcore_engine::{MatchGame, MatchOptions, MechEngine};

use crate::{
    cli::{Args, Failure, Outcome, PackSpec, Verdict},
    rpc::{
        engine::ComputeRuntime,
        session::{BotProcess, SolveOutcome, WireLog},
    },
    side::Side,
};

pub(crate) fn run(mut args: Args, pack_spec: &PackSpec) -> Outcome {
    let log_path = args.value("--log")?;
    let parallel = args
        .parsed::<NonZeroUsize>("--parallel", "a positive number of concurrent trials")?
        .unwrap_or_else(|| std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
        .get();
    let verb = args.operand("an arena verb: new or load")?;
    if !matches!(verb.as_str(), "new" | "load") {
        return Err(Failure::usage(format!(
            "arena has no verb {verb:?}; expected new or load"
        )));
    }
    let command = |args: &mut Args, option| {
        args.value(option)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Failure::usage(format!("expected {option} <command>")))
    };
    let blue = command(&mut args, "--blue")?;
    let red = command(&mut args, "--red")?;
    let seconds = args
        .parsed::<f64>("--timeout", "seconds per initialize or solve")?
        .unwrap_or(30.0);
    let duration = Duration::try_from_secs_f64(seconds)
        .map_err(|_| Failure::usage("timeout must be finite and nonnegative"))?;
    let timeout = (!duration.is_zero()).then_some(duration);
    let open = parse_open_args(&verb, args)?;

    let loaded = pack_spec.load_required()?;
    let child_env = loaded.child_env_value()?;
    let mut game = open_game(&loaded.engine, open)?;
    let log = log_path.as_deref().map(WireLog::open).transpose()?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::failed(e.to_string()))?;

    let document = runtime.block_on(play_match(
        &loaded.engine,
        Some(child_env.as_str()),
        &mut game,
        &blue,
        &red,
        timeout,
        parallel,
        log.as_ref(),
    ))?;

    print!("{document}");
    Ok(Verdict::Yes)
}

#[allow(clippy::too_many_arguments)]
async fn play_match(
    engine: &Arc<MechEngine>,
    child_closure_env: Option<&str>,
    game: &mut MatchGame,
    blue: &str,
    red: &str,
    timeout: Option<Duration>,
    parallel: usize,
    log: Option<&WireLog>,
) -> Result<String, Failure> {
    let mut bots = [
        BotProcess::start(blue, Side::Blue, log, child_closure_env)?,
        BotProcess::start(red, Side::Red, log, child_closure_env)?,
    ];

    let blue_name = match bots[0].initialize(engine, parallel, timeout).await {
        Ok(name) => name,
        Err(err) => {
            kill_all(&mut bots).await;
            return Err(err);
        }
    };
    let red_name = match bots[1].initialize(engine, parallel, timeout).await {
        Ok(name) => name,
        Err(err) => {
            kill_all(&mut bots).await;
            return Err(err);
        }
    };
    game.set_player_names([blue_name, red_name]);
    let runtime = ComputeRuntime::new(parallel, Arc::clone(engine));

    while !game.over() {
        if let Err(err) = play_round(engine, game, &mut bots, timeout, parallel, &runtime).await {
            kill_all(&mut bots).await;
            return Err(err);
        }
    }

    for bot in &mut bots {
        bot.finish().await;
    }
    Ok(game.canonical_yaml()?)
}

async fn play_round(
    engine: &Arc<MechEngine>,
    game: &mut MatchGame,
    bots: &mut [BotProcess<'_>; 2],
    timeout: Option<Duration>,
    parallel: usize,
    runtime: &ComputeRuntime,
) -> Result<(), Failure> {
    let round = game.round();
    let ref_id = format!("arena:r{round}");
    let standalone = game.standalone_opening()?;
    let ctx = Arc::new(engine.state_context(standalone)?);
    let problem = game.problem_json(Some(&ref_id))?;

    let mut answers = TurnActions::default();
    for side in Side::BOTH {
        let outcome = bots[side.seat()]
            .solve(
                &problem,
                &ref_id,
                Arc::clone(&ctx),
                timeout,
                parallel,
                runtime.clone(),
            )
            .await;
        let actions = match outcome {
            SolveOutcome::Failed(err) => return Err(err),
            SolveOutcome::TimedOut => {
                if round == 0 {
                    return Err(Failure::failed(format!(
                        "{} timed out during opening",
                        side.name()
                    )));
                }
                bots[side.seat()].kill_now().await;
                eprintln!(
                    "warning: {} timed out on round {round}; adjudicating as concede",
                    side.name()
                );
                vec![Action::Concede]
            }
            SolveOutcome::Answered { raw_actions, .. } => {
                match ctx.validate_raw_side_actions(side, &raw_actions) {
                    Ok((actions, _, _)) => actions,
                    Err(err) => {
                        let failure = Failure::from(err);
                        if round == 0 {
                            return Err(Failure::failed(format!(
                                "{} returned illegal opening actions: {}",
                                side.name(),
                                failure.reason()
                            )));
                        }
                        let detail = failure.object("act");
                        eprintln!(
                            "warning: {} returned illegal actions on round {round} ({detail}); adjudicating as concede",
                            side.name()
                        );
                        vec![Action::Concede]
                    }
                }
            }
        };

        let conceded = actions.contains(&Action::Concede);
        if side.red() {
            answers.red = actions;
        } else {
            answers.blue = actions;
        }
        if conceded {
            break;
        }
    }

    let never_cancel = AtomicBool::new(false);
    game.advance_round(answers, &never_cancel)?;
    Ok(())
}

async fn kill_all(bots: &mut [BotProcess<'_>; 2]) {
    for bot in bots {
        bot.kill_now().await;
    }
}

enum OpenArgs {
    New {
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    },
    Load {
        path: PathBuf,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    },
}

fn parse_open_args(verb: &str, mut args: Args) -> Result<OpenArgs, Failure> {
    if verb == "new" {
        let seed = args.parsed("--seed", "a match seed")?;
        let map = args.parsed("--map", "a map ID")?;
        let max_round = args.parsed("--max-round", "a positive round limit")?;
        let base_core = args.parsed("--base-core", "a positive base reactor core")?;
        let options = MatchOptions {
            reinforce: !args.flag("--no-reinforce")?,
            full_tech_loadout: args.flag("--full-tech")?,
            max_round,
            base_core,
        };
        args.finish()?;
        Ok(OpenArgs::New { seed, map, options })
    } else {
        let round = args
            .parsed::<i32>("--round", "a round number")?
            .unwrap_or(0);
        let max_round = args.parsed("--max-round", "a positive round limit")?;
        let base_core = args.parsed("--base-core", "a positive base reactor core")?;
        let path = args.path("a source match document")?;
        args.finish()?;
        Ok(OpenArgs::Load {
            path,
            round,
            max_round,
            base_core,
        })
    }
}

fn open_game(engine: &Arc<MechEngine>, open: OpenArgs) -> Result<MatchGame, Failure> {
    match open {
        OpenArgs::New { seed, map, options } => Ok(engine.new_match(seed, map, options)?),
        OpenArgs::Load {
            path,
            round,
            max_round,
            base_core,
        } => Ok(engine.load_match_file(&path, round, max_round, base_core)?),
    }
}
