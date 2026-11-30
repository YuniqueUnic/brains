//! Print a reviewable plan from a JSON request and immutable vault snapshots on stdin.
use brains_sdk::planner::{Request, Snapshot, plan};
use serde::Deserialize;

#[derive(Deserialize)]
struct Input {
    request: Request,
    snapshots: Vec<Snapshot>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Input = serde_json::from_reader(std::io::stdin().lock())?;
    let result = plan(&input.request, &input.snapshots)?;
    serde_json::to_writer_pretty(std::io::stdout().lock(), &result)?;
    Ok(())
}
