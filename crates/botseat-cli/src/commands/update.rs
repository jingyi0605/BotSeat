//! `botseat update`, hidden detached `botseat __update-worker`, and `botseat update-agent` handlers (`FP-010`).

use crate::args::{UpdateAgentArgs, UpdateArgs, UpdateWorkerArgs};
use crate::commands::CommandContext;
use crate::errors::CliResult;
use crate::update::agent::run_update_agent;
use crate::update::transaction::{run_update_frontend, run_update_worker};

pub async fn run_update(ctx: &CommandContext, args: &UpdateArgs) -> CliResult<String> {
    let outcome = run_update_frontend(
        &ctx.paths,
        args,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.control_base_url_override.as_deref(),
        ctx.stream_stdout,
    )
    .await?;
    if outcome.already_streamed {
        Ok(String::new())
    } else {
        Ok(outcome.output_lines.join("\n"))
    }
}

pub async fn run_detached_worker(
    ctx: &CommandContext,
    args: &UpdateWorkerArgs,
) -> CliResult<String> {
    let update_args = UpdateArgs {
        version: args.version.clone(),
        repository: args.repository.clone(),
        compose_url: args.compose_url.clone(),
        checksum_url: args.checksum_url.clone(),
        signature_url: args.signature_url.clone(),
        force: args.force,
        allow_downgrade: args.allow_downgrade,
        allow_prerelease: args.allow_prerelease,
        allow_unsigned: args.allow_unsigned,
        json_progress: true,
        when_idle: args.when_idle,
    };
    let outcome = run_update_worker(
        &ctx.paths,
        &update_args,
        Some(args.job_id.clone()),
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.control_base_url_override.as_deref(),
        false,
    )
    .await?;
    Ok(outcome.output_lines.join("\n"))
}

pub async fn run_agent(ctx: &CommandContext, args: &UpdateAgentArgs) -> CliResult<String> {
    let handled = run_update_agent(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        args.once,
        ctx.control_base_url_override.as_deref(),
    )
    .await?;
    match handled {
        Some(req) => Ok(format!("Handled update request `{}`.", req.request_id)),
        None => Ok("UpdateAgent poll completed (no pending update request).".to_owned()),
    }
}
