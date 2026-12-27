# rexcode-terminal

PTY sessions that keep running after their clients leave. It uses `portable-pty` for processes and `alacritty_terminal` for the emulated screen. Linux only.

## Usage

Set `XDG_RUNTIME_DIR` to your private login runtime directory, then start the server.

```sh
cargo run -p rexcode-terminal -- serve
```

In another terminal:

```sh
alias rt='cargo run -q -p rexcode-terminal --'
ID=$(rt spawn --cwd ~/project -- bash)
rt attach "$ID"               # Ctrl-] detaches; the shell keeps running
rt input "$ID" --enter 'ls'
rt screen "$ID"               # visible screen as plain text
rt output "$ID" --from 0      # raw bytes; next offset is printed to stderr
rt resize "$ID" 40 120
rt list
rt kill "$ID"                 # end processes, keep output
rt remove "$ID"               # discard the session
rt shutdown                   # end everything and stop the server
```

Without a program, `spawn` runs `$SHELL` or `/bin/sh`. Programs inherit the server's environment, with `TERM=xterm-256color` and any `--env` values.

## Attach, detach and replay

`attach` resizes the session to your window, draws the current screen and follows new output. The redrawn screen is plain text, so earlier colors and terminal modes are not restored until the program repaints. `attach --from OFFSET` replays raw bytes instead. Replayed terminal queries can make your terminal type a reply into the program. If the offset has been discarded, the screen is redrawn.

`detach ID` detaches all clients of a session from elsewhere.

Each session keeps its newest 4 MiB of output in memory. Offsets count every byte since the session started. Reading discarded output returns what remains and marks it truncated.

While no client is attached, the server answers terminal queries such as cursor position. While one is attached, your terminal answers them. With several attached clients, each answers.

## Processes

`kill`, `remove` and `shutdown` send a hangup to every process in the PTY's session, including background jobs, then kill survivors after 500 ms. A process that starts its own session, for example with `setsid`, is not tracked.

Stop the server with `shutdown`. If the server is signalled or crashes, sessions and their output are lost, and processes that ignore the hangup from the closing PTY can survive.

## Security and limits

The server listens only on `$XDG_RUNTIME_DIR/rexcode/terminal.sock`. The directory must be private and owned by you, and both ends check that the peer has the same user ID. There is no network listener. Any process running as your user can control the sessions.

Limits are 32 sessions, 64 connections, 64 KiB per input request and 1000 rows or columns. Input is refused when a program stops reading it. Requests are not retried, so after a lost reply check the screen before sending input again.

## Library

`Manager` owns sessions in process, `Server` exposes it and `Client` sends `Request` values. The protocol is one JSON line in each direction per connection, with bytes encoded as base64. It is separate from `rexcode-protocol`.
