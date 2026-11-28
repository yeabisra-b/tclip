mod osc52;
mod tunnel;

use arboard::Clipboard;
use std::env;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;
use tunnel::Endpoint;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Copy(CopyOptions),
    Serve(ServeOptions),
    Help,
    Version,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForcedTransport {
    Osc52,
    Tunnel,
    Local,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TunnelArgs {
    addr: Option<String>,
    socket: Option<PathBuf>,
    token: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CopyOptions {
    forced: Option<ForcedTransport>,
    tunnel: TunnelArgs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ServeOptions {
    tunnel: TunnelArgs,
}

#[derive(Debug, Clone, Default)]
struct EnvConfig {
    is_ssh: bool,
    in_screen: bool,
    tclip_addr: Option<String>,
    tclip_socket: Option<String>,
    tclip_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CopyPlan {
    Osc52 { allow_piped_stdout: bool },
    Tunnel { endpoint: Endpoint, token: Option<String> },
    LocalOnly,
    LocalWithFallback { tunnel_fallback: Option<(Endpoint, Option<String>)> },
}

impl EnvConfig {
    fn from_process() -> Self {
        Self {
            is_ssh: has_env("SSH_CONNECTION") || has_env("SSH_CLIENT") || has_env("SSH_TTY"),
            in_screen: has_env("STY") && !has_env("TMUX"),
            tclip_addr: non_empty_env("TCLIP_ADDR"),
            tclip_socket: non_empty_env("TCLIP_SOCKET"),
            tclip_token: non_empty_env("TCLIP_TOKEN"),
        }
    }
}

fn has_env(name: &str) -> bool {
    env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = match parse_args(&args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };

    let env_cfg = EnvConfig::from_process();

    let result = match command {
        Command::Help => {
            print_help();
            Ok(())
        }
        Command::Version => {
            println!("tclip {VERSION}");
            Ok(())
        }
        Command::Serve(opts) => run_serve(opts, &env_cfg),
        Command::Copy(opts) => run_copy(opts, &env_cfg),
    };

    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run_serve(opts: ServeOptions, env_cfg: &EnvConfig) -> Result<(), String> {
    let endpoint = resolve_endpoint(
        opts.tunnel.addr.as_deref(),
        opts.tunnel.socket.as_deref(),
        env_cfg,
    )?;
    let token = opts
        .tunnel
        .token
        .or_else(|| env_cfg.tclip_token.clone())
        .filter(|t| !t.is_empty());

    let mut clipboard = Some(
        Clipboard::new().map_err(|e| format!("Failed to initialize clipboard: {e}"))?,
    );

    tunnel::serve(&endpoint, token.as_deref(), move |text| {
        if let Some(ctx) = clipboard.as_mut() {
            if ctx.set_text(text.as_str()).is_ok() {
                return Ok(());
            }
            // Drop old handle cleanly before re-initializing (important on X11).
            clipboard = None;
        }

        let mut fresh =
            Clipboard::new().map_err(|e| format!("Failed to initialize clipboard: {e}"))?;
        fresh
            .set_text(text)
            .map_err(|e| format!("Failed to copy to clipboard: {e}"))?;
        clipboard = Some(fresh);
        Ok(())
    })
}

fn run_copy(opts: CopyOptions, env_cfg: &EnvConfig) -> Result<(), String> {
    let plan = resolve_copy_plan(&opts, env_cfg)?;

    let mut buffer = String::new();
    io::stdin()
        .read_to_string(&mut buffer)
        .map_err(|e| format!("Failed to read from stdin: {e}"))?;

    match plan {
        CopyPlan::Osc52 { allow_piped_stdout } => {
            osc52::copy(&buffer, env_cfg.in_screen, allow_piped_stdout)?;
        }
        CopyPlan::Tunnel { endpoint, token } => {
            tunnel::send(&endpoint, token.as_deref(), &buffer)?;
        }
        CopyPlan::LocalOnly => {
            copy_local(&buffer)?;
        }
        CopyPlan::LocalWithFallback { tunnel_fallback } => {
            match Clipboard::new() {
                Ok(mut ctx) => {
                    ctx.set_text(buffer)
                        .map_err(|e| format!("Failed to copy to clipboard: {e}"))?;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(init_err) => {
                    if let Some((endpoint, token)) = tunnel_fallback {
                        tunnel::send(&endpoint, token.as_deref(), &buffer).map_err(|t_err| {
                            format!(
                                "Failed to initialize local clipboard ({init_err}) and tunnel failed ({t_err})"
                            )
                        })?;
                    } else {
                        osc52::copy(&buffer, env_cfg.in_screen, false).map_err(|osc_err| {
                            format!(
                                "Failed to initialize clipboard: {init_err} (OSC 52 fallback unavailable: {osc_err})"
                            )
                        })?;
                    }
                }
            }
        }
    }

    println!("copied");
    Ok(())
}

fn copy_local(text: &str) -> Result<(), String> {
    let mut ctx = Clipboard::new().map_err(|e| format!("Failed to initialize clipboard: {e}"))?;
    ctx.set_text(text)
        .map_err(|e| format!("Failed to copy to clipboard: {e}"))?;
    std::thread::sleep(Duration::from_millis(50));
    Ok(())
}

fn resolve_copy_plan(opts: &CopyOptions, env_cfg: &EnvConfig) -> Result<CopyPlan, String> {
    let has_tunnel_args = opts.tunnel.addr.is_some()
        || opts.tunnel.socket.is_some()
        || opts.tunnel.token.is_some();
    let token = opts
        .tunnel
        .token
        .clone()
        .or_else(|| env_cfg.tclip_token.clone())
        .filter(|t| !t.is_empty());

    match opts.forced {
        Some(ForcedTransport::Osc52) => {
            if has_tunnel_args {
                return Err("--osc52 cannot be combined with tunnel options (--addr, --socket, --token)".to_string());
            }
            Ok(CopyPlan::Osc52 { allow_piped_stdout: true })
        }
        Some(ForcedTransport::Local) => {
            if has_tunnel_args {
                return Err("--local cannot be combined with tunnel options (--addr, --socket, --token)".to_string());
            }
            Ok(CopyPlan::LocalOnly)
        }
        Some(ForcedTransport::Tunnel) => {
            let endpoint = resolve_endpoint(
                opts.tunnel.addr.as_deref(),
                opts.tunnel.socket.as_deref(),
                env_cfg,
            )?;
            Ok(CopyPlan::Tunnel { endpoint, token })
        }
        None if has_tunnel_args => {
            let endpoint = resolve_endpoint(
                opts.tunnel.addr.as_deref(),
                opts.tunnel.socket.as_deref(),
                env_cfg,
            )?;
            Ok(CopyPlan::Tunnel { endpoint, token })
        }
        None => {
            let env_tunnel = if env_cfg.tclip_socket.is_some() || env_cfg.tclip_addr.is_some() {
                Some((resolve_endpoint(None, None, env_cfg)?, token))
            } else {
                None
            };

            if env_cfg.is_ssh {
                if let Some((endpoint, token)) = env_tunnel {
                    Ok(CopyPlan::Tunnel { endpoint, token })
                } else {
                    Ok(CopyPlan::Osc52 { allow_piped_stdout: false })
                }
            } else {
                Ok(CopyPlan::LocalWithFallback { tunnel_fallback: env_tunnel })
            }
        }
    }
}

fn resolve_endpoint(
    cli_addr: Option<&str>,
    cli_socket: Option<&std::path::Path>,
    env_cfg: &EnvConfig,
) -> Result<Endpoint, String> {
    if cli_addr.is_some() && cli_socket.is_some() {
        return Err("Cannot specify both --addr and --socket".to_string());
    }

    if let Some(socket) = cli_socket {
        return make_unix_endpoint(socket.to_path_buf());
    }
    if let Some(addr) = cli_addr {
        return Ok(Endpoint::Tcp(addr.to_string()));
    }
    if let Some(socket) = &env_cfg.tclip_socket {
        return make_unix_endpoint(PathBuf::from(socket));
    }
    if let Some(addr) = &env_cfg.tclip_addr {
        return Ok(Endpoint::Tcp(addr.clone()));
    }
    Ok(Endpoint::Tcp(tunnel::DEFAULT_ADDR.to_string()))
}

#[cfg(unix)]
fn make_unix_endpoint(path: PathBuf) -> Result<Endpoint, String> {
    if path.as_os_str().is_empty() {
        return Err("Socket path cannot be empty".to_string());
    }
    Ok(Endpoint::Unix(path))
}

#[cfg(not(unix))]
fn make_unix_endpoint(_path: PathBuf) -> Result<Endpoint, String> {
    Err("Unix sockets (--socket / TCLIP_SOCKET) are only supported on Unix systems".to_string())
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let (is_serve, rest) = match args.first().map(String::as_str) {
        Some("serve") => (true, &args[1..]),
        _ => (false, args),
    };

    let mut copy_opts = CopyOptions::default();
    let mut tunnel_args = TunnelArgs::default();
    let mut i = 0;

    while i < rest.len() {
        let arg = &rest[i];
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-o" | "--osc52" if !is_serve => {
                set_forced(&mut copy_opts.forced, ForcedTransport::Osc52)?;
            }
            "-t" | "--tunnel" if !is_serve => {
                set_forced(&mut copy_opts.forced, ForcedTransport::Tunnel)?;
            }
            "-l" | "--local" if !is_serve => {
                set_forced(&mut copy_opts.forced, ForcedTransport::Local)?;
            }
            _ => {
                if let Some(val) = take_flag_value(rest, &mut i, "-a", "--addr")? {
                    tunnel_args.addr = Some(val);
                } else if let Some(val) = take_flag_value(rest, &mut i, "-s", "--socket")? {
                    tunnel_args.socket = Some(PathBuf::from(val));
                } else if let Some(val) = take_flag_value(rest, &mut i, "", "--token")? {
                    tunnel_args.token = Some(val);
                } else if !is_serve && arg == "serve" {
                    return Err("'serve' must be the first argument (e.g. 'tclip serve')".to_string());
                } else {
                    return Err(format!("Unknown argument: {arg}\nRun 'tclip --help' for usage."));
                }
            }
        }
        i += 1;
    }

    if tunnel_args.addr.is_some() && tunnel_args.socket.is_some() {
        return Err("Cannot specify both --addr and --socket".to_string());
    }

    if is_serve {
        Ok(Command::Serve(ServeOptions { tunnel: tunnel_args }))
    } else {
        copy_opts.tunnel = tunnel_args;
        Ok(Command::Copy(copy_opts))
    }
}

fn set_forced(slot: &mut Option<ForcedTransport>, next: ForcedTransport) -> Result<(), String> {
    if let Some(prev) = slot
        && *prev != next
    {
        return Err("Conflicting transport flags (--osc52, --tunnel, --local)".to_string());
    }
    *slot = Some(next);
    Ok(())
}

fn take_flag_value(
    args: &[String],
    index: &mut usize,
    short: &str,
    long: &str,
) -> Result<Option<String>, String> {
    let arg = &args[*index];
    if (!short.is_empty() && arg == short) || arg == long {
        if *index + 1 >= args.len() {
            return Err(format!("Missing value for {arg}"));
        }
        *index += 1;
        let val = args[*index].clone();
        if val.is_empty() {
            return Err(format!("Value for {arg} cannot be empty"));
        }
        return Ok(Some(val));
    }

    let eq_prefix = format!("{long}=");
    if let Some(val) = arg.strip_prefix(&eq_prefix) {
        if val.is_empty() {
            return Err(format!("Value for {long} cannot be empty"));
        }
        return Ok(Some(val.to_string()));
    }

    Ok(None)
}

fn print_help() {
    println!(
        "\
tclip {VERSION} - terminal clipboard utility

USAGE:
    <command> | tclip [OPTIONS]
    tclip serve [OPTIONS]

COPY OPTIONS:
    -o, --osc52              Force OSC 52 terminal escape sequence
    -t, --tunnel             Force tunnel mode (send to 'tclip serve')
    -l, --local              Force local OS clipboard
    -a, --addr <HOST:PORT>   Tunnel TCP address (default: $TCLIP_ADDR or {default_addr})
    -s, --socket <PATH>      Tunnel Unix socket path (Unix only; or $TCLIP_SOCKET)
        --token <TOKEN>      Shared secret token for tunnel (or $TCLIP_TOKEN)
    -h, --help               Print help
    -V, --version            Print version

SERVE OPTIONS (run on local machine for SSH tunnel mode):
    -a, --addr <HOST:PORT>   TCP address to listen on (default: $TCLIP_ADDR or {default_addr})
    -s, --socket <PATH>      Unix socket path to listen on (Unix only; or $TCLIP_SOCKET)
        --token <TOKEN>      Require matching shared token (or $TCLIP_TOKEN)

AUTO-DETECTION:
    Over SSH (SSH_CONNECTION / SSH_CLIENT / SSH_TTY set):
      Uses tunnel mode if TCLIP_ADDR or TCLIP_SOCKET is set; otherwise uses OSC 52.
    Outside SSH:
      Uses the local OS clipboard, falling back to tunnel/OSC 52 if unavailable.",
        default_addr = tunnel::DEFAULT_ADDR
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parse_copy_and_serve_args() {
        assert_eq!(parse_args(&[]).unwrap(), Command::Copy(CopyOptions::default()));
        assert_eq!(
            parse_args(&s(&["--osc52"])).unwrap(),
            Command::Copy(CopyOptions {
                forced: Some(ForcedTransport::Osc52),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_args(&s(&["-t", "--addr=127.0.0.1:9000", "--token", "abc"])).unwrap(),
            Command::Copy(CopyOptions {
                forced: Some(ForcedTransport::Tunnel),
                tunnel: TunnelArgs {
                    addr: Some("127.0.0.1:9000".to_string()),
                    socket: None,
                    token: Some("abc".to_string()),
                },
            })
        );
        assert_eq!(
            parse_args(&s(&["serve", "-a", "127.0.0.1:9999"])).unwrap(),
            Command::Serve(ServeOptions {
                tunnel: TunnelArgs {
                    addr: Some("127.0.0.1:9999".to_string()),
                    ..Default::default()
                },
            })
        );
        assert!(parse_args(&s(&["--osc52", "--tunnel"])).is_err());
        assert!(parse_args(&s(&["--addr", "127.0.0.1:8377", "--socket", "/tmp/a.sock"])).is_err());
        assert!(parse_args(&s(&["--addr"])).is_err());
        assert!(parse_args(&s(&["serve", "--osc52"])).is_err());
        assert!(parse_args(&s(&["unknown"])).is_err());
    }

    #[test]
    fn routing_auto_detection() {
        let local_env = EnvConfig::default();
        assert_eq!(
            resolve_copy_plan(&CopyOptions::default(), &local_env).unwrap(),
            CopyPlan::LocalWithFallback { tunnel_fallback: None }
        );

        let ssh_env = EnvConfig { is_ssh: true, ..Default::default() };
        assert_eq!(
            resolve_copy_plan(&CopyOptions::default(), &ssh_env).unwrap(),
            CopyPlan::Osc52 { allow_piped_stdout: false }
        );

        let ssh_tunnel_env = EnvConfig {
            is_ssh: true,
            tclip_addr: Some("127.0.0.1:8377".to_string()),
            tclip_token: Some("tok".to_string()),
            ..Default::default()
        };
        assert_eq!(
            resolve_copy_plan(&CopyOptions::default(), &ssh_tunnel_env).unwrap(),
            CopyPlan::Tunnel {
                endpoint: Endpoint::Tcp("127.0.0.1:8377".to_string()),
                token: Some("tok".to_string()),
            }
        );

        // Local flag overrides SSH auto-detection.
        let local_forced = CopyOptions {
            forced: Some(ForcedTransport::Local),
            ..Default::default()
        };
        assert_eq!(
            resolve_copy_plan(&local_forced, &ssh_env).unwrap(),
            CopyPlan::LocalOnly
        );

        // Passing --addr implies tunnel mode even without --tunnel.
        let addr_only = CopyOptions {
            tunnel: TunnelArgs {
                addr: Some("127.0.0.1:9001".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            resolve_copy_plan(&addr_only, &local_env).unwrap(),
            CopyPlan::Tunnel {
                endpoint: Endpoint::Tcp("127.0.0.1:9001".to_string()),
                token: None,
            }
        );

        // Conflicting --osc52 + --addr is rejected.
        let conflict = CopyOptions {
            forced: Some(ForcedTransport::Osc52),
            tunnel: TunnelArgs {
                addr: Some("127.0.0.1:9001".to_string()),
                ..Default::default()
            },
        };
        assert!(resolve_copy_plan(&conflict, &local_env).is_err());
    }
}
