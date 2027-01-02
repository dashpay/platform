//! Compares the answers of two RPC servers on the same chain, one of the engine and one of
//! Tenderdash, or serves a recorded chain to compare with a node that has the same one.

use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use platform_consensus_sim::recorded::RecordedChain;
use platform_consensus_sim::rpc::{difference, odd_questions, post, questions, serve_recorded};
use serde_json::{json, Value};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(about = "Compares the engine's RPC answers with Tenderdash's")]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serves the first blocks of a corpus.
    Serve(ServeArguments),
    /// Asks two servers the same and compares what they answer.
    Compare(CompareArguments),
    /// Writes down what Tenderdash answers, for the tests: a question and an answer in each line.
    Record(RecordArguments),
}

#[derive(Args)]
struct ServeArguments {
    /// A directory `oracle/main.go` wrote.
    corpus: PathBuf,
    /// How many blocks to serve.
    #[arg(long, default_value_t = 1000)]
    blocks: usize,
    /// Where to listen.
    #[arg(long)]
    listen: SocketAddr,
}

#[derive(Args)]
struct RecordArguments {
    /// Tenderdash's server.
    tenderdash: String,
    /// The heights to ask about.
    #[arg(required = true)]
    heights: Vec<i64>,
}

#[derive(Args)]
struct CompareArguments {
    /// The engine's server, as `<host>:<port>`.
    engine: String,
    /// Tenderdash's server.
    tenderdash: String,
    /// The first height to ask about.
    #[arg(long, default_value_t = 1)]
    from: i64,
    /// The last height to ask about, which both have to have the next block of.
    #[arg(long)]
    to: i64,
    /// How many heights to go on after each.
    #[arg(long, default_value_t = 1)]
    step: usize,
    /// Tenderdash has an index of transactions.
    #[arg(long)]
    index: bool,
}

fn record(arguments: &RecordArguments) -> Result<(), Box<dyn Error>> {
    let mut all = odd_questions();
    for height in &arguments.heights {
        all.extend(questions(
            *height,
            &ask_block(&arguments.tenderdash, *height)?,
            false,
        ));
    }
    for question in all {
        let answer = post(&arguments.tenderdash, &question)?;
        println!("{}", json!([question, answer]));
    }
    Ok(())
}

fn ask_block(server: &str, height: i64) -> Result<Value, Box<dyn Error>> {
    let params = json!({"height": height});
    post(
        server,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "block", "params": params}),
    )
}

fn compare(arguments: &CompareArguments) -> Result<bool, Box<dyn Error>> {
    let (mut asked, mut same) = (0_u64, 0_u64);
    let mut ask = |question: &Value| -> Result<(), Box<dyn Error>> {
        let ours = post(&arguments.engine, question)?;
        let theirs = post(&arguments.tenderdash, question)?;
        asked += 1;
        match difference("", &ours, &theirs) {
            None => same += 1,
            Some(difference) => {
                println!(
                    "{} {}: {difference}",
                    question["method"], question["params"]
                );
            }
        }
        Ok(())
    };
    for question in odd_questions() {
        ask(&question)?;
    }
    for height in (arguments.from..=arguments.to).step_by(arguments.step.max(1)) {
        let block = ask_block(&arguments.tenderdash, height)?;
        for question in questions(height, &block, arguments.index) {
            ask(&question)?;
        }
    }
    println!("{same} of {asked} answers are the same");
    Ok(same == asked)
}

fn main() -> Result<(), Box<dyn Error>> {
    match Arguments::parse().command {
        Command::Serve(arguments) => {
            let chain = Arc::new(RecordedChain::read(&arguments.corpus, arguments.blocks)?);
            tokio::runtime::Runtime::new()?.block_on(async {
                let listener = TcpListener::bind(arguments.listen).await?;
                println!("serving {} blocks", chain.records.len());
                serve_recorded(chain, listener).await
            })
        }
        Command::Record(arguments) => record(&arguments),
        Command::Compare(arguments) if compare(&arguments)? => Ok(()),
        Command::Compare(_) => Err("the answers differ".into()),
    }
}
