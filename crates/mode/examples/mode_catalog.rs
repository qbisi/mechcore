//! Inspect registrations or execute one read-only mode query.
use anyhow::{Context, Result, ensure};
use mechcore_mode::ModeCatalog;
use mechcore_modpack::perks::PerkCatalog;
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().context("expected PACK MODE [JSON]")?;
    let slug = args.next().context("expected MODE")?;
    let (rules, bindings) = PerkCatalog::load_bound(&[path]).map_err(anyhow::Error::msg)?;
    let catalog = ModeCatalog::compile(&rules, &bindings, &slug)?;
    let output = if let Some(request) = args.next() {
        ensure!(args.next().is_none(), "expected a single JSON request");
        catalog.query(&serde_json::from_str(&request)?)?
    } else {
        catalog.registrations()?
    };
    serde_json::to_writer_pretty(std::io::stdout().lock(), &output)?;
    println!();
    Ok(())
}
