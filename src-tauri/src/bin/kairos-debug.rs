#[tokio::main]
async fn main() {
    if let Err(error) = kairos_lib::debug_cli::run().await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
