//! Windows services in a bottle. `sc.exe` runs as a managed process (so its output is in a
//! session dir and can be diagnosed). Keep-alive runs `wineserver -f -p` and `services.exe`
//! as managed processes: services.exe starts the auto-start services itself.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use kadeh_core::bottle;
use kadeh_proto::{
    ApiError, DebugOptions, ErrorCode, ProcessState, WinService, WinServiceAction, WinServiceSpec,
};

use crate::supervisor::{self, Inner, Spawn};

/// Windows path of Wine's services host.
pub const SERVICES_EXE: &str = r"C:\windows\system32\services.exe";
/// `sc.exe` "service does not exist / not active" codes that a stop may report harmlessly.
const ERROR_SERVICE_NOT_ACTIVE: &str = "1062";

pub(crate) async fn list(inner: &Arc<Inner>, bottle: &str) -> Result<Vec<WinService>, ApiError> {
    let args = blocking(|| Ok(kadeh_core::winsvc::list_args())).await?;
    let out = run_sc(inner, bottle, &args, false).await?;
    blocking(move || Ok(kadeh_core::winsvc::parse_queryex(&out))).await
}

pub(crate) async fn install(inner: &Arc<Inner>, bottle: &str, spec: &WinServiceSpec) -> Result<(), ApiError> {
    let spec = spec.clone();
    let args = blocking(move || Ok(kadeh_core::winsvc::install_args(&spec))).await?;
    run_sc(inner, bottle, &args, false).await.map(|_| ())
}

pub(crate) async fn control(
    inner: &Arc<Inner>,
    bottle: &str,
    name: &str,
    action: WinServiceAction,
) -> Result<(), ApiError> {
    let name = name.to_string();
    let steps = blocking(move || Ok(kadeh_core::winsvc::control_args(&name, action))).await?;
    for args in steps {
        // A stop of an already stopped service is not a failure.
        run_sc(inner, bottle, &args, true).await?;
    }
    Ok(())
}

/// Run `sc.exe <args>` in the bottle and return its stdout. A non-zero exit is an error with
/// the output in the message; `tolerate_inactive` lets error 1062 through.
async fn run_sc(inner: &Arc<Inner>, bottle: &str, args: &[String], tolerate_inactive: bool) -> Result<String, ApiError> {
    let (id, dir, plan, config) = supervisor::prepare(inner, bottle, "sc.exe", args, &DebugOptions::default()).await?;
    let spawn = Spawn {
        id,
        plan,
        config,
        bottle: bottle.to_string(),
        program: "sc.exe".into(),
        args: args.to_vec(),
        keepalive: false,
        trace: false,
    };
    let timeout = Duration::from_secs(inner.config.processes.sc_timeout_secs);
    let info = supervisor::run_and_wait(inner, spawn, timeout).await?;
    let stdout = fs::read_to_string(dir.join("stdout.log")).unwrap_or_default();
    let stderr = fs::read_to_string(dir.join("stderr.log")).unwrap_or_default();
    match info.state {
        ProcessState::Exited { code: Some(0), .. } => Ok(stdout),
        ProcessState::Exited { .. } if tolerate_inactive && stdout.contains(ERROR_SERVICE_NOT_ACTIVE) => Ok(stdout),
        other => {
            let output = format!("{}{}", stdout.trim(), stderr.trim());
            Err(ApiError::new(
                ErrorCode::Unavailable,
                format!("sc.exe {} ended with {other:?}: {output}", args.join(" ")),
            )
            .with_hint(format!("full output in session {id}: {}", dir.display())))
        }
    }
}

/// `BottleKeepAlive`: persist the flag, then start or stop the keep-alive processes.
pub(crate) async fn keep_alive(inner: &Arc<Inner>, bottle_name: &str, enabled: bool) -> Result<(), ApiError> {
    let paths = inner.paths.clone();
    let name = bottle_name.to_string();
    blocking(move || {
        let mut cfg = bottle::load_config(&paths, &name)?;
        cfg.keep_alive = enabled;
        bottle::save_config(&paths, &name, &cfg)
    })
    .await?;
    if enabled {
        start_keep_alive(inner, bottle_name).await
    } else {
        stop_keep_alive(inner, bottle_name).await
    }
}

async fn start_keep_alive(inner: &Arc<Inner>, bottle_name: &str) -> Result<(), ApiError> {
    let already = inner
        .state_lock()
        .procs
        .values()
        .any(|m| m.keepalive && m.is_running() && m.info.bottle == bottle_name);
    if already {
        return Ok(());
    }
    // The services host gives us the exact environment and wineserver of the bottle.
    let (server_id, _, mut server_plan, server_config) =
        supervisor::prepare(inner, bottle_name, SERVICES_EXE, &[], &DebugOptions::default()).await?;
    server_plan.program = server_plan.wineserver.clone();
    server_plan.args = vec!["-f".into(), "-p".into()];
    server_plan.sandbox_profile = None;
    let server = Spawn {
        id: server_id,
        plan: server_plan,
        config: server_config,
        bottle: bottle_name.to_string(),
        program: "wineserver -f -p".into(),
        args: vec!["-f".into(), "-p".into()],
        keepalive: true,
        trace: false,
    };
    supervisor::launch(inner, server).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (id, _, plan, config) = supervisor::prepare(inner, bottle_name, SERVICES_EXE, &[], &DebugOptions::default()).await?;
    let services = Spawn {
        id,
        plan,
        config,
        bottle: bottle_name.to_string(),
        program: SERVICES_EXE.into(),
        args: Vec::new(),
        keepalive: true,
        trace: false,
    };
    supervisor::launch(inner, services).await?;
    tracing::info!(bottle = bottle_name, "keep-alive started (wineserver -f -p, services.exe)");
    Ok(())
}

async fn stop_keep_alive(inner: &Arc<Inner>, bottle_name: &str) -> Result<(), ApiError> {
    let ids: Vec<u64> = inner
        .state_lock()
        .procs
        .values()
        .filter(|m| m.keepalive && m.is_running() && m.info.bottle == bottle_name)
        .map(|m| m.info.id)
        .collect();
    for id in ids {
        supervisor::kill_process(inner, id).await?;
    }
    Ok(())
}

/// At service start: restart keep-alive for every bottle whose config asks for it.
pub(crate) async fn resume_keep_alive(inner: &Arc<Inner>) {
    let paths = inner.paths.clone();
    let bottles = match tokio::task::spawn_blocking(move || bottle::list(&paths)).await {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "keep-alive: cannot list bottles");
            return;
        }
        Err(e) => {
            tracing::warn!(error = %e, "keep-alive: bottle listing failed");
            return;
        }
    };
    for b in bottles.into_iter().filter(|b| b.config.keep_alive) {
        if let Err(e) = start_keep_alive(inner, &b.name).await {
            tracing::warn!(bottle = %b.name, error = %e.message, "keep-alive did not start");
        }
    }
}

async fn blocking<T, F>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> kadeh_core::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("background task failed: {e}")))?
        .map_err(ApiError::from)
}
