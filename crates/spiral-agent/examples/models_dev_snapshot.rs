//! Provenance (ADR-0009): clean-room developer tool written for
//! this crate; no Miton source text is reproduced here.
//!
//! Regenerates the bundled models.dev snapshot
//! (`crates/spiral-agent/src/models_dev_snapshot.json`) with the
//! pinned procedure recorded in
//! `docs/research/2026-12-models-dev-client.md`: fetch the live
//! catalogue through [`ModelsDevClient::fetch_raw_filtered`]
//! with [`TypeFilter::All`] (the same confined-egress path the
//! client ships; `type=all` so specialised types are not
//! silently omitted from the validation corpus), validate the full
//! body with [`parse_catalogue`], then write exactly the
//! [`BUNDLED_PROVIDER_IDS`] provider entries, in upstream wire
//! format, pretty-printed in id order. Because the snapshot is
//! produced by the client's own fetch and parser, the bundled
//! bytes cannot drift from the client code's expectations; the
//! research note records the source ETag and SHA-256 of the
//! generation it describes.
//!
//! Usage:
//! `cargo run -p spiral-agent --example models_dev_snapshot -- [output.json] [cache-dir]`
//!
//! This is a generation tool, not a runtime path: it runs only
//! when a maintainer invokes it, and it writes only the output
//! file it is given (plus the client's disk cache).

use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Map, Value};
use spiral_agent::{
    parse_catalogue, ModelsDevClient, RawFetch, TypeFilter, BUNDLED_PROVIDER_IDS, MODELS_DEV_URL,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("models_dev_snapshot: {err}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let output = args.next().map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/models_dev_snapshot.json"),
        PathBuf::from,
    );
    let cache_dir = args.next().map_or_else(
        || std::env::temp_dir().join("spiral-models-dev-snapshot-cache"),
        PathBuf::from,
    );

    let client = ModelsDevClient::new(cache_dir).map_err(|e| e.to_string())?;
    let (etag, body) = match client
        .fetch_raw_filtered(&TypeFilter::All, None)
        .await
        .map_err(|e| e.to_string())?
    {
        RawFetch::Modified { etag, body } => (etag, body),
        RawFetch::NotModified => {
            return Err("server returned 304 to an unconditional fetch".to_string());
        }
    };

    // Validate the whole upstream body through the shipped
    // parser before writing anything: a body the client cannot
    // parse must never become the bundled snapshot.
    let full = parse_catalogue(body.as_bytes()).map_err(|e| e.to_string())?;

    let value: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let top = value
        .as_object()
        .ok_or_else(|| "catalogue top level is not an object".to_string())?;
    let mut subset: Map<String, Value> = Map::new();
    let mut subset_models = 0usize;
    for id in BUNDLED_PROVIDER_IDS {
        let entry = top
            .get(*id)
            .ok_or_else(|| format!("upstream catalogue is missing bundled provider {id}"))?
            .clone();
        if let Some(models) = entry.get("models").and_then(Value::as_object) {
            subset_models += models.len();
        }
        subset.insert((*id).to_string(), entry);
    }
    let text = serde_json::to_string_pretty(&Value::Object(subset)).map_err(|e| e.to_string())?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(&output, format!("{text}\n")).map_err(|e| e.to_string())?;

    // spiral-crypto is a normal dependency of this crate; the
    // digest pins the exact upstream body this snapshot came
    // from (recorded in the research note).
    let sha256 = spiral_crypto::Crypto.sha256_hex(body.as_bytes());
    println!("source: {MODELS_DEV_URL}");
    println!("etag: {}", etag.as_deref().unwrap_or("<none>"));
    println!("bytes: {}", body.len());
    println!("sha256: {sha256}");
    println!(
        "full catalogue parses: {} providers, {} models",
        full.providers.len(),
        full.total_models()
    );
    println!(
        "wrote {} ({} providers, {subset_models} models)",
        output.display(),
        BUNDLED_PROVIDER_IDS.len()
    );
    Ok(())
}
