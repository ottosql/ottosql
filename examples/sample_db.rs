//! Writes a sample SQLite database to try the grid with.
//!
//! ```sh
//! cargo run --example sample_db -- ~/ottosql-sample.sqlite3 500000
//! ```
//!
//! Then add it in OttoSQL as a SQLite connection.

use std::path::PathBuf;
use std::time::Instant;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().ok_or("usage: sample_db <path> [customers]")?);
    let customers: u64 = args.next().map(|n| n.parse()).transpose()?.unwrap_or(500_000);
    let started = Instant::now();
    ottosql::sample::create_sqlite(&path, customers).await?;
    println!("wrote {} with {customers} customers in {:.1?}", path.display(), started.elapsed());
    Ok(())
}
