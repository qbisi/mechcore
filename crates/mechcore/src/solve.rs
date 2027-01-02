//! `mechcore solve`: single-problem Bot solving over bidirectional JSON-RPC 2.0.

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use mechcore_engine::MechEngine;
use serde::Serialize;
use serde_json::Value;

use crate::{
    cli::{Args, Failure, Format, Outcome, PackSpec, Verdict, emit},
    kind::{Kind, KindExt},
    rpc::{
        engine::{ComputeRuntime, Decision},
        session::{BotProcess, SolveOutcome, WireLog},
    },
    side::Side,
};

#[derive(Serialize)]
struct SolveResult {
    schema: &'static str,
    bot: String,
    slot: Side,
    round: i32,
    actions: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<Value>,
}

/// Runs `mechcore solve <match.yaml|state.yaml> --slot blue|red --bot <command> ...`.
pub(crate) fn run(mut args: Args, pack_spec: &PackSpec) -> Outcome {
    let format = args.format()?;
    let side_raw = args
        .value("--slot")?
        .ok_or_else(|| Failure::usage("solve needs --slot blue|red"))?;
    let side = Side::parse(&side_raw)?;
    let bot_cmd = args
        .value("--bot")?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Failure::usage("expected --bot <command>"))?;
    let requested_round = args.parsed::<i32>("--round", "a round number")?;
    let seconds = args
        .parsed::<f64>("--timeout", "seconds for initialize and solve")?
        .unwrap_or(30.0);
    let duration = Duration::try_from_secs_f64(seconds)
        .map_err(|_| Failure::usage("timeout must be finite and nonnegative"))?;
    let timeout = (!duration.is_zero()).then_some(duration);
    let parallel = args
        .parsed::<NonZeroUsize>("--parallel", "a positive number of worker threads")?
        .unwrap_or_else(|| std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
        .get();
    let log_path = args.value("--log")?;
    let path = args.path("a match or state document")?;
    args.finish()?;

    let loaded = pack_spec.load_required()?;
    let (kind, bytes) = Kind::read(&path)?;
    kind.require("solve")?;
    if kind == Kind::State && requested_round.is_some() {
        return Err(Failure::usage(
            "--round only applies to match documents, not standalone state documents",
        ));
    }

    let child_env = loaded.child_env_value()?;
    let engine = &loaded.engine;

    let (state, history) = opening(engine, kind, &bytes, requested_round)?;
    let ctx = Arc::new(engine.decision(state, true)?);
    let target_round = ctx.round();
    let ref_id = format!("solve:r{target_round}");
    let problem = engine.problem(
        &ctx,
        history
            .as_ref()
            .map(|game| (&game.header, game.rounds.as_slice())),
        &ref_id,
    )?;
    let log = log_path.as_deref().map(WireLog::open).transpose()?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::failed(e.to_string()))?;

    let result = runtime.block_on(run_bot_solve(
        engine,
        Some(child_env.as_str()),
        &bot_cmd,
        side,
        target_round,
        &problem,
        &ref_id,
        Arc::clone(&ctx),
        timeout,
        parallel,
        log.as_ref(),
    ))?;

    if format == Format::Text {
        let actions_yaml = engine.scope(|| {
            yaml_serde::to_string(&result.actions)
                .map_err(|error| Failure::failed(format!("cannot format actions: {error}")))
        })?;
        println!(
            "bot={} slot={} round={} actions={}",
            result.bot,
            result.slot.name(),
            result.round,
            result.actions.len()
        );
        if !result.actions.is_empty() {
            print!("{actions_yaml}");
        }
    } else {
        engine.scope(|| emit(&result, format))?;
    }
    Ok(Verdict::Yes)
}

#[allow(clippy::too_many_arguments)]
async fn run_bot_solve(
    engine: &Arc<MechEngine>,
    child_closure_env: Option<&str>,
    bot_cmd: &str,
    side: Side,
    target_round: i32,
    problem: &Value,
    ref_id: &str,
    ctx: Arc<Decision>,
    timeout: Option<Duration>,
    parallel: usize,
    log: Option<&WireLog>,
) -> Result<SolveResult, Failure> {
    let mut bot = BotProcess::start(bot_cmd, side, log, child_closure_env)?;
    let bot_name = match bot.initialize(engine, parallel, timeout).await {
        Ok(name) => name,
        Err(err) => {
            bot.kill_now().await;
            return Err(err);
        }
    };
    let runtime = ComputeRuntime::new(parallel, Arc::clone(engine));
    let outcome = bot
        .solve(
            problem,
            ref_id,
            Arc::clone(&ctx),
            timeout,
            parallel,
            runtime,
        )
        .await;
    let (raw_actions, meta) = match outcome {
        SolveOutcome::Answered { raw_actions, meta } => {
            bot.finish().await;
            (raw_actions, meta)
        }
        SolveOutcome::TimedOut => {
            bot.kill_now().await;
            return Err(Failure::failed(format!(
                "{} timed out during solve on round {target_round}",
                side.name()
            )));
        }
        SolveOutcome::Failed(err) => {
            bot.kill_now().await;
            return Err(err);
        }
    };

    ctx.submit(side.name(), &raw_actions).map_err(|e| {
        let mut error = Failure::refused(e.reason().to_owned());
        if let Some(details) = e.details() {
            error = error.with_details(details.clone());
        }
        error
    })?;
    let actions = raw_actions
        .iter()
        .map(|a| {
            engine
                .script_catalog()?
                .canonical_action(a)
                .map_err(|e| Failure::refused(e.to_string()))
        })
        .collect::<Result<Vec<_>, Failure>>()?;

    Ok(SolveResult {
        schema: "mechcore.solve-result",
        bot: bot_name,
        slot: side,
        round: target_round,
        actions,
        meta,
    })
}

fn opening(
    engine: &MechEngine,
    kind: Kind,
    bytes: &[u8],
    requested_round: Option<i32>,
) -> Result<
    (
        mechcore_engine::ModeSnapshot,
        Option<mechcore_engine::MatchStream>,
    ),
    Failure,
> {
    Ok(if kind == Kind::State {
        let doc: yaml_serde::Value =
            yaml_serde::from_slice(bytes).map_err(|e| Failure::refused(e.to_string()))?;
        (
            engine.checkpoint(
                serde_json::to_value(doc).map_err(|e| Failure::refused(e.to_string()))?,
            )?,
            None,
        )
    } else {
        let game = engine.read_stream(bytes)?;
        if requested_round.is_none() && game.result.is_some() {
            return Err(Failure::refused("cannot solve an already-finished match"));
        }
        let round = requested_round
            .or_else(|| {
                game.rounds.last()?.opening.board()["round"]
                    .as_i64()?
                    .try_into()
                    .ok()
            })
            .ok_or_else(|| Failure::refused("no playable round"))?;
        let mut game = engine.resume_stream(game, round)?;
        (
            game.rounds
                .pop()
                .ok_or_else(|| Failure::refused("no playable round"))?
                .opening,
            Some(game),
        )
    })
}
