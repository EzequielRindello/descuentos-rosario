//! Jumbo: VTEX Intelligent Search for the catalog, plus the store's own promotions endpoint.
//!
//! Jumbo does not sell online in Rosario: there is no sales region or pickup point for it, so
//! these are the prices of its online store (Buenos Aires). The site says so next to its offers.
//!
//! Its catalog price is the regular price and `ListPrice` is not a "before" price (it is about
//! 100 times the price). The promo on each product (the badge the web shows: "40%", "2do al
//! 80%") comes from `POST /_v/search-promotions` with up to 50 SKUs at a time. So the scraper
//! reads every grocery product, one search page at a time, asks for the promos of that page,
//! and keeps the products that have one. Product collections are not used: their names say
//! "up to" and they did not match the badge (11/12/2026).

use std::collections::BTreeMap;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::{Category, JumboConfig, jumbo_category};
use crate::http::Http;
use crate::model::{Chain, Offer, Source, pesos_to_cents};

const BASE: &str = "https://www.jumbo.com.ar";
/// Also the most SKUs sent to the promotions endpoint in one request.
const PAGE_SIZE: u32 = 50;
/// The API returns nothing past ~2,500 results per query: bigger departments are read by subcategory.
const MAX_RESULTS: u32 = 2_500;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    #[serde(default)]
    products: Vec<Product>,
    #[serde(default)]
    records_filtered: u32,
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
#[serde(rename_all = "camelCase")]
struct Item {
    item_id: String,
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

/// Category tree node (`/api/catalog_system/pub/category/tree/2`).
#[derive(Debug, Deserialize)]
struct CategoryNode {
    url: String,
    #[serde(default)]
    children: Vec<CategoryNode>,
}

impl CategoryNode {
    /// "https://www.jumbo.com.ar/almacen/desayuno-y-merienda" -> "desayuno-y-merienda".
    fn slug(&self) -> &str {
        self.url.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
    }
}

#[derive(Serialize)]
struct PromotionsRequest<'a> {
    seller: &'a str,
    skus: Vec<&'a str>,
}

/// Promos by group ("jumbo_prime", "generic", "sgc"), each one by SKU.
#[derive(Debug, Deserialize)]
struct PromotionsResponse {
    #[serde(default)]
    promotions: BTreeMap<String, PromotionGroup>,
}

