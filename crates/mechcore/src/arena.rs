//! Runs one match between two persistent JSON-RPC 2.0 bots via continuous `solve` dispatch.

use std::{
    num::NonZeroUsize,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use mechcore_engine::{MechEngine, mode::MatchStream};
use serde_json::json;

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
    let mut commands = [None, None];
    for binding in args.values("--bot")? {
        let (slot, cmd) = binding
            .split_once('=')
            .ok_or_else(|| Failure::usage("expected --bot slot=command"))?;
        let target = &mut commands[Side::parse(slot)?.seat()];
        if cmd.trim().is_empty() || target.replace(cmd.to_owned()).is_some() {
            return Err(Failure::usage("duplicate or empty bot binding"));
        }
    }
    let [Some(blue), Some(red)] = commands else {
        return Err(Failure::usage("expected --bot for blue and red"));
    };
    let seconds = args
        .parsed::<f64>("--timeout", "seconds per initialize or solve")?
        .unwrap_or(30.0);
    let duration = Duration::try_from_secs_f64(seconds)
        .map_err(|_| Failure::usage("timeout must be finite and nonnegative"))?;
    let timeout = (!duration.is_zero()).then_some(duration);

    let loaded = pack_spec.load_required()?;
    let child_env = loaded.child_env_value()?;
    let mut game = open_game(&loaded.engine, &verb, args)?;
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
    game: &mut MatchStream,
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
    engine.rename_players(game, [blue_name, red_name])?;
    let runtime = ComputeRuntime::new(parallel, Arc::clone(engine));

    while game.result.is_none() {
        if let Err(err) = play_round(engine, game, &mut bots, timeout, parallel, &runtime).await {
            kill_all(&mut bots).await;
            return Err(err);
        }
    }

    for bot in &mut bots {
        bot.finish().await;
    }
    engine
        .script_catalog()?
        .write_match(game, false)
        .map_err(|e| Failure::failed(format!("{e:#}")))
}

async fn play_round(
    engine: &Arc<MechEngine>,
    game: &mut MatchStream,
    bots: &mut [BotProcess<'_>; 2],
    timeout: Option<Duration>,
    parallel: usize,
    runtime: &ComputeRuntime,
) -> Result<(), Failure> {
    let (turn, history) = game
        .rounds
        .split_last()
        .ok_or_else(|| Failure::refused("no opening"))?;
    let ctx = Arc::new(engine.decision(turn.opening.clone(), true)?);
    let round = ctx.round();
    let ref_id = format!("arena:r{round}");
    let problem = engine.problem(&ctx, Some((&game.header, history)), &ref_id)?;
    let mut answers = json!({"blue":[],"red":[]});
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
        let slot = side.name();
        let (actions, stop) = match outcome {
            SolveOutcome::Failed(err) => return Err(err),
            SolveOutcome::Answered { raw_actions, .. } => ctx
                .submit(slot, &raw_actions)
                .map(|stop| (raw_actions, stop))
                .map_err(|e| format!("illegal actions: {e}")),
            SolveOutcome::TimedOut => {
                bots[side.seat()].kill_now().await;
                Err("timed out".to_owned())
            }
        }
        .or_else(|reason| {
            eprintln!("warning: {slot} {reason} on round {round}");
            let actions = ctx
                .adjudicate(
                    slot,
                    if reason == "timed out" {
                        "timeout"
                    } else {
                        "illegal"
                    },
                )
                .map_err(|e| Failure::failed(format!("{slot} {reason}: {e}")))?;
            let stop = ctx.submit(slot, &actions)?;
            Ok::<_, Failure>((actions, stop))
        })?;
        answers[slot] = json!(actions);
        if stop {
            break;
        }
    }
    engine
        .play(game, answers, &AtomicBool::new(false))
        .map_err(|e| Failure::failed(e.to_string()))?;
    Ok(())
}

async fn kill_all(bots: &mut [BotProcess<'_>; 2]) {
    for bot in bots {
        bot.kill_now().await;
    }
}

fn open_game(engine: &MechEngine, verb: &str, mut args: Args) -> Result<MatchStream, Failure> {
    if verb == "new" {
        let seed = args.parsed("--seed", "a match seed")?.unwrap_or_else(|| {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            i32::try_from(time.as_nanos() % 2_147_483_647)
                .unwrap_or(1)
                .max(1)
        });
        let map = args.value("--map")?;
        let path = args.value("--options")?;
        args.finish()?;
        let options = if let Some(path) = path {
            let bytes = std::fs::read(path).map_err(|e| Failure::failed(e.to_string()))?;
            let yaml: yaml_serde::Value =
                yaml_serde::from_slice(&bytes).map_err(|e| Failure::refused(e.to_string()))?;
            serde_json::to_value(yaml).map_err(|e| Failure::refused(e.to_string()))?
        } else {
            json!({})
        };
        Ok(engine.start_stream(seed, map.as_deref(), &options)?)
    } else {
        let round = args.parsed("--round", "a round number")?.unwrap_or(0);
        let path = args.path("a source match document")?;
        args.finish()?;
        let bytes = std::fs::read(path).map_err(|e| Failure::failed(e.to_string()))?;
        Ok(engine.resume_stream(engine.read_stream(&bytes)?, round)?)
    }
}
