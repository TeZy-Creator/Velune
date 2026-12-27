// No console window behind the desktop app; agents talk to it over pipes, which still work.
#![cfg_attr(all(windows, not(debug_assertions), feature = "desktop"), windows_subsystem = "windows")]
mod app;
#[cfg(feature = "desktop")]
mod desktop;
mod draft;
mod http;
mod mcp;
mod tools;
mod video;

use anyhow::{Result, bail};
use app::App;
use std::path::PathBuf;
use std::sync::Arc;

/// The Windows heap is slow with the many small pieces that meshes and JSON are made of.
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

const HELP: &str = "Velune - 3D modeling for people and AI agents

  velune [project.velune]        desktop app
  velune mcp [--headless]       MCP server on stdio. Joins the running app; without one (or with
                               --headless) it works alone, rendering included
  velune serve [--port N]       no window: serves agents (/mcp) and the UI for a browser

Options: --file project.velune   --policy auto|approve|read_only";

#[derive(Default)]
struct Args {
    command: Option<String>,
    file: Option<PathBuf>,
    port: Option<u16>,
    headless: bool,
    policy: Option<String>,
}

fn parse() -> Result<Args> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        let mut value = || it.next().ok_or_else(|| anyhow::anyhow!("{x} needs a value"));
        match x.as_str() {
            "mcp" | "serve" if a.command.is_none() => a.command = Some(x),
            "--file" => a.file = Some(value()?.into()),
            "--port" => a.port = Some(value()?.parse()?),
            "--policy" => a.policy = Some(value()?),
            "--headless" => a.headless = true,
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            f if !f.starts_with('-') && a.file.is_none() => a.file = Some(f.into()),
            _ => bail!("unknown argument {x}\n\n{HELP}"),
        }
    }
    Ok(a)
}

/// The installed app has no console of its own; started from a terminal it should still answer there.
#[cfg(windows)]
fn use_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    }
    const PARENT: u32 = u32::MAX;
    const STDOUT: u32 = -11i32 as u32;
    // Pipes given by an MCP client must stay as they are.
    // SAFETY: plain Win32 calls without pointers to our memory.
    unsafe {
        if GetStdHandle(STDOUT).is_null() {
            AttachConsole(PARENT);
        }
    }
}

fn main() -> Result<()> {
    #[cfg(windows)]
    use_parent_console();
    let args = parse()?;
    let app = Arc::new(App::default());
    if let Some(p) = &args.policy {
        app.human("policy", serde_json::json!({"mode": p, "ask": ["open"]}))?;
    }
    // The server mostly waits; geometry has its own threads. One agent over a pipe needs no threads at all.
    let runtime = match args.command.as_deref() {
        Some("mcp") => tokio::runtime::Builder::new_current_thread().enable_all().build()?,
        _ => tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?,
    };
    match args.command.as_deref() {
        Some("mcp") => {
            // Alone there is nobody to ask, so only an explicit policy restricts the agent.
            if args.policy.is_none() {
                app.human("policy", serde_json::json!({"mode": "auto", "ask": []}))?;
            }
            if let Some(f) = &args.file {
                app.open_or_create(f)?;
            }
            runtime.block_on(mcp::stdio(app, args.headless || args.file.is_some()))
        }
        Some(_) => {
            if let Some(f) = &args.file {
                app.open_or_create(f)?;
            }
            runtime.block_on(async {
                let s = http::start(app, args.port).await?;
                println!("Velune is running.\n  UI   {}\n  MCP  http://127.0.0.1:{}/mcp  (Authorization: Bearer {})", s.url, s.port, s.agent_token);
                std::future::pending::<()>().await;
                Ok(())
            })
        }
        None => {
            #[cfg(feature = "desktop")]
            return desktop::run(app, runtime, args.file, args.port);
            #[cfg(not(feature = "desktop"))]
            bail!("this build has no desktop window; use `velune serve` or `velune mcp`");
        }
    }
}