#[derive(Debug, Deserialize)]
struct PromotionGroup {
    #[serde(default)]
    promotions: BTreeMap<String, Promotion>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotion {
    /// "percentual" (a plain % off) or "segundo_al" (the second unit at X% off).
    #[serde(default)]
    category_type: String,
    /// The badge text: "40%", "2do al 80%".
    #[serde(default)]
    code: String,
    /// Discount per unit as a fraction, as a string: "0.40" (also for "2do al 80%").
    #[serde(default)]
    effective_discount: String,
    #[serde(default)]
    start: Option<String>,
    #[serde(default)]
    end: Option<String>,
    /// Payment methods the promo needs: those depend on the buyer's card and are not read.
    #[serde(default)]
    providers: Vec<serde_json::Value>,
    /// Week days the promo is limited to: not read, the site shows offers valid every day.
    #[serde(default)]
    days: serde_json::Value,
}

pub async fn scrape(config: &JumboConfig, categories: &[Category], http: &Http) -> Result<Vec<Offer>> {
    let tree: Vec<CategoryNode> = http.json(http.get(&format!("{BASE}/api/catalog_system/pub/category/tree/2"))).await?;
    let now = Utc::now();
    let mut offers: BTreeMap<String, Offer> = BTreeMap::new();
    let mut skipped = 0;

    for department in &config.categories {
        let first = search_page(http, &format!("category-1/{department}"), 1).await?;
        let paths = if first.records_filtered > MAX_RESULTS {
            let subcategories: Vec<String> = tree
                .iter()
                .find(|c| c.slug() == department)
                .map(|c| c.children.iter().map(|s| format!("category-1/{department}/category-2/{}", s.slug())).collect())
                .unwrap_or_default();
            tracing::info!("jumbo {department}: {} products, read by {} subcategories", first.records_filtered, subcategories.len());
            subcategories
        } else {
            vec![format!("category-1/{department}")]
        };
        for path in paths {
            let mut page = 1;
            loop {
                let response = search_page(http, &path, page).await?;
                let found = response.products.len();
                let skus: Vec<&str> = response.products.iter().filter_map(|p| p.items.first()).map(|i| i.item_id.as_str()).collect();
                let promos = if skus.is_empty() { BTreeMap::new() } else { promotions(http, &config.promo_seller, skus).await? };
                let (page_offers, page_skipped) = parse_products(response, &promos, &config.store, categories, now);
                skipped += page_skipped;
                let with_promo = page_offers.len();
                for offer in page_offers {
                    offers.entry(offer.id.clone()).or_insert(offer);
                }
                tracing::info!("jumbo {path} page {page}: {found} products, {with_promo} with a promo");
                if (found as u32) < PAGE_SIZE || page * PAGE_SIZE >= MAX_RESULTS {
                    break;
                }
                page += 1;
            }
        }
    }
    if skipped > 0 {
        tracing::info!("jumbo: {skipped} promos skipped (payment method, week days, unknown type or out of dates)");
    }
    // A Jumbo category that was renamed or added shows up here: map it in config/stores.toml.
    let uncategorized = offers.values().filter(|o| o.category.is_none()).count();
    if uncategorized > 0 {
        tracing::warn!("jumbo: {uncategorized} offers without a site category (check categories in config/stores.toml)");
    }
    Ok(offers.into_values().collect())
}

async fn search_page(http: &Http, path: &str, page: u32) -> Result<SearchResponse> {
    let url = format!("{BASE}/api/io/_v/api/intelligent-search/product_search/{path}");
    let page_str = page.to_string();
    let count_str = PAGE_SIZE.to_string();
    let request = http.get(&url).query(&[
        ("query", ""),
        ("count", count_str.as_str()),
        ("page", page_str.as_str()),
        ("hideUnavailableItems", "true"),
    ]);
    http.json(request).await
}

/// The promo of each SKU that has one.
async fn promotions(http: &Http, seller: &str, skus: Vec<&str>) -> Result<BTreeMap<String, Promotion>> {
    let request = http.post(&format!("{BASE}/_v/search-promotions")).json(&PromotionsRequest { seller, skus });
    let response: PromotionsResponse = http.json(request).await?;
    Ok(merge_groups(response))
}

/// A SKU in more than one group keeps the biggest discount.
fn merge_groups(response: PromotionsResponse) -> BTreeMap<String, Promotion> {
    let mut best: BTreeMap<String, Promotion> = BTreeMap::new();
    for group in response.promotions.into_values() {
        for (sku, promo) in group.promotions {
            if best.get(&sku).is_none_or(|current| discount(&promo) > discount(current)) {
                best.insert(sku, promo);
            }
        }
    }
    best
}

fn discount(promo: &Promotion) -> f64 {
    promo.effective_discount.trim().parse().unwrap_or(0.0)
}

fn parse_date(date: Option<&str>) -> Option<DateTime<Utc>> {
    date.and_then(|d| DateTime::parse_from_rfc3339(d).ok()).map(|d| d.with_timezone(&Utc))
}

/// How the site shows a Jumbo promo: the price per unit (taking two for a second-unit promo)
/// and the promo text, written like Coto's so the "2da unidad" filter finds it. None if the
/// promo cannot be read as a price every buyer gets today.
fn apply(promo: &Promotion, regular: u64, now: DateTime<Utc>) -> Option<(u64, Option<String>)> {
    let started = parse_date(promo.start.as_deref()).is_none_or(|start| start <= now);
    let not_over = parse_date(promo.end.as_deref()).is_none_or(|end| now <= end);
    let restricted_days = match &promo.days {
        serde_json::Value::Object(days) => !days.is_empty(),
        serde_json::Value::Array(days) => !days.is_empty(),
        _ => false,
    };
    if !started || !not_over || !promo.providers.is_empty() || restricted_days {
        return None;
    }
    let pct = badge_pct(&promo.code)?;
    let (expected, text) = match promo.category_type.as_str() {
        "percentual" => (f64::from(pct) / 100.0, None),
        "segundo_al" => (f64::from(pct) / 200.0, Some(second_unit_text(pct))),
        _ => return None,
    };
    // The badge and the per-unit discount must agree: a promo read wrong is worse than none.
    let effective = discount(promo);
    if effective <= 0.0 || effective >= 1.0 || (effective - expected).abs() > 0.005 {
        return None;
    }
    let price = (regular as f64 * (1.0 - effective)).round() as u64;
    Some((price, text))
}

/// "2do al 80%" -> 80, "40%" -> 40.
fn badge_pct(code: &str) -> Option<u8> {
    let before = code.split('%').next()?;
    if before.len() == code.len() {
        return None;
    }
    let start = before.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    before[start..].parse().ok().filter(|pct| (1..=100).contains(pct))
}

/// "2x1 (Llevando 2)" or "80% 2da (Llevando 2)", the way Coto writes the same promos.
fn second_unit_text(pct: u8) -> String {
    if pct >= 100 { "2x1 (Llevando 2)".to_string() } else { format!("{pct}% 2da (Llevando 2)") }
}

/// Offers of one search page (the products with a promo that can be read) and how many promos were skipped.
fn parse_products(
    response: SearchResponse,
    promos: &BTreeMap<String, Promotion>,
    store: &str,
    categories: &[Category],
    now: DateTime<Utc>,
) -> (Vec<Offer>, usize) {
    let mut offers = Vec::new();
    let mut skipped = 0;
    for product in response.products {
        let Some(item) = product.items.first() else { continue };
        let Some(promo) = promos.get(&item.item_id) else { continue };
        let Some(seller) = item.sellers.first() else { continue };
        let offer = &seller.commertial_offer;
        let Some(regular) = pesos_to_cents(offer.price) else { continue };
        if offer.available_quantity <= 0.0 {
            continue;
        }
        let Some((price, promo_text)) = apply(promo, regular, now) else {
            skipped += 1;
            continue;
        };
        offers.push(Offer {
            chain: Chain::Jumbo,
            store: store.to_string(),
            id: product.product_id,
            ean: item.ean.clone().filter(|e| !e.is_empty()),
            name: product.product_name.trim().to_string(),
            price,
            list_price: Some(regular),
            discount_pct: None,
            promo: promo_text,
            url: (!product.link_text.is_empty()).then(|| format!("{BASE}/{}/p", product.link_text)),
            image: item.images.first().map(|i| i.image_url.clone()),
            source: Source::Web,
            category: jumbo_category(categories, &product.categories),
        });
    }
    (offers, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn promo(category_type: &str, code: &str, effective: &str) -> Promotion {
        Promotion {
            category_type: category_type.into(),
            code: code.into(),
            effective_discount: effective.into(),
            start: Some("2026-12-09T00:01:00-03:00".into()),
            end: Some("2026-12-15T23:59:00-03:00".into()),
            providers: Vec::new(),
            days: serde_json::json!({}),
        }
    }

    fn day(date: &str) -> DateTime<Utc> {
        parse_date(Some(date)).unwrap()
    }

    #[test]
    fn reads_the_badge() {
        assert_eq!(badge_pct("2do al 80%"), Some(80));
        assert_eq!(badge_pct("40%"), Some(40));
        assert_eq!(badge_pct("3x2"), None);
        assert_eq!(second_unit_text(100), "2x1 (Llevando 2)");
        assert_eq!(second_unit_text(80), "80% 2da (Llevando 2)");
    }

    #[test]
    fn applies_each_promo_type() {
        let now = day("2026-12-11T12:00:00-03:00");
        assert_eq!(apply(&promo("percentual", "40%", "0.40"), 295_000, now), Some((177_000, None)));
        // Second unit at 80% off: per unit taking two, 40% off.
        assert_eq!(apply(&promo("segundo_al", "2do al 80%", "0.40"), 646_700, now), Some((388_020, Some("80% 2da (Llevando 2)".into()))));
    }

    #[test]
    fn skips_promos_it_cannot_read_as_a_price_for_everyone() {
        let now = day("2026-12-11T12:00:00-03:00");
        assert_eq!(apply(&promo("percentual", "40%", "0.40"), 100, day("2026-12-16T12:00:00-03:00")), None, "over");
        assert_eq!(apply(&promo("percentual", "40%", "0.40"), 100, day("2026-12-08T12:00:00-03:00")), None, "not started");
        assert_eq!(apply(&promo("nxm", "3x2", "0.33"), 100, now), None, "unknown type");
        assert_eq!(apply(&promo("percentual", "40%", "0.25"), 100, now), None, "badge and discount disagree");
        let mut card = promo("percentual", "40%", "0.40");
        card.providers = vec![serde_json::json!({"id": "cencopay"})];
        assert_eq!(apply(&card, 100, now), None, "payment method");
        let mut weekday = promo("percentual", "40%", "0.40");
        weekday.days = serde_json::json!({"monday": true});
        assert_eq!(apply(&weekday, 100, now), None, "week days");
    }

    #[test]
    fn a_sku_in_two_groups_keeps_the_biggest_discount() {
        let response: PromotionsResponse = serde_json::from_value(serde_json::json!({"promotions": {
            "generic": {"promotions": {"1": {"categoryType": "percentual", "code": "20%", "effectiveDiscount": "0.20"}}},
            "jumbo_prime": {"promotions": {"1": {"categoryType": "percentual", "code": "40%", "effectiveDiscount": "0.40"}}}
        }}))
        .unwrap();
        assert_eq!(merge_groups(response)["1"].code, "40%");
    }

    #[test]
    fn parses_fixtures() {
        let config = Config::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/config/stores.toml"))).unwrap();
        let search: SearchResponse = serde_json::from_str(include_str!("../../tests/fixtures/jumbo_search.json")).unwrap();
        let promos: PromotionsResponse = serde_json::from_str(include_str!("../../tests/fixtures/jumbo_promotions.json")).unwrap();
        let (offers, skipped) = parse_products(search, &merge_groups(promos), "test", &config.categories, day("2026-12-11T12:00:00-03:00"));
        assert_eq!(skipped, 0);
        assert_eq!(offers.len(), 3, "the product without a promo is left out");
        let beer = offers.iter().find(|o| o.name.contains("Patagonia")).unwrap();
        assert_eq!((beer.list_price, beer.price, beer.promo.as_deref()), (Some(760_000), 456_000, None));
        let cola = offers.iter().find(|o| o.name.contains("Pepsi")).unwrap();
        assert_eq!((cola.list_price, cola.price), (Some(400_000), 240_000));
        assert_eq!(cola.promo.as_deref(), Some("80% 2da (Llevando 2)"));
        let sponge = offers.iter().find(|o| o.name.contains("Esponja")).unwrap();
        assert_eq!((sponge.list_price, sponge.price), (Some(165_000), 82_500));
        for offer in &offers {
            assert_eq!(offer.chain, Chain::Jumbo);
            assert!(offer.category.is_some(), "{} has no site category", offer.name);
            assert!(offer.url.as_deref().unwrap().starts_with("https://www.jumbo.com.ar/"));
        }
    }
}
