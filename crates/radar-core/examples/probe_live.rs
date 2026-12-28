//! One-shot live probe using `wreq 0.16.5` + `wreq-util 0.2.1` (Chrome149 emulation).
//! Sends a single plain HTTP GET per marketplace—no challenge solving, no retries, no browsers.
//! Saves HTTP 200 HTML responses into `std::env::temp_dir().join("radar_probe")` for inspection and sanitization.

use radar_core::{HttpRequest, HttpTransport, Platform, WreqTransport};
use std::fs;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::temp_dir().join("radar_probe");
    fs::create_dir_all(&out_dir)?;

    let transport = WreqTransport::chrome_default()?;

    for platform in Platform::ALL {
        let url = platform.listing_url();
        println!("=== {} ({url}) ===", platform.display_name());
        match transport.get(HttpRequest::get(url)).await {
            Ok(resp) => {
                println!(
                    "  status={} final_url={} bytes={} server={:?} waf={:?} cf={:?} content_type={:?}",
                    resp.status,
                    resp.url,
                    resp.body.len(),
                    resp.header("server"),
                    resp.header("x-amzn-waf-action"),
                    resp.header("cf-mitigated"),
                    resp.header("content-type"),
                );
                let snippet: String = resp.body.chars().take(240).collect();
                if !snippet.is_empty() {
                    println!("  snippet={:?}", snippet.replace('\n', " "));
                }
                if resp.status == 200 && !resp.body.is_empty() {
                    let path = out_dir.join(format!("{}_list.html", platform.as_str()));
                    fs::write(&path, &resp.body)?;
                    println!("  saved={}", path.display());
                }
            }
            Err(err) => {
                println!("  error={err}");
            }
        }
    }

    Ok(())
}
