# tclip

`tclip` is a simple, lightweight command-line tool written in Rust that reads outputs piped into it and puts them in the clipboard enabling us to copy text without touching a mouse or a touch pad.

## Installation
 
if you have the cargo package manger installed you can simply install
`tclip` directly from [crates.io](https://crates.io/crates/tclip) using Cargo:

```bash
cargo install tclip
```
else

**For Windows**

Paste the line below in powershell to install `tclip`:

```powershell
irm https://raw.githubusercontent.com/yeabisra-b/tclip/main/install.ps1 | iex

```
**For Linux**

Paste the line below in Terminal to install `tclip`:

```bash
curl -sSL https://raw.githubusercontent.com/yeabisra-b/tclip/main/install.sh | bash

```

## Usage

Simply pipe any command's output into `tclip`:

```bash
# Copy a simple string
echo "Hello, World!" | tclip

# Copy the contents of a file
cat src/main.rs | tclip

# Copy the output of a command
ls -la | tclip
```

## SSH Usage

`tclip` works over SSH in two ways:

### 1. Zero-Config OSC 52 (Default)

When running inside an SSH session (`SSH_CONNECTION`, `SSH_CLIENT`, or `SSH_TTY` is set) or when no local display server is available, `tclip` automatically sends the clipboard payload via the **OSC 52** terminal escape sequence to your local terminal emulator.

```bash
# On the remote server — works automatically over SSH
cat ~/.ssh/id_ed25519.pub | tclip

# Or force OSC 52 explicitly
echo "hello" | tclip --osc52
```

- Supported by modern terminals: iTerm2, WezTerm, Kitty, Alacritty, Ghostty, Windows Terminal, Konsole, Foot, xterm, and recent GNOME Terminal/VTE.
- Inside `tmux`: works with `set -g set-clipboard external` (default) or `set -g set-clipboard on`.

### 2. Local Daemon + SSH Reverse Tunnel (For Unsupported Terminals or Large Payloads)

If your terminal does not support OSC 52 (such as macOS Terminal.app) or you copy large payloads exceeding terminal OSC 52 size limits (~74 KB in stricter terminals), run `tclip serve` locally and forward a port or Unix socket over SSH:

**Using TCP (works across Linux, macOS, and Windows):**
```bash
# 1. On your local machine
tclip serve

# 2. Connect with reverse port forwarding
ssh -R 8377:127.0.0.1:8377 user@remote

# 3. On the remote machine
cat large_file.log | tclip --tunnel

# Optional: set TCLIP_ADDR on the remote host so plain `tclip` uses the tunnel automatically
export TCLIP_ADDR=127.0.0.1:8377
cat large_file.log | tclip
```

**Using a Unix Socket (recommended on shared Unix servers):**
```bash
# 1. On your local machine
tclip serve --socket /tmp/tclip.sock

# 2. Connect with StreamLocal forwarding (or configure RemoteForward in ~/.ssh/config)
ssh -o StreamLocalBindUnlink=yes -R /tmp/tclip-remote.sock:/tmp/tclip.sock user@remote

# 3. On the remote machine
export TCLIP_SOCKET=/tmp/tclip-remote.sock
cat large_file.log | tclip
```

You can also require a shared secret token with `--token <secret>` (or `TCLIP_TOKEN`).

### Options

- `-o, --osc52` — Force OSC 52 escape sequence
- `-t, --tunnel` — Force SSH tunnel mode
- `-l, --local` — Force local OS clipboard (e.g., for `ssh -X` X11 forwarding)
- `-a, --addr <HOST:PORT>` — Tunnel TCP address (default: `$TCLIP_ADDR` or `127.0.0.1:8377`)
- `-s, --socket <PATH>` — Tunnel Unix socket path (Unix only; or `$TCLIP_SOCKET`)
- `--token <TOKEN>` — Shared secret token for tunnel auth (or `$TCLIP_TOKEN`)
- `tclip serve` — Start local clipboard server for tunnel mode

## Supported Platforms

`tclip` uses the [arboard](https://crates.io/crates/arboard) crate under the hood, giving it excellent cross-platform support. It works across:
- **Linux** (X11 and Wayland)
- **macOS**
- **Windows**


*(Note if youre in Lnux x11 and not using a clipboard manager because `tclip` exits immedietely after copying you will lose the content before you can paste it ).*

## Uninstallation

**If installed via Cargo:**
```bash
cargo uninstall tclip
```

**For Windows:**
```powershell
irm https://raw.githubusercontent.com/yeabisra-b/tclip/main/uninstall.ps1 | iex
```

**For Linux:**
```bash
curl -sSL https://raw.githubusercontent.com/yeabisra-b/tclip/main/uninstall.sh | bash
```

## License


This project is licensed under the MIT license.
