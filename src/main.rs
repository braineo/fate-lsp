// The capabilities sent to servers are one large json! literal.
#![recursion_limit = "256"]

mod adapter;
mod caps;
mod completion;
mod config;
mod document;
mod results;
mod server;
mod session;
mod settings;
mod watch;
mod wire;

use std::path::PathBuf;

use anyhow::Result;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::unbounded_channel;

use session::{Event, Session};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut user_config = None;
    let mut extensions = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => user_config = args.next().map(PathBuf::from),
            "--snippets" => drop(server::SNIPPETS.set(true)),
            "--extensions" => extensions = true,
            "--version" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            other => anyhow::bail!(
                "unknown argument `{other}` (usage: fate-lsp [--config FILE] [--snippets | --extensions])"
            ),
        }
    }
    let config = config::Config::load(user_config.as_deref())?;
    if extensions {
        for extension in config.extensions() {
            println!("{extension}");
        }
        return Ok(());
    }

    let (events, rx) = unbounded_channel();
    let (out, mut out_rx) = unbounded_channel::<String>();

    tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let from_emacs = events.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            match serde_json::from_str(&line) {
                Ok(message) => drop(from_emacs.send(Event::Emacs(message))),
                Err(e) => eprintln!("fate-lsp: bad message from Emacs: {e}: {line}"),
            }
        }
        let _ = from_emacs.send(Event::EmacsClosed);
    });

    Session::new(config, events, out).run(rx).await;
    Ok(())
}
