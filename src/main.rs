mod config;
mod detector;
mod history;
mod http;
mod model;
mod output;
mod scrapers;
mod site;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use chrono::{FixedOffset, Utc};

use crate::config::Config;
use crate::http::Http;
use crate::model::{BankPromo, Chain, Offer};
use crate::output::{ChainReport, RunReport};

const USAGE: &str = "\
Usage:
  ofertas-rosario scrape [--only carrefour,coto,dar,jumbo,lagallega] [--config config/stores.toml] [--data data]
  ofertas-rosario build  [--config config/stores.toml] [--site config/site.toml] [--data data] [--out dist]

Commands:
  scrape   Read today's offers from each chain and write data/offers/<chain>.json and data/run.json
  build    Generate the static site from data/ into dist/";

struct Args {
    command: String,
    only: Option<Vec<Chain>>,
    config: PathBuf,
    site: PathBuf,
    data: PathBuf,
    out: PathBuf,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let mut parsed = Args {
        command,
        only: None,
        config: PathBuf::from("config/stores.toml"),
        site: PathBuf::from("config/site.toml"),
        data: PathBuf::from("data"),
        out: PathBuf::from("dist"),
    };
    while let Some(flag) = args.next() {
        let mut value = || args.next().with_context(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--only" => {
                let chains = value()?
                    .split(',')
                    .map(|id| Chain::from_id(id.trim()).with_context(|| format!("unknown chain {id:?}")))
                    .collect::<Result<Vec<_>>>()?;
                parsed.only = Some(chains);
            }
            "--config" => parsed.config = PathBuf::from(value()?),
            "--data" => parsed.data = PathBuf::from(value()?),
            "--site" => parsed.site = PathBuf::from(value()?),
            "--out" => parsed.out = PathBuf::from(value()?),
            other => bail!("unknown argument {other:?}\n\n{USAGE}"),
        }
    }
    Ok(parsed)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    let args = parse_args()?;
    match args.command.as_str() {
        "scrape" => scrape(args).await,
        "build" => {
            let config = Config::load(&args.config)?;
            let site_config = site::SiteConfig::load(&args.site)?;
            site::build(&args.data, &args.out, &site_config, &config)
        }
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

async fn scrape(args: Args) -> Result<()> {
    let config = Config::load(&args.config)?;
    let wanted = |chain: Chain| config.enabled(chain) && args.only.as_ref().is_none_or(|only| only.contains(&chain));

    // Each chain runs in parallel with its own client; a failing chain never stops the others.
    let (carrefour, coto, dar, jumbo, lagallega) = tokio::join!(
        run_chain(wanted(Chain::Carrefour), &config, Chain::Carrefour),
        run_chain(wanted(Chain::Coto), &config, Chain::Coto),
        run_chain(wanted(Chain::Dar), &config, Chain::Dar),
        run_chain(wanted(Chain::Jumbo), &config, Chain::Jumbo),
        run_chain(wanted(Chain::LaGallega), &config, Chain::LaGallega),
    );

    // Argentina has no daylight saving time: always UTC-3.
    let now = Utc::now().with_timezone(&FixedOffset::west_opt(3 * 3600).expect("valid offset"));
    let mut report = RunReport::new(now);
    let results = [
        (Chain::Carrefour, carrefour),
        (Chain::Coto, coto),
        (Chain::Dar, dar),
        (Chain::Jumbo, jumbo),
        (Chain::LaGallega, lagallega),
    ];
    for (chain, result) in results {
        let Some((result, promos, seconds)) = result else { continue };
        save_promos(&args.data, chain, promos);
        let result = result.and_then(|offers| check_volume(&args.data, chain, offers));
        let chain_report = match result {
            Ok(mut offers) => {
                detector::finalize(&mut offers);
                output::write_offers(&args.data, chain, &mut offers)?;
                tracing::info!("{}: {} offers in {seconds}s", chain.id(), offers.len());
                ChainReport { ok: true, offers: offers.len(), seconds, error: None }
            }
            Err(error) => {
                // Keep the previous file (check_volume compares against it). run.json marks the chain
                // as failed, so the site publishes it with no offers until a scrape works again.
                tracing::error!("{}: failed after {seconds}s: {error:#}", chain.id());
                ChainReport { ok: false, offers: 0, seconds, error: Some(format!("{error:#}")) }
            }
        };
        report.chains.insert(chain.id().to_string(), chain_report);
    }

    let ran = report.chains.len();
    let failed = report.chains.values().filter(|c| !c.ok).count();
    output::write_report(&args.data, report)?;
    if ran > 0 && failed == ran {
        bail!("every chain failed");
    }
    Ok(())
}

/// Offer counts swing a lot from day to day (a chain can end most of its promos overnight), so
/// a drop is real data, not an error. Zero offers is treated as a broken scraper (site redesign,
/// blocked request, a promo collection that changed) and keeps the old file, even with no
/// previous day to compare: a first run with nothing is as broken as any other. Big drops are logged.
fn check_volume(data_dir: &std::path::Path, chain: Chain, offers: Vec<Offer>) -> Result<Vec<Offer>> {
    let previous = output::previous_count(data_dir, chain);
    if offers.is_empty() {
        match previous {
            Some(previous) if previous > 0 => bail!("brought no offers (previous file had {previous}); keeping the previous file"),
            _ => bail!("brought no offers"),
        }
    }
    let Some(previous) = previous else {
        return Ok(offers);
    };
    if offers.len() * 2 < previous {
        tracing::warn!("{}: {} offers, less than half of the previous {previous}", chain.id(), offers.len());
    }
    Ok(offers)
}

/// Bank promos are a side read: failing (or bringing none after a day that had some) keeps the
/// previous file and never marks the chain as failed.
fn save_promos(data_dir: &std::path::Path, chain: Chain, promos: Result<Option<Vec<BankPromo>>>) {
    let mut promos = match promos {
        Ok(Some(promos)) => promos,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!("{}: bank promos failed, keeping the previous file: {error:#}", chain.id());
            return;
        }
    };
    if promos.is_empty() && output::previous_promo_count(data_dir, chain).is_some_and(|n| n > 0) {
        tracing::warn!("{}: no bank promos today, keeping the previous file", chain.id());
        return;
    }
    if let Err(error) = output::write_promos(data_dir, chain, &mut promos) {
        tracing::warn!("{}: could not write bank promos: {error:#}", chain.id());
    }
}

