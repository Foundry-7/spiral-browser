//! `spiral-network` HTTP/1.1 client smoke binary.

use spiral_net::DnsResolver;
use spiral_network::Client;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let url = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "https://example.com/".to_string());

    let mut resolver = DnsResolver::new();
    resolver.init()?;

    let client = Client::new(resolver);
    let ua = client.user_agent();
    eprintln!("[http_get] User-Agent: {ua}");

    let response = client.get(&url).await?;
    eprintln!(
        "[http_get] GET {} -> status={} body_len={}",
        url,
        response.status,
        response.body.len()
    );
    Ok(())
}
