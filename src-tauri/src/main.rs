#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

fn main() {
    if kirja_mcp::run_pdf_page_helper() {
        return;
    }
    // Lossy: a double-clicked file may have a non-UTF-8 name, which `args()` would panic on.
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.get(1).map(String::as_str) == Some("mcp") {
        if let Err(err) = run_desktop_mcp(&args[2..]) {
            eprintln!("kirja-desktop mcp error: {err:#}");
            std::process::exit(1);
        }
        return;
    }
    kirja_desktop_lib::run();
}

fn run_desktop_mcp(args: &[String]) -> Result<(), String> {
    let mut ledger_path: Option<PathBuf> = None;
    let mut read_only = false;
    let mut allow_direct_commit = false;
    let mut print_config = false;
    let mut allowed_dirs: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--read-only" => read_only = true,
            "--allow-direct-commit" => allow_direct_commit = true,
            "--print-config" => print_config = true,
            "--allow-dir" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| "missing directory path after --allow-dir".to_string())?;
                allowed_dirs.push(PathBuf::from(dir));
            }
            "-h" | "--help" => {
                eprintln!(
                    "Usage: kirja-desktop mcp <LEDGER.kirja> [--read-only] [--allow-direct-commit] [--allow-dir <DIR>]... [--print-config]"
                );
                return Ok(());
            }
            other if other.starts_with("--allow-dir=") => {
                let dir = &other["--allow-dir=".len()..];
                if dir.is_empty() {
                    return Err("empty directory path in --allow-dir=".to_string());
                }
                allowed_dirs.push(PathBuf::from(dir));
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}'"));
            }
            other => {
                if ledger_path.is_some() {
                    return Err(format!("unexpected extra positional argument '{other}'"));
                }
                ledger_path = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }

    let file = ledger_path.ok_or_else(|| {
        "missing required <LEDGER.kirja> path (usage: kirja-desktop mcp <LEDGER.kirja> [--read-only] [--allow-direct-commit] [--allow-dir <DIR>])".to_string()
    })?;

    if print_config {
        let abs_path = std::fs::canonicalize(&file).unwrap_or(file);
        let canon_dirs: Vec<PathBuf> = allowed_dirs
            .into_iter()
            .map(|d| std::fs::canonicalize(&d).unwrap_or(d))
            .collect();
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(String::from))
            .unwrap_or_else(|| "kirja-desktop".to_string());
        let cfg = kirja_mcp::build_client_config_json(
            &exe,
            &abs_path,
            read_only,
            allow_direct_commit,
            &canon_dirs,
        );
        let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
        println!("{text}");
        return Ok(());
    }

    kirja_mcp::run_stdio_server(kirja_mcp::McpServerConfig {
        ledger_path: file,
        read_only,
        allow_direct_commit,
        allowed_dirs,
    })
    .map_err(|e| format!("{e:#}"))
}
