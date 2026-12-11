//! Jumbo: VTEX Intelligent Search, same API as Carrefour, but read differently.
//!
//! Jumbo does not sell online in Rosario: there is no sales region or pickup point for it, so
//! these are the prices of its online store (Buenos Aires). The site says so next to its offers.
//!
//! Its catalog price is the regular price and `ListPrice` is not a "before" price (it is about
//! 100 times the price). The offers are second-unit promos shown as badges ("Jumbo al 100%",
//! "70%", "50%"), each one a product collection. So the scraper reads those collections, one
//! grocery department at a time, and stores the promo like Coto does: the price per unit when
//! taking two, the regular price as the "before" price, and "70% 2da (Llevando 2)" as the promo.

use std::collections::BTreeMap;

use anyhow::Result;
use serde::Deserialize;

use crate::config::{Category, JumboConfig, JumboPromo, jumbo_category};
use crate::http::Http;
use crate::model::{Chain, Offer, Source, pesos_to_cents};

const BASE: &str = "https://www.jumbo.com.ar";
const PAGE_SIZE: u32 = 50;
/// The API returns nothing past ~2,500 results per query.
const MAX_RESULTS: u32 = 2_500;

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    products: Vec<Product>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    product_id: String,
    product_name: String,
    #[serde(default)]
    link_text: String,
    /// Category paths, most specific first: "/Almacén/Desayuno y Merienda/".
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Debug, Deserialize)]
struct Item {
    #[serde(default)]
    ean: Option<String>,
    #[serde(default)]
    images: Vec<Image>,
    #[serde(default)]
    sellers: Vec<Seller>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    image_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seller {
    commertial_offer: CommercialOffer,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CommercialOffer {
    #[serde(default)]
    price: f64,
    #[serde(default)]
    available_quantity: f64,
}

pub async fn scrape(config: &JumboConfig, categories: &[Category], http: &Http) -> Result<Vec<Offer>> {
    // A product can be in more than one promo collection: the biggest promo wins.
    let mut promos = config.promos.clone();
    promos.sort_by_key(|p| std::cmp::Reverse(p.second_unit_pct));
    let mut offers: BTreeMap<String, Offer> = BTreeMap::new();

    for promo in &promos {
        for department in &config.categories {
            let url = format!("{BASE}/api/io/_v/api/intelligent-search/product_search/category-1/{department}/productClusterIds/{}", promo.cluster);
            let mut page = 1;
            loop {
                let page_str = page.to_string();
                let count_str = PAGE_SIZE.to_string();
                let request = http.get(&url).query(&[
                    ("query", ""),
                    ("count", count_str.as_str()),
                    ("page", page_str.as_str()),
                    ("hideUnavailableItems", "true"),
                ]);
                let response: SearchResponse = http.json(request).await?;
                let found = response.products.len();
                for offer in parse_products(response, &config.store, promo, categories) {
                    offers.entry(offer.id.clone()).or_insert(offer);
                }
                tracing::info!("jumbo {}% {department} page {page}: {found} products", promo.second_unit_pct);
                if (found as u32) < PAGE_SIZE || page * PAGE_SIZE >= MAX_RESULTS {
                    break;
                }
                page += 1;
            }
        }
    }
    // A Jumbo category that was renamed or added shows up here: map it in config/stores.toml.
    let uncategorized = offers.values().filter(|o| o.category.is_none()).count();
    if uncategorized > 0 {
        tracing::warn!("jumbo: {uncategorized} offers without a site category (check categories in config/stores.toml)");
    }
    Ok(offers.into_values().collect())
}

/// "2x1 (Llevando 2)" or "70% 2da (Llevando 2)", the way Coto writes the same promos.
fn promo_text(second_unit_pct: u8) -> String {
    if second_unit_pct >= 100 {
        "2x1 (Llevando 2)".to_string()
    } else {
        format!("{second_unit_pct}% 2da (Llevando 2)")
    }
}

/// Price per unit when taking two, the second one with `pct`% off.
fn price_taking_two(regular: u64, pct: u8) -> u64 {
    let pct = u64::from(pct.min(100));
    (regular * (200 - pct) + 100) / 200
}

fn parse_products(response: SearchResponse, store: &str, promo: &JumboPromo, categories: &[Category]) -> Vec<Offer> {
    let mut offers = Vec::new();
    for product in response.products {
        let Some(item) = product.items.first() else { continue };
        let Some(seller) = item.sellers.first() else { continue };
        let offer = &seller.commertial_offer;
        let Some(regular) = pesos_to_cents(offer.price) else { continue };
        if offer.available_quantity <= 0.0 {
            continue;
        }
        offers.push(Offer {
            chain: Chain::Jumbo,
            store: store.to_string(),
            id: product.product_id,
            ean: item.ean.clone().filter(|e| !e.is_empty()),
            name: product.product_name.trim().to_string(),
            price: price_taking_two(regular, promo.second_unit_pct),
            list_price: Some(regular),
            discount_pct: None,
            promo: Some(promo_text(promo.second_unit_pct)),
            url: (!product.link_text.is_empty()).then(|| format!("{BASE}/{}/p", product.link_text)),
            image: item.images.first().map(|i| i.image_url.clone()),
            source: Source::Web,
            category: jumbo_category(categories, &product.categories),
        });
    }
    offers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn second_unit_promos_read_like_coto() {
        assert_eq!(promo_text(100), "2x1 (Llevando 2)");
        assert_eq!(promo_text(70), "70% 2da (Llevando 2)");
        assert_eq!(price_taking_two(282_400, 100), 141_200);
        assert_eq!(price_taking_two(100_000, 70), 65_000);
        assert_eq!(price_taking_two(100_000, 50), 75_000);
        // Rounded to the nearest cent.
        assert_eq!(price_taking_two(333, 70), 216);
    }

    #[test]
    fn parses_fixture() {
        let config = Config::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/config/stores.toml"))).unwrap();
        let body = include_str!("../../tests/fixtures/jumbo_search.json");
        let response: SearchResponse = serde_json::from_str(body).unwrap();
        let promo = JumboPromo { cluster: "66926".into(), second_unit_pct: 70 };
        let offers = parse_products(response, "test", &promo, &config.categories);
        assert_eq!(offers.len(), 2, "the out-of-stock product is skipped");
        let first = &offers[0];
        assert_eq!(first.chain, Chain::Jumbo);
        assert_eq!(first.list_price, Some(282_400));
        assert_eq!(first.price, 183_560);
        assert_eq!(first.promo.as_deref(), Some("70% 2da (Llevando 2)"));
        assert_eq!(first.category.as_deref(), Some("desayuno"));
        assert_eq!(first.ean.as_deref(), Some("7790040143234"));
        assert!(first.url.as_deref().unwrap().starts_with("https://www.jumbo.com.ar/"));
        assert_eq!(offers[1].category.as_deref(), Some("almacen"));
    }
}
