//! La Gallega: classic ASP site on the same e-commerce platform as DAR (Interdatos), inside one
//! session cookie. The offers list is a plain GET (`productosnl.asp?TM=CM`), paginated with `pg`.
//!
//! Each product shows the offer price, and the regular price next to it when the offer has one
//! (`.izqdes` struck through, `.der` the offer). Products with a single price (`.izq`) have no
//! "before" price. The product code is the barcode for packaged goods (13 digits) and an internal
//! code for the rest.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use regex::Regex;
use reqwest::header::REFERER;
use scraper::{ElementRef, Html, Selector};

use crate::config::LaGallegaConfig;
use crate::http::Http;
use crate::model::{Chain, Offer, Source, parse_ars};

const BASE: &str = "https://www.lagallega.com.ar";
/// Safety stop in case the page count cannot be read (about 120 pages of 20 in December 2026).
const MAX_PAGES: u32 = 300;

pub async fn scrape(config: &LaGallegaConfig, http: &Http) -> Result<Vec<Offer>> {
    // 1. Start the session the way a browser does (index.asp redirects to login.asp, the home).
    http.text(http.get(&format!("{BASE}/index.asp"))).await?;
    let referer = format!("{BASE}/login.asp");

    // 2. First page of offers (the "Ofertas" menu link).
    let first = http.text(http.get(&format!("{BASE}/productosnl.asp?TM=CM")).header(REFERER, &referer)).await?;
    let first_page = parse_page(&first, &config.store);
    if first_page.offers.is_empty() {
        bail!("La Gallega returned no products on the first offers page");
    }

    let mut offers: BTreeMap<String, Offer> = BTreeMap::new();
    let total_pages = first_page.total_pages.unwrap_or(1).min(MAX_PAGES);
    tracing::info!("lagallega page 1/{total_pages}: {} offers", first_page.offers.len());
    for offer in first_page.offers {
        offers.entry(offer.id.clone()).or_insert(offer);
    }

    // 3. Remaining pages.
    let referer = format!("{BASE}/productosnl.asp?TM=CM");
    for page in 2..=total_pages {
        let url = format!("{BASE}/productosnl.asp?pg={page}&nl=&TM=CM");
        let body = http.text(http.get(&url).header(REFERER, &referer)).await?;
        let parsed = parse_page(&body, &config.store);
        tracing::info!("lagallega page {page}/{total_pages}: {} offers", parsed.offers.len());
        for offer in parsed.offers {
            offers.entry(offer.id.clone()).or_insert(offer);
        }
    }
    Ok(offers.into_values().collect())
}

struct Page {
    offers: Vec<Offer>,
    total_pages: Option<u32>,
}

fn text_of(item: ElementRef, selector: &Selector) -> Option<String> {
    let text = item.select(selector).next()?.text().collect::<String>();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

fn parse_page(html: &str, store: &str) -> Page {
    let document = Html::parse_document(html);
    let product = Selector::parse("li.cuadProd").expect("valid selector");
    let name = Selector::parse(".desc").expect("valid selector");
    let single_price = Selector::parse(".precio .izq").expect("valid selector");
    let before_price = Selector::parse(".precio .izqdes").expect("valid selector");
    let offer_price = Selector::parse(".precio .der").expect("valid selector");
    let buy = Selector::parse(".BotonAgrega").expect("valid selector");
    let code_pattern = Regex::new(r"PCompra\('(\w+)'\)").expect("valid regex");
    let pages_pattern = Regex::new(r"\d+\s+de\s+(\d+)").expect("valid regex");

    let offers = document
        .select(&product)
        .filter_map(|item| {
            let name = text_of(item, &name)?;
            let (price, list_price) = match text_of(item, &offer_price).and_then(|t| parse_ars(&t)) {
                Some(price) => (price, text_of(item, &before_price).and_then(|t| parse_ars(&t))),
                None => (text_of(item, &single_price).and_then(|t| parse_ars(&t))?, None),
            };
            let onclick = item.select(&buy).next()?.value().attr("onclick")?;
            let code = code_pattern.captures(onclick)?[1].to_string();
            let is_barcode = code.len() == 13 && code.chars().all(|c| c.is_ascii_digit());
            Some(Offer {
                chain: Chain::LaGallega,
                store: store.to_string(),
                image: Some(format!("{BASE}/Fotos/Articulos/{code}.jpg")),
                url: Some(format!("{BASE}/productosdet.asp?Pr={code}&P=1")),
                ean: is_barcode.then(|| code.clone()),
                id: code,
                name,
                price,
                list_price: list_price.filter(|lp| *lp > price),
                discount_pct: None,
                promo: None,
                source: Source::Web,
                // The offers list has no categories.
                category: None,
            })
        })
        .collect();

    let text = document.root_element().text().collect::<String>();
    let total_pages = pages_pattern.captures(&text).and_then(|c| c[1].parse().ok());
    Page { offers, total_pages }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixture() {
        let page = parse_page(include_str!("../../tests/fixtures/lagallega_offers.html"), "test");
        assert_eq!(page.total_pages, Some(119));
        assert_eq!(page.offers.len(), 3);
        // Single price: no "before" price, barcode as code.
        let beer = &page.offers[0];
        assert_eq!(beer.name, "6 x cerv.brahma lata x473ml.chopp");
        assert_eq!(beer.price, 1_187_400);
        assert_eq!(beer.list_price, None);
        assert_eq!(beer.ean.as_deref(), Some("7792798005970"));
        assert_eq!(beer.url.as_deref(), Some("https://www.lagallega.com.ar/productosdet.asp?Pr=7792798005970&P=1"));
        // Struck-through regular price and offer price; internal code, so no barcode.
        let conditioner = &page.offers[1];
        assert_eq!(conditioner.price, 880_900);
        assert_eq!(conditioner.list_price, Some(1_101_000));
        assert_eq!(conditioner.ean, None);
        assert_eq!(conditioner.image.as_deref(), Some("https://www.lagallega.com.ar/Fotos/Articulos/26622.jpg"));
        assert_eq!(page.offers[2].id, "34975");
    }
}
