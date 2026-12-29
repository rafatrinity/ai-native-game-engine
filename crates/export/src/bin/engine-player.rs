//! Player standalone do jogo exportado (`engine-player`).
//!
//! Uso: `engine-player [game.pak] [--ticks N] [--seed S]`
//!
//! Sem argumento de caminho, lê `game.pak` ao lado do executável — é
//! assim que o binário do jogo exportado roda fora do workspace, sem
//! rede e sem MCP. Verifica os hashes do pacote, roda os ticks do
//! runtime (com o script WASM empacotado, se houver) e imprime o hash
//! final do estado. Falha sai com código 1 e `CODIGO: mensagem` em
//! stderr; uso inválido sai com código 2.

use std::path::PathBuf;
use std::process::ExitCode;

use engine_export::player::{run_pak, DEFAULT_TICKS};

struct Args {
    pak_path: Option<PathBuf>,
    ticks: u64,
    seed: Option<u64>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        pak_path: None,
        ticks: DEFAULT_TICKS,
        seed: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--ticks" => {
                let value = iter.next().ok_or("--ticks exige um valor")?;
                args.ticks = value
                    .parse::<u64>()
                    .map_err(|_| format!("--ticks inválido: {value}"))?;
            }
            "--seed" => {
                let value = iter.next().ok_or("--seed exige um valor")?;
                args.seed = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("--seed inválido: {value}"))?,
                );
            }
            "--help" | "-h" => {
                return Err("uso: engine-player [game.pak] [--ticks N] [--seed S]".to_owned());
            }
            other if other.starts_with('-') => {
                return Err(format!("argumento desconhecido: {other}"));
            }
            other => {
                if args.pak_path.is_some() {
                    return Err(format!("caminho do .pak duplicado: {other}"));
                }
                args.pak_path = Some(PathBuf::from(other));
            }
        }
    }
    Ok(args)
}

fn default_pak_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("EXPORT_PLAYER_EXE_UNKNOWN: executável atual ilegível: {e}"))?;
    let dir = exe
        .parent()
        .ok_or("EXPORT_PLAYER_EXE_UNKNOWN: executável sem diretório pai")?;
    Ok(dir.join(engine_export::GAME_PAK_NAME))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let pak_path = match args.pak_path {
        Some(path) => path,
        None => match default_pak_path() {
            Ok(path) => path,
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::FAILURE;
            }
        },
    };
    let pak_bytes = match std::fs::read(&pak_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!(
                "EXPORT_PLAYER_PAK_NOT_FOUND: game.pak ilegível em {}: {error}",
                pak_path.display()
            );
            return ExitCode::FAILURE;
        }
    };
    match run_pak(&pak_bytes, args.ticks, args.seed) {
        Ok(report) => {
            for warning in &report.warnings {
                eprintln!("warning: {warning}");
            }
            println!("scene={}", report.scene_id);
            println!("seed={}", report.seed);
            println!("ticks={}", report.ticks);
            if let Some(module) = &report.script_module {
                println!("script={module}");
            }
            println!("state_hash={}", report.state_hash);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
