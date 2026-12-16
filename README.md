# DDNet-Protocol

An unofficial DDNet 0.6 client written in Rust. Join a server or chat from your terminal.

## Build

Install [Rust](https://rustup.rs/) and run these commands from the project directory.

```sh
cargo build --release
cargo test
```

## Usage

Replace `127.0.0.1:8303` your server's address and port

### Live chat

Connect as a spectator.

```sh
cargo run --release -- chat 127.0.0.1:8303 --name nameless_tee --skin greyfox --clan cool_monkeys
```

Once you see `Entered spectator mode`, type a message and press Enter. Type `/quit` to leave.

Add `--json --log chat.jsonl` to save messages and player events to a file.

### Join

Connect as a player. The client moves your character periodically.

```sh
cargo run --release -- join 127.0.0.1:8303 --name nameless --skin greyfox --clan cool_monkeys
```

Run `cargo run -- --help` for all options.

[Third-party notices](THIRD_PARTY_NOTICES.md)
