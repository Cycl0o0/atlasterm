// SPDX-License-Identifier: AGPL-3.0-only
//! The categories of places the ArcGIS Geocoding service searches by (its
//! `category` parameter), from the hierarchy the service publishes. The
//! service takes them by their English names, which serve as ids.

use crate::api::search::Category;
use std::sync::OnceLock;

/// One category per line: its name, a tab, the group it belongs to (empty
/// for the groups, which are categories too).
const TABLE: &str = include_str!("categories.tsv");

fn table() -> &'static [Category] {
    static LIST: OnceLock<Vec<Category>> = OnceLock::new();
    LIST.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(name, _group)| Category { id: name.to_owned(), name: name.to_owned() })
            .collect()
    })
}

/// All categories, sorted by name.
pub fn all() -> Vec<Category> {
    let mut list: Vec<Category> = table().to_vec();
    list.sort_by_key(|c| c.name.to_lowercase());
    list
}

/// The category with this name, in any case, with `_` or `-` for spaces
/// (`coffee_shop`).
pub fn find(text: &str) -> Option<Category> {
    let plain = |s: &str| s.trim().to_lowercase().replace(['_', '-'], " ");
    let wanted = plain(text);
    table().iter().find(|c| plain(&c.name) == wanted).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_finds_categories() {
        assert!(table().len() > 300);
        assert!(
            table().iter().all(|c| !c.id.is_empty() && c.id.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' '))
        );
        assert_eq!(find("pharmacy").map(|c| c.id), Some("Pharmacy".to_owned()));
        assert_eq!(find("coffee_shop").map(|c| c.name), Some("Coffee Shop".to_owned()));
        assert_eq!(find(" Gas-Station ").map(|c| c.id), Some("Gas Station".to_owned()));
        // The groups are categories too.
        assert_eq!(find("food").map(|c| c.id), Some("Food".to_owned()));
        assert_eq!(find("no such kind of place"), None);
        let list = all();
        assert_eq!(list.len(), table().len());
        assert!(list.windows(2).all(|w| w[0].name.to_lowercase() < w[1].name.to_lowercase()), "sorted, no duplicates");
    }
}