type ChainRun = (Result<Vec<Offer>>, Result<Option<Vec<BankPromo>>>, u64);

async fn run_chain(enabled: bool, config: &Config, chain: Chain) -> Option<ChainRun> {
    if !enabled {
        return None;
    }
    let start = Instant::now();
    // DAR needs a session cookie and an old TLS cipher suite; La Gallega (same platform) the cookie.
    let is_dar = chain == Chain::Dar;
    let cookies = is_dar || chain == Chain::LaGallega;
    let http = match Http::new(&config.user_agent, config.request_delay_ms, cookies, is_dar) {
        Ok(http) => http,
        Err(error) => return Some((Err(error), Ok(None), start.elapsed().as_secs())),
    };
    let result = match chain {
        Chain::Carrefour => scrapers::carrefour::scrape(&config.carrefour, &config.categories, &http).await,
        Chain::Coto => scrapers::coto::scrape(&config.coto, &config.categories, &http).await,
        Chain::Dar => scrapers::dar::scrape(&config.dar, &http).await,
        Chain::Jumbo => scrapers::jumbo::scrape(&config.jumbo, &config.categories, &http).await,
        Chain::LaGallega => scrapers::lagallega::scrape(&config.lagallega, &http).await,
    };
    let seconds = start.elapsed().as_secs();
    // Same client and pacing as the offers, a few requests more.
    let promos = scrapers::promos::scrape(chain, &config.promo_names, &http).await;
    Some((result, promos, seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ofertas-rosario-volume-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("offers")).unwrap();
        dir
    }

    fn one_offer() -> Vec<Offer> {
        serde_json::from_str(
            r#"[{"chain":"jumbo","store":"x","id":"1","ean":null,"name":"Yerba","price":100,"list_price":200,"discount_pct":50,"promo":null,"url":null,"image":null,"source":"web"}]"#,
        )
        .unwrap()
    }

    #[test]
    fn zero_offers_fail_even_on_the_first_run() {
        let dir = data_dir("first");
        assert!(check_volume(&dir, Chain::Jumbo, Vec::new()).is_err());
        std::fs::write(dir.join("offers/jumbo.json"), "[]").unwrap();
        assert!(check_volume(&dir, Chain::Jumbo, Vec::new()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zero_offers_after_a_full_day_keep_the_previous_file() {
        let dir = data_dir("previous");
        std::fs::write(dir.join("offers/jumbo.json"), serde_json::to_string(&one_offer()).unwrap()).unwrap();
        let error = check_volume(&dir, Chain::Jumbo, Vec::new()).unwrap_err();
        assert!(format!("{error}").contains("previous file had 1"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn any_offers_pass_with_or_without_a_previous_day() {
        let dir = data_dir("pass");
        assert_eq!(check_volume(&dir, Chain::Jumbo, one_offer()).unwrap().len(), 1);
        std::fs::write(dir.join("offers/jumbo.json"), "[]").unwrap();
        assert_eq!(check_volume(&dir, Chain::Jumbo, one_offer()).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
