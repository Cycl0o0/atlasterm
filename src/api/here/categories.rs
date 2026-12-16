// SPDX-License-Identifier: AGPL-3.0-only
//! HERE's categories of places (the ids `/browse` filters by), from the
//! documentation of the Geocoding and Search API. HERE has no request that
//! lists them, and names them in English only.

use crate::api::search::Category;
use std::sync::OnceLock;

/// One category per line: id, tab, English name. Three levels: `100`
/// (eat and drink), `100-1000` (restaurant), `100-1000-0001` (casual
/// dining).
const TABLE: &str = include_str!("categories.tsv");

fn table() -> &'static [Category] {
    static LIST: OnceLock<Vec<Category>> = OnceLock::new();
    LIST.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(id, name)| Category { id: id.to_owned(), name: name.to_owned() })
            .collect()
    })
}

/// All categories, sorted by name. Where a category and one of its parts
/// have the same name, the wider one is listed.
pub fn all() -> Vec<Category> {
    let mut list: Vec<Category> = table().to_vec();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.len().cmp(&b.id.len())));
    list.dedup_by(|later, first| later.name.eq_ignore_ascii_case(&first.name));
    list
}

/// The category with this id, or with this name.
pub fn find(text: &str) -> Option<Category> {
    let text = text.trim();
    table()
        .iter()
        .find(|c| c.id == text)
        .or_else(|| table().iter().find(|c| c.name.eq_ignore_ascii_case(text)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_finds_categories() {
        assert!(table().len() > 400);
        assert!(table().iter().all(|c| {
            !c.name.is_empty()
                && c.id.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        }));
        let list = all();
        assert!(list.windows(2).all(|w| w[0].name.to_lowercase() < w[1].name.to_lowercase()), "sorted, no repeats");
        assert_eq!(find("100-1000").map(|c| c.name), Some("Restaurant".to_owned()));
        // By name: the wider category.
        assert_eq!(find(" restaurant ").map(|c| c.id), Some("100-1000".to_owned()));
        assert_eq!(list.iter().find(|c| c.name == "Restaurant").map(|c| c.id.as_str()), Some("100-1000"));
        assert_eq!(find("bakery shop that does not exist"), None);
    }
}
