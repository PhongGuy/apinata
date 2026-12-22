//! Which OpenAPI description a run checks its responses against, from the two flags and the
//! collection's own setting, loaded before anything is sent.

use anyhow::anyhow;
use apinata_core::contract::{Contract, ContractError};
use apinata_core::import::{SourceFetch, SpecLocation};
use apinata_core::{Collection, FileAccess};

use crate::{RunArgs, network};

/// The contract this run checks against: `None` when checking is off. Errors when checking
/// is on and the description cannot be found, read, fetched or parsed.
pub(crate) async fn load(args: &RunArgs, c: &Collection) -> anyhow::Result<Option<Contract>> {
    if args.no_contract {
        return Ok(None);
    }
    let location = match args.contract.as_deref() {
        Some(value) if !value.is_empty() => given(value)?,
        None if !c.file().contract().enabled => return Ok(None),
        // A bare flag or the collection's switch: the collection names the description.
        _ => Contract::source(c).ok_or_else(|| anyhow!("{}", ContractError::NoSource))?,
    };
    let mut fetch = SourceFetch::default().network(network::settings(&args.network));
    fetch.insecure = args.insecure;
    // The error is passed on as it displays, so no cause chain repeats the message.
    let contract = Contract::load(c, &location, &fetch, FileAccess::Anywhere)
        .await
        .map_err(|e| anyhow!("{e}"))?;
    if contract.is_swagger2() && !crate::query_notice::quiet() {
        eprintln!(
            "note: Swagger 2 descriptions are not checked, so every contract check is skipped"
        );
    }
    Ok(Some(contract))
}

/// Where a `--contract=VALUE` points: an http(s) link as given, anything else a file path made
/// absolute against the working directory, since core joins a relative one to the collection.
fn given(value: &str) -> anyhow::Result<SpecLocation> {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(SpecLocation::Link(value.to_owned()));
    }
    let path = std::path::absolute(value)
        .map_err(|e| anyhow!("cannot read the working directory: {e}"))?;
    Ok(SpecLocation::File(path))
}
